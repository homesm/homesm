//! Huawei's SUN2000 inverters over Modbus TCP, through the SDongle on the
//! home network or the inverter's own Wi-Fi access point or LAN port, with
//! the power meter (DTSU666-H) and LUNA2000 battery behind it. Holding
//! registers, 32-bit values with the high word first, at most 64 registers
//! a request; the registers, their gains and signs as the open-source
//! huawei-solar library defines them (github.com/wlcrs/huawei-solar-lib,
//! `registers.py`), since Huawei publishes its interface only as a PDF:
//!
//! | Register | Type, gain | What |
//! |---|---|---|
//! | 30000 (15), 30015 (10) | text | model, serial number |
//! | 30071 | U16 | number of PV strings |
//! | 32016 + 2k, 32017 + 2k | I16 /10 V, I16 /100 A | string k's voltage and current |
//! | 32064 | I32 W | input power: the panels' DC power |
//! | 32080 | I32 W | active power: the AC output, a hybrid's battery discharge in it |
//! | 32106 | U32 /100 kWh | accumulated energy yield: the AC output's |
//! | 32108 | U32 /100 kWh | total DC input energy: the panels' |
//! | 37100 | U16 | the meter's status: 1 normal |
//! | 37113 | I32 W | the meter's active power, positive while feeding the grid |
//! | 37119, 37121 | I32 /100 kWh | the meter's positive active energy (returned to the grid, its absolute value) and reverse active energy (drawn) |
//! | 37758 | U32 Wh | the batteries' rated capacity |
//! | 37760 | U16 /10 % | their state of capacity |
//! | 37762 | U16 | their running status: 0 offline, 1 standby, 2 running, 3 fault, 4 sleep |
//! | 37765 | I32 W | their charge and discharge power, positive while charging |
//! | 37780, 37782 | U32 /100 kWh | their total charge, total discharge |
//! | 47086 | U16 | the working mode |
//! | 47102 | U16 /10 % | the charge kept for a power cut (backup power SOC) |
//!
//! "Not available" is 0xFFFF, 0x7FFF, 0xFFFFFFFF and 0x7FFFFFFF.

use crate::modbus::{Block, Client, Error, HOLDING, Order};
use crate::model::{BATTERY, GRID, Ident, Kind, SOLAR, Thing, percent, watts, wh};
use crate::source::Failure;

/// Strings read at most.
const MAX_STRINGS: u16 = 24;

fn u16v(b: &Block, a: u16) -> Option<f64> {
    b.u16(a).filter(|v| *v != 0xFFFF).map(f64::from)
}

fn i16v(b: &Block, a: u16) -> Option<f64> {
    b.i16(a).filter(|v| *v != 0x7FFF).map(f64::from)
}

fn u32v(b: &Block, a: u16) -> Option<f64> {
    b.u32(a, Order::High).filter(|v| *v != 0xFFFF_FFFF).map(f64::from)
}

fn i32v(b: &Block, a: u16) -> Option<f64> {
    b.i32(a, Order::High).filter(|v| *v != 0x7FFF_FFFF).map(f64::from)
}

/// kWh with a gain of 100 as Wh.
fn kwh100(v: Option<f64>) -> Option<f64> {
    v.and_then(|k| wh(k * 10.0))
}

