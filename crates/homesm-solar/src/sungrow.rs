//! Sungrow's hybrid inverters (SH series) over Modbus TCP, through the
//! WiNet-S dongle or the inverter's LAN port, with the battery behind them.
//! Input registers (function code 4); Sungrow's documents number registers
//! from 1, so register 5017 is asked as address 5016; 32-bit values come
//! with their low word first. The registers, scales and signs as the
//! open-source projects that read them define them (mkaiser's
//! Sungrow-SHx-Inverter-Modbus-Home-Assistant, `modbus_sungrow.yaml`;
//! SunGather's `registers-sungrow.yaml`; evcc's `sungrow-hybrid.yaml`),
//! since Sungrow publishes its protocol only as a PDF. Numbers below are the
//! documents':
//!
//! | Register | Type, scale | What |
//! |---|---|---|
//! | 4990 (10) | text | serial number |
//! | 5000 | U16 | device type code |
//! | 5017 | 32 bits W | total DC power: the panels' (read signed, as it is sent; below 0 is 0) |
//! | 13001 | U16 bits | 0x2 the battery charging, 0x4 discharging |
//! | 13003 | U32 0.1 kWh | total PV generation |
//! | 13010 | S32 W | export power: positive while returning to the grid |
//! | 13022 | 16 bits W | battery power, its size (unsigned on firmware before October 2024; its direction from 13001) |
//! | 13023 | U16 0.1 % | battery level |
//! | 13027 | U32 0.1 kWh | total battery discharge |
//! | 13037 | U32 0.1 kWh | total import |
//! | 13041 | U32 0.1 kWh | total battery charge |
//! | 13046 | U32 0.1 kWh | total export |
//! | 5639 | U16 0.01 kWh | battery capacity |
//! | holding 13050 | U16 | EMS mode: 0 self-consumption, 2 forced, 3 external EMS, 4 VPP |
//! | holding 13100 | U16 % | the charge kept for a power cut (reserved SOC for backup) |
//!
//! "Not available" is 0xFFFF and 0x7FFF, 0xFFFFFFFF and 0x7FFFFFFF.

use crate::modbus::{Block, Client, Error, HOLDING, INPUT, Order};
use crate::model::{BATTERY, GRID, Ident, Kind, SOLAR, Thing, Values, percent, watts, wh};
use crate::source::Failure;

/// The address asked for a register as Sungrow's documents number it.
pub const fn doc(n: u16) -> u16 {
    n - 1
}

fn u16v(b: &Block, n: u16) -> Option<f64> {
    b.u16(doc(n))
        .filter(|v| *v != 0xFFFF && *v != 0x7FFF)
        .map(f64::from)
}

fn u32v(b: &Block, n: u16) -> Option<f64> {
    b.u32(doc(n), Order::Low)
        .filter(|v| *v != 0xFFFF_FFFF && *v != 0x7FFF_FFFF)
        .map(f64::from)
}

fn s32v(b: &Block, n: u16) -> Option<f64> {
    b.i32(doc(n), Order::Low)
        .filter(|v| *v != 0x7FFF_FFFF)
        .map(f64::from)
}

/// 0.1 kWh as Wh.
fn tenth_kwh(v: Option<f64>) -> Option<f64> {
    v.and_then(|k| wh(k * 100.0))
}

/// The models of the device type codes the sources name.
fn model_of(code: Option<u16>) -> String {
    match code {
        Some(0x0D09) => "SH5K-20".into(),
        Some(0x0E03) => "SH10RT".into(),
        Some(c) if c != 0xFFFF => format!("SH (device type 0x{c:04X})"),
        _ => String::new(),
    }
}

/// The inverter, the grid meter and the battery from the PV power (5017),
/// the state block (13000 to 13024) and, with the totals, the totals block
/// (13026 to 13047), the capacity (5639) and the settings (holding 13050
/// and 13100). With a battery the inverter is a hybrid: one device with its
/// panels, its battery and its meter at the grid point as its parts;
/// without one, the inverter and the meter each a device. A battery found
/// before (`known`) stays, also empty, idle and with no capacity given.
pub fn things(pv: &Block, state: &Block, totals: Option<&Block>, extra: &Extra, known: bool) -> Vec<Thing> {
    let solar = Values {
        // Documented unsigned, sent signed: a value below 0 is no power.
        power: s32v(pv, 5017).map(|w| watts(-w.max(0.0))),
        exported: tenth_kwh(u32v(state, 13003)),
        ..Default::default()
    };
    let meter = s32v(state, 13010).map(|export| Values {
        // Sungrow's export power is positive while returning to the grid.
        power: Some(watts(-export)),
        imported: totals.and_then(|t| tenth_kwh(u32v(t, 13037))),
        exported: totals.and_then(|t| tenth_kwh(u32v(t, 13046))),
        ..Default::default()
    });
    let battery = battery(state, totals, extra, known);
    let Some(b) = battery else {
        let mut inv = Thing::new("inverter", Kind::Inverter);
        inv.values = solar;
        let mut out = vec![inv];
        if let Some(v) = meter {
            let mut m = Thing::new("meter", Kind::Grid);
            m.values = v;
            m.ident.maker = "Sungrow".into();
            out.push(m);
        }
        return out;
    };
    let mut t = Thing::hybrid("inverter")
        .with(SOLAR, Kind::Inverter, solar)
        .with(BATTERY, Kind::Battery, b);
    if let Some(v) = meter {
        t = t.with(GRID, Kind::Grid, v);
    }
    vec![t]
}

/// The battery: there with a capacity, a charge above 0 or one of its bits,
/// or once it was found.
fn battery(state: &Block, totals: Option<&Block>, extra: &Extra, known: bool) -> Option<Values> {
    let bits = state.u16(doc(13001)).unwrap_or(0);
    let level = u16v(state, 13023).and_then(|l| percent(l / 10.0));
    let present =
        known || extra.capacity.is_some_and(|c| c > 0.0) || level.is_some_and(|l| l > 0.0) || bits & 0x6 != 0;
    if !present {
        return None;
    }
    // Its size from the register, its direction from the state's bits.
    let size = state
        .i16(doc(13022))
        .filter(|v| *v != 0x7FFF)
        .map(|v| f64::from(v.unsigned_abs()));
    Some(Values {
        power: size.map(|w| {
            if bits & 0x2 != 0 {
                watts(w)
            } else if bits & 0x4 != 0 {
                watts(-w)
            } else {
                0.0
            }
        }),
        level,
        capacity: extra.capacity,
        reserve: extra.reserve,
        mode: extra.mode.clone(),
        imported: totals.and_then(|t| tenth_kwh(u32v(t, 13041))),
        exported: totals.and_then(|t| tenth_kwh(u32v(t, 13027))),
        ..Default::default()
    })
}

/// What is read with the totals besides them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extra {
    pub capacity: Option<f64>,
    pub reserve: Option<f64>,
    pub mode: Option<String>,
}

fn ems_mode(v: Option<u16>) -> Option<&'static str> {
    Some(match v? {
        0 => "Self-consumption",
        2 => "Forced mode",
        3 => "External EMS",
        4 => "VPP",
        _ => return None,
    })
}

/// One inverter, by its unit id.
#[derive(Debug, Clone)]
pub struct Reader {
    pub unit: u8,
    ident: Option<Ident>,
    extra: Extra,
    /// Read once: an exception 11 is then a missed read, not a wrong unit.
    read_once: bool,
    /// A battery was found: the inverter stays a hybrid.
    battery: bool,
}

/// The first pause before a read the inverter answered "busy" or "failed"
/// is asked again (then 2 s, 4 s).
const BUSY: std::time::Duration = std::time::Duration::from_secs(1);

impl Reader {
    /// `read_before`: the source was read before (its things are kept), so
    /// an exception 11 is a missed read from the start; `battery`: a read
    /// before found its battery.
    pub fn new(unit: u8, read_before: bool, battery: bool) -> Reader {
        Reader {
            unit,
            ident: None,
            extra: Extra::default(),
            read_once: read_before,
            battery,
        }
    }

    /// Registers from document number `n` on.
    async fn block(&self, c: &mut Client, code: u8, n: u16, count: u16) -> Result<Block, Error> {
        Ok(Block::new(
            doc(n),
            c.read_patient(self.unit, code, doc(n), count, BUSY).await?,
        ))
    }