/// The inverter from its power block (32064 on) and strings (32016 on),
/// its yield where read (32106 on). Without a battery it is its AC side
/// (power 32080, yield 32106); with one (`hybrid`), whose discharge goes
/// out through it and is counted at the battery, its panels' DC side
/// (power 32064, yield 32108), its AC yield a reading of its AC output.
pub fn inverter(power: &Block, strings: &Block, n: u16, yield_: Option<&Block>, hybrid: bool) -> Thing {
    let mut t = Thing::new("inverter", Kind::Inverter);
    let (p, e) = if hybrid { (32064, 32108) } else { (32080, 32106) };
    t.values.power = i32v(power, p).map(|w| watts(-w));
    t.values.exported = yield_.and_then(|b| kwh100(u32v(b, e)));
    if hybrid {
        t.ac = yield_.and_then(|b| kwh100(u32v(b, 32106)));
    }
    t.strings = (0..n.min(MAX_STRINGS))
        .map(|k| {
            let v = i16v(strings, 32016 + 2 * k).map(|v| v / 10.0);
            let a = i16v(strings, 32017 + 2 * k).map(|a| a / 100.0);
            // What the string gives: its voltage times its current.
            (String::new(), v.zip(a).map(|(v, a)| watts(v * a)))
        })
        .collect();
    t
}

/// The power meter (37100 on): none while its status is not normal. Its
/// power is positive while feeding the grid, so it is turned.
pub fn meter(b: &Block) -> Option<Thing> {
    if b.u16(37100) != Some(1) {
        return None;
    }
    let mut t = Thing::new("meter", Kind::Grid);
    t.values.power = i32v(b, 37113).map(|w| watts(-w));
    t.values.exported = kwh100(i32v(b, 37119).map(f64::abs));
    t.values.imported = kwh100(i32v(b, 37121));
    Some(t)
}

/// The batteries (37758 on) as one, as Huawei counts them: none without a
/// rated capacity.
pub fn battery(b: &Block, settings: Option<(&Block, &Block)>) -> Option<Thing> {
    let capacity = u32v(b, 37758).filter(|c| *c > 0.0)?;
    let mut t = Thing::new("battery", Kind::Battery);
    let v = &mut t.values;
    v.capacity = wh(capacity);
    v.level = u16v(b, 37760).and_then(|l| percent(l / 10.0));
    v.power = i32v(b, 37765).map(watts);
    v.imported = kwh100(u32v(b, 37780));
    v.exported = kwh100(u32v(b, 37782));
    if b.u16(37762) == Some(3) {
        v.state = Some("fault");
    }
    if let Some((mode, reserve)) = settings {
        v.mode = b_mode(mode.u16(47086)).map(str::to_owned);
        v.reserve = u16v(reserve, 47102).and_then(|r| percent(r / 10.0));
    }
    t.ident.maker = "Huawei".into();
    Some(t)
}

/// The things of one read: with a battery, a hybrid inverter, one device
/// with its panels, its battery and its power meter at the grid point as
/// its parts; without one, the inverter and the meter each a device.
pub fn things(inv: Thing, meter: Option<Thing>, battery: Option<Thing>) -> Vec<Thing> {
    let Some(b) = battery else {
        let mut out = vec![inv];
        out.extend(meter);
        return out;
    };
    let mut t = Thing::hybrid("inverter")
        .with(SOLAR, Kind::Inverter, inv.values)
        .with(BATTERY, Kind::Battery, b.values);
    if let Some(m) = meter {
        t = t.with(GRID, Kind::Grid, m.values);
    }
    t.ident = inv.ident;
    t.strings = inv.strings;
    t.ac = inv.ac;
    vec![t]
}

/// The working mode's words.
fn b_mode(v: Option<u16>) -> Option<&'static str> {
    Some(match v? {
        0 => "Adaptive",
        1 => "Fixed charge/discharge",
        2 => "Maximise self-consumption",
        3 => "Time of use (LG)",
        4 => "Fully fed to grid",
        5 => "Time of use (LUNA2000)",
        _ => return None,
    })
}

/// One inverter, by its unit id.
#[derive(Debug, Clone)]
pub struct Reader {
    pub unit: u8,
    ident: Option<(Ident, u16)>,
    /// Whether a meter and a battery answered; asked again with the totals
    /// while they did not.
    meter: bool,
    battery: bool,
    /// Read once: an exception 11 (no answer behind the dongle) is then a
    /// missed read, not a wrong unit id.
    read_once: bool,
}