    async fn maybe(&self, c: &mut Client, code: u8, n: u16, count: u16) -> Result<Option<Block>, Error> {
        match self.block(c, code, n, count).await {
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
                "{} answers Modbus, but not as a Sungrow hybrid inverter does at unit {}: {e}",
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
            let id = self.block(c, INPUT, 4990, 11).await?;
            self.ident = Some(Ident {
                maker: "Sungrow".into(),
                model: model_of(id.u16(doc(5000))),
                serial: id.text(doc(4990), 10),
                version: String::new(),
            });
        }
        let pv = self.block(c, INPUT, 5017, 2).await?;
        let state = self.block(c, INPUT, 13000, 25).await?;
        let sums = if totals {
            let capacity = self
                .maybe(c, INPUT, 5639, 1)
                .await?
                .and_then(|b| u16v(&b, 5639))
                .and_then(|k| wh(k * 10.0));
            let mode = self.maybe(c, HOLDING, 13050, 1).await?;
            let reserve = self.maybe(c, HOLDING, 13100, 1).await?;
            self.extra = Extra {
                capacity,
                reserve: reserve.and_then(|b| u16v(&b, 13100)).and_then(percent),
                mode: ems_mode(mode.and_then(|b| b.u16(doc(13050)))).map(str::to_owned),
            };
            Some(self.block(c, INPUT, 13026, 22).await?)
        } else {
            None
        };
        let mut out = things(&pv, &state, sums.as_ref(), &self.extra, self.battery);
        self.battery |= out.iter().any(|t| !t.streams.is_empty());
        if let Some(i) = &self.ident {
            out[0].ident = i.clone();
        }
        Ok(out)
    }
}

#[cfg(test)]
pub mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn put(b: &mut [u16], start_doc: u16, n: u16, w: &[u16]) {
        let i = (n - start_doc) as usize;
        b[i..i + w.len()].copy_from_slice(w);
    }

    /// Low word first.
    pub fn lo(v: i64) -> [u16; 2] {
        let v = v as u32;
        [v as u16, (v >> 16) as u16]
    }

    /// The registers written from the projects' tables: the PV power (5017,
    /// 2 registers), the state block (13000, 25), the totals block (13026,
    /// 21).
    pub struct Image {
        pub pv: Vec<u16>,
        pub state: Vec<u16>,
        pub totals: Vec<u16>,
    }

    /// By day: 6,400 W from the panels, returning 2,100 W, the battery
    /// charging with 1,800 W at 62.3 %.
    pub fn day() -> Image {
        image(6400, 2100, 1800, 0x2 | 0x10 | 0x1, 623)
    }

    /// At night: drawing 750 W, the battery discharging with 500 W at 35.0 %;
    /// its power below zero, as newer firmware sends it.
    pub fn night() -> Image {
        image(0, -750, -500, 0x4 | 0x20, 350)
    }

    fn image(pv: i64, export: i64, battery: i16, bits: u16, soc: u16) -> Image {
        let mut state = vec![0u16; 25];
        put(&mut state, 13000, 13000, &[0x0040, bits]);
        // 23,456.7 kWh produced.
        put(&mut state, 13000, 13003, &lo(234_567));
        put(&mut state, 13000, 13010, &lo(export));
        put(&mut state, 13000, 13022, &[battery as u16, soc]);
        let mut totals = vec![0u16; 22];
        // Discharged 2,100.4 kWh, drawn 8,123.4, charged 2,290.8, returned 5,310.2.
        put(&mut totals, 13026, 13027, &lo(21_004));
        put(&mut totals, 13026, 13037, &lo(81_234));
        put(&mut totals, 13026, 13041, &lo(22_908));
        put(&mut totals, 13026, 13046, &lo(53_102));
        Image {
            pv: lo(pv).to_vec(),
            state,
            totals,
        }
    }

    fn blocks(i: &Image) -> (Block, Block, Block) {
        (
            Block::new(doc(5017), i.pv.clone()),
            Block::new(doc(13000), i.state.clone()),
            Block::new(doc(13026), i.totals.clone()),
        )
    }

    #[test]
    fn a_day_read_from_one_based_registers_low_word_first() {
        assert_eq!(doc(5017), 5016);
        let (pv, state, totals) = blocks(&day());
        let extra = Extra {
            capacity: Some(9_600.0),
            reserve: Some(10.0),
            mode: Some("Self-consumption".into()),
        };
        let t = things(&pv, &state, Some(&totals), &extra, false);
        // A hybrid is one device with its panels, its battery and its meter
        // at the grid point as its parts.
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].key.as_str(), t[0].kind.kind()),
            ("inverter", "solar_inverter")
        );
        let parts: Vec<(&str, &str)> = t[0].parts().iter().map(|(p, k, _)| (*p, k.kind())).collect();
        assert_eq!(
            parts,
            [
                ("solar", "solar_inverter"),
                ("battery", "home_battery"),
                ("grid", "grid_meter")
            ]
        );
        let s = part(&t, "solar");
        assert_eq!(s.power, Some(-6400.0));
        assert_eq!(s.exported, Some(23_456_700.0));
        let m = part(&t, "grid");
        assert_eq!(m.power, Some(-2100.0));
        assert_eq!(m.imported, Some(8_123_400.0));
        assert_eq!(m.exported, Some(5_310_200.0));
        let b = part(&t, "battery");
        assert_eq!(b.power, Some(1800.0));
        assert_eq!(b.level, Some(62.3));
        assert_eq!(b.imported, Some(2_290_800.0));
        assert_eq!(b.exported, Some(2_100_400.0));
        assert_eq!(b.capacity, Some(9_600.0));
        assert_eq!(b.mode.as_deref(), Some("Self-consumption"));
        // Without the totals' read: power alone.
        let t = things(&pv, &state, None, &extra, false);
        assert_eq!(
            (part(&t, "grid").imported, part(&t, "battery").exported),
            (None, None)
        );
    }

    /// A part of the one hybrid read.
    fn part<'a>(t: &'a [Thing], name: &str) -> &'a Values {
        t[0].stream(name).unwrap()
    }

    /// 5017 is sent signed: a small value below 0 is no power, never 4 GW;
    /// "not available" is none.
    #[test]
    fn the_pv_power_is_read_signed() {
        let (_, state, _) = blocks(&day());
        let pv = |v: i64| Block::new(doc(5017), lo(v).to_vec());
        let solar = |v: i64| part(&things(&pv(v), &state, None, &Extra::default(), false), "solar").power;
        assert_eq!(solar(-5), Some(0.0));
        assert_eq!(solar(0x7FFF_FFFF), None);
        assert_eq!(solar(6400), Some(-6400.0));
    }

    #[test]
    fn a_night_its_direction_from_the_state_bits() {
        let (pv, state, totals) = blocks(&night());
        let t = things(&pv, &state, Some(&totals), &Extra::default(), false);
        assert_eq!(part(&t, "solar").power, Some(0.0));
        assert_eq!(part(&t, "grid").power, Some(750.0));
        assert_eq!(part(&t, "battery").power, Some(-500.0));
        // Older firmware: the size alone, unsigned; the bits say discharging.
        let mut old = night();
        put(&mut old.state, 13000, 13022, &[500]);
        let (pv, state, _) = blocks(&old);
        assert_eq!(
            part(&things(&pv, &state, None, &Extra::default(), false), "battery").power,
            Some(-500.0)
        );
        // A total not available is none; no battery without one's signs.
        let mut none = night();
        put(&mut none.totals, 13026, 13037, &[0xFFFF, 0xFFFF]);
        put(&mut none.state, 13000, 13001, &[0x20]);
        put(&mut none.state, 13000, 13023, &[0]);
        let (pv, state, totals) = blocks(&none);
        let t = things(&pv, &state, Some(&totals), &Extra::default(), false);
        // Without a battery no hybrid: the inverter and the grid meter.
        assert_eq!(t.len(), 2);
        assert!(t.iter().all(|t| t.streams.is_empty()));
        assert_eq!(t[1].kind.kind(), "grid_meter");
        assert_eq!(t[1].values.imported, None);
        // A battery found before stays the hybrid's, also empty and idle.
        let t = things(&pv, &state, Some(&totals), &Extra::default(), true);
        assert_eq!(t.len(), 1);
        assert_eq!(part(&t, "battery").level, Some(0.0));
        assert_eq!(model_of(Some(0x0E03)), "SH10RT");
        assert_eq!(model_of(Some(0x0E0F)), "SH (device type 0x0E0F)");
        assert_eq!(ems_mode(Some(3)), Some("External EMS"));
    }
}