/// The first pause before a read the inverter answered "busy" or "failed"
/// is asked again (then 2 s, 4 s), as the huawei-solar library backs off.
const BUSY: std::time::Duration = std::time::Duration::from_secs(1);

impl Reader {
    /// `read_before`: the source was read before (its things are kept), so
    /// an exception 11 is a missed read from the start.
    pub fn new(unit: u8, read_before: bool) -> Reader {
        Reader {
            unit,
            ident: None,
            meter: false,
            battery: false,
            read_once: read_before,
        }
    }

    async fn block(&self, c: &mut Client, start: u16, count: u16) -> Result<Block, Error> {
        Ok(Block::new(
            start,
            c.read_patient(self.unit, HOLDING, start, count, BUSY).await?,
        ))
    }

    /// A block a device may not have: none where it says it has no such
    /// register (exceptions 1 to 3); a busy or failed answer is no answer.
    async fn maybe(&self, c: &mut Client, start: u16, count: u16) -> Result<Option<Block>, Error> {
        match self.block(c, start, count).await {
            Ok(b) => Ok(Some(b)),
            Err(Error::Exception(1..=3)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn read(&mut self, c: &mut Client, totals: bool) -> Result<Vec<Thing>, Failure> {
        let r = self.read_all(c, totals).await;
        if r.is_ok() {
            self.read_once = true;
        }
        let once = self.read_once;
        r.map_err(|e| match e {
            Error::Exception(1..=3) => Failure::NotThis(format!(
                "{} answers Modbus, but not as a Huawei SUN2000 inverter does at unit {}: {e}",
                c.authority(),
                self.unit
            )),
            Error::Exception(11) if !once => Failure::NotThis(format!(
                "{} answers Modbus, but no inverter answers behind it at unit {}: {e}",
                c.authority(),
                self.unit
            )),
            e => Failure::Unreachable(e.to_string()),
        })
    }

    async fn read_all(&mut self, c: &mut Client, totals: bool) -> Result<Vec<Thing>, Error> {
        if self.ident.is_none() {
            let id = self.block(c, 30000, 25).await?;
            let n = self
                .block(c, 30071, 1)
                .await?
                .u16(30071)
                .filter(|n| *n != 0xFFFF)
                .unwrap_or(0);
            let ident = Ident {
                maker: "Huawei".into(),
                model: id.text(30000, 15),
                serial: id.text(30015, 10),
                version: String::new(),
            };
            self.ident = Some((ident, n.min(MAX_STRINGS)));
        }
        let (ident, n) = self.ident.clone().unwrap_or_default();
        let strings = if n > 0 {
            self.block(c, 32016, 2 * n).await?
        } else {
            Block::default()
        };
        let power = self.block(c, 32064, 18).await?;
        let yield_ = if totals {
            Some(self.block(c, 32106, 4).await?)
        } else {
            None
        };
        let mut found_meter = None;
        if self.meter || totals {
            let m = self.maybe(c, 37100, 23).await?.and_then(|b| meter(&b));
            self.meter = m.is_some();
            found_meter = m;
        }
        let mut found_battery = None;
        if self.battery || totals {
            let b = self.maybe(c, 37758, 26).await?;
            let settings = if totals {
                match (self.maybe(c, 47086, 1).await?, self.maybe(c, 47102, 1).await?) {
                    (Some(m), Some(r)) => Some((m, r)),
                    _ => None,
                }
            } else {
                None
            };
            let bat = b.and_then(|b| battery(&b, settings.as_ref().map(|(m, r)| (m, r))));
            self.battery = bat.is_some();
            found_battery = bat;
        }
        let mut inv = inverter(&power, &strings, n, yield_.as_ref(), self.battery);
        inv.ident = ident;
        Ok(things(inv, found_meter, found_battery))
    }
}

#[cfg(test)]
pub mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn put(b: &mut [u16], start: u16, a: u16, w: &[u16]) {
        let i = (a - start) as usize;
        b[i..i + w.len()].copy_from_slice(w);
    }

    fn s32(v: i32) -> [u16; 2] {
        [((v as u32) >> 16) as u16, v as u16]
    }

    /// The registers of a SUN2000 with two strings, a meter and a battery,
    /// written from huawei-solar-lib's register table: the power block
    /// (32064, 18 registers), strings (32016, 4), the meter (37100, 23),
    /// the battery (37758, 26).
    pub struct Image {
        pub power: Vec<u16>,
        pub strings: Vec<u16>,
        pub meter: Vec<u16>,
        pub battery: Vec<u16>,
    }

    /// By day: 5,230 W from the panels, feeding 2,000 W into the grid, the
    /// battery charging with 1,200 W at 55.5 %.
    pub fn day() -> Image {
        image(5230, -2000, 1200, 555)
    }

    /// At night: nothing from the panels, drawing 900 W, the battery
    /// discharging with 600 W at 40.0 %.
    pub fn night() -> Image {
        image(0, 900, -600, 400)
    }

    fn image(pv: i32, drawn: i32, battery: i32, soc: u16) -> Image {
        let mut power = vec![0u16; 18];
        put(&mut power, 32064, 32064, &s32(pv));
        put(&mut power, 32064, 32080, &s32(pv - 100));
        let mut strings = vec![0u16; 4];
        // 380.0 V at 7.00 A, 375.5 V at 6.88 A.
        put(&mut strings, 32016, 32016, &[3800, 700, 3755, 688]);
        if pv == 0 {
            strings = vec![0; 4];
        }
        let mut meter = vec![0u16; 23];
        put(&mut meter, 37100, 37100, &[1]);
        // Huawei's meter: positive while feeding the grid.
        put(&mut meter, 37100, 37113, &s32(-drawn));
        // 5,310.20 kWh returned (sent below zero by some meters), 8,123.45 kWh drawn.
        put(&mut meter, 37100, 37119, &s32(-531_020));
        put(&mut meter, 37100, 37121, &s32(812_345));
        let mut bat = vec![0u16; 26];
        put(&mut bat, 37758, 37758, &s32(10_000));
        put(&mut bat, 37758, 37760, &[soc, 0, 2]);
        put(&mut bat, 37758, 37765, &s32(battery));
        put(&mut bat, 37758, 37780, &s32(229_080));
        put(&mut bat, 37758, 37782, &s32(210_040));
        Image {
            power,
            strings,
            meter,
            battery: bat,
        }
    }

    #[test]
    fn a_day_with_signs_turned_and_gains_applied() {
        let i = day();
        // A hybrid: its AC yield (32106) counts the battery's discharge
        // too, so its panels' DC side is read (32064, 32108).
        let mut y = s32(1_300_000).to_vec();
        y.extend(s32(1_234_567));
        let inv = inverter(
            &Block::new(32064, i.power.clone()),
            &Block::new(32016, i.strings.clone()),
            2,
            Some(&Block::new(32106, y.clone())),
            true,
        );
        assert_eq!(inv.values.power, Some(-5230.0));
        assert_eq!(inv.values.exported, Some(12_345_670.0));
        // Its AC yield is a reading of its AC output.
        assert_eq!(inv.ac, Some(13_000_000.0));
        // Without a battery: its AC side (32080, 32106).
        let ac = inverter(
            &Block::new(32064, i.power.clone()),
            &Block::new(32016, i.strings.clone()),
            2,
            Some(&Block::new(32106, y)),
            false,
        );
        assert_eq!(ac.values.power, Some(-5130.0));
        assert_eq!(ac.values.exported, Some(13_000_000.0));
        assert_eq!(ac.ac, None);
        assert_eq!(inv.strings[0].1, Some(2660.0));
        assert_eq!(inv.strings[1].1, Some(2583.4));
        let m = meter(&Block::new(37100, i.meter.clone())).unwrap();
        // Huawei's power meter sits at the grid point.
        assert_eq!(m.kind.kind(), "grid_meter");
        assert_eq!(m.values.power, Some(-2000.0));
        assert_eq!(m.values.exported, Some(5_310_200.0));
        assert_eq!(m.values.imported, Some(8_123_450.0));
        let b = battery(&Block::new(37758, i.battery.clone()), None).unwrap();
        assert_eq!(b.values.power, Some(1200.0));
        assert_eq!(b.values.level, Some(55.5));
        assert_eq!(b.values.capacity, Some(10_000.0));
        assert_eq!(b.values.imported, Some(2_290_800.0));
        assert_eq!(b.values.exported, Some(2_100_400.0));
        assert_eq!(b.values.state, None);
        // A hybrid is one device with its four streams: its panels, its
        // battery, its meter at the grid point, its AC output a reading.
        let t = things(inv.clone(), Some(m.clone()), Some(b));
        assert_eq!(t.len(), 1);
        let h = &t[0];
        assert_eq!((h.key.as_str(), h.kind.kind()), ("inverter", "solar_inverter"));
        let parts: Vec<(&str, &str)> = h.parts().iter().map(|(p, k, _)| (*p, k.kind())).collect();
        assert_eq!(
            parts,
            [
                ("solar", "solar_inverter"),
                ("battery", "home_battery"),
                ("grid", "grid_meter")
            ]
        );
        assert_eq!(h.stream("solar").unwrap().exported, Some(12_345_670.0));
        assert_eq!(h.stream("battery").unwrap().imported, Some(2_290_800.0));
        assert_eq!(h.stream("grid").unwrap().imported, Some(8_123_450.0));
        assert_eq!(h.ac, Some(13_000_000.0));
        assert_eq!(h.strings.len(), 2);
        // Without a battery: the inverter and its meter, a device each.
        let t = things(ac, Some(m), None);
        let keys: Vec<&str> = t.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["inverter", "meter"]);
        assert!(t.iter().all(|t| t.streams.is_empty()));
    }

    #[test]
    fn a_night_and_values_not_available() {
        let i = night();
        let inv = inverter(
            &Block::new(32064, i.power),
            &Block::new(32016, i.strings),
            2,
            None,
            true,
        );
        assert_eq!(inv.values.power, Some(0.0));
        assert_eq!(inv.values.exported, None);
        let m = meter(&Block::new(37100, i.meter)).unwrap();
        assert_eq!(m.values.power, Some(900.0));
        let mut bat = i.battery;
        let b = battery(&Block::new(37758, bat.clone()), None).unwrap();
        assert_eq!(b.values.power, Some(-600.0));
        // Totals not available, a fault, settings.
        put(&mut bat, 37758, 37780, &[0xFFFF, 0xFFFF]);
        put(&mut bat, 37758, 37762, &[3]);
        let b = battery(
            &Block::new(37758, bat.clone()),
            Some((&Block::new(47086, vec![2]), &Block::new(47102, vec![150]))),
        )
        .unwrap();
        assert_eq!(b.values.imported, None);
        assert_eq!(b.values.state, Some("fault"));
        assert_eq!(b.values.mode.as_deref(), Some("Maximise self-consumption"));
        assert_eq!(b.values.reserve, Some(15.0));
        // No battery: no rated capacity.
        put(&mut bat, 37758, 37758, &[0, 0]);
        assert!(battery(&Block::new(37758, bat), None).is_none());
        // A meter whose status is not normal is none.
        assert!(meter(&Block::new(37100, vec![0; 23])).is_none());
        let mut p = vec![0u16; 18];
        put(&mut p, 32064, 32064, &[0x7FFF, 0xFFFF]);
        assert_eq!(
            inverter(&Block::new(32064, p), &Block::default(), 0, None, true)
                .values
                .power,
            None
        );
    }
}
