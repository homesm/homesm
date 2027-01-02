//! What a meter told in one telegram or one answer of HomeWizard's API, in
//! the catalogue's units (Wh, W, V, A, L), whichever way it was read; and
//! the meters' own times.

use homesm_base::time::Civil;
use homesm_base::tz::TimeZone;

/// An energy total and its registers by tariff, in Wh.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Registers {
    /// The register of all tariffs (`1-0:1.8.0`), where the meter sends one.
    pub total: Option<f64>,
    /// The registers of tariffs 1 to 4 (`1-0:1.8.1` ...).
    pub tariffs: [Option<f64>; 4],
}

impl Registers {
    /// Which registers it holds: bit 0 the total, bits 1 to 4 the tariffs.
    pub fn mask(&self) -> u8 {
        let mut m = u8::from(self.total.is_some());
        for (i, t) in self.tariffs.iter().enumerate() {
            if t.is_some() {
                m |= 2 << i;
            }
        }
        m
    }

    pub fn is_empty(&self) -> bool {
        self.mask() == 0
    }

    /// The energy counted: the tariffs' sum, or the total where only that is
    /// sent. `seen` is every register the meter sent before (a mask as
    /// [`Registers::mask`]): a telegram that lacks one of them gives none,
    /// so a register cut from a telegram never reads as energy going back.
    pub fn energy(&self, seen: u8) -> Option<f64> {
        let tariffs = seen >> 1;
        if tariffs != 0 {
            let mut sum = 0.0;
            for (i, t) in self.tariffs.iter().enumerate() {
                if tariffs & (1 << i) != 0 {
                    sum += (*t)?;
                } else if let Some(t) = t {
                    sum += t;
                }
            }
            return Some(sum);
        }
        self.total
    }
}

/// One phase: its power (positive into the home), voltage and current.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Phase {
    pub power: Option<f64>,
    pub voltage: Option<f64>,
    pub current: Option<f64>,
}

impl Phase {
    pub fn is_empty(&self) -> bool {
        self.power.is_none() && self.voltage.is_none() && self.current.is_none()
    }
}

/// What an M-Bus meter on the smart meter measures, by its device type
/// (EN 13757-3's list, which the P1 companion standards use).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Medium {
    /// Device type 3.
    Gas,
    /// Device types 7 and 22 (cold water).
    Water,
    /// Device types 4 (heat, its volume measured at the outlet) and 12 (at
    /// the inlet).
    Heat,
    /// Device type 6: warm water.
    WarmWater,
    /// Device type 2: an electricity meter behind the smart meter, a
    /// reading of its own: the smart meter's device has one energy meter,
    /// the grid's.
    Electricity,
    /// Device types 10 and 11: cooling, measured at the outlet or the inlet.
    Cooling,
}

impl Medium {
    /// The medium of an M-Bus device type; none for the others (steam, a
    /// heat cost allocator, heat and cooling in one register, a meter of no
    /// medium), which are not read.
    pub fn of_device_type(t: u32) -> Option<Medium> {
        match t {
            3 => Some(Medium::Gas),
            7 | 22 => Some(Medium::Water),
            4 | 12 => Some(Medium::Heat),
            6 => Some(Medium::WarmWater),
            2 => Some(Medium::Electricity),
            10 | 11 => Some(Medium::Cooling),
            _ => None,
        }
    }

    /// Its part's name: `gas`, then `gas_2` and on.
    pub fn word(self) -> &'static str {
        match self {
            Medium::Gas => "gas",
            Medium::Water => "water",
            Medium::Heat => "heat",
            Medium::WarmWater => "warm_water",
            Medium::Electricity => "electricity",
            Medium::Cooling => "cooling",
        }
    }

    /// Whether its reading is a volume, in litres; else energy, in Wh.
    pub fn by_volume(self) -> bool {
        matches!(self, Medium::Gas | Medium::Water | Medium::WarmWater)
    }

    /// The capability and value its reading goes to. Cooling is a reading
    /// of its own, never heat nor electricity; so is an electricity
    /// sub-meter, never a second energy meter of the smart meter's device.
    pub fn value(self) -> (&'static str, &'static str) {
        match self {
            Medium::Gas => ("gas_meter", "volume"),
            Medium::Water | Medium::WarmWater => ("water_meter", "volume"),
            Medium::Heat => ("heat_meter", "energy"),
            Medium::Electricity | Medium::Cooling => ("reading", "energy_total"),
        }
    }

    /// Its part's kind, where the catalogue has one.
    pub fn kind(self) -> Option<&'static str> {
        match self {
            Medium::Gas => Some("gas_meter"),
            Medium::Water | Medium::WarmWater => Some("water_meter"),
            Medium::Heat => Some("heat_meter"),
            Medium::Electricity | Medium::Cooling => None,
        }
    }

    /// Its part's label, where its kind does not say what it is.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Medium::WarmWater => Some("Warm water"),
            Medium::Electricity => Some("Electricity sub-meter"),
            Medium::Cooling => Some("Cooling"),
            Medium::Gas | Medium::Water | Medium::Heat => None,
        }
    }

    /// What it is, in the set-up's words.
    pub fn words(self) -> &'static str {
        match self {
            Medium::Gas => "the gas meter",
            Medium::Water => "the water meter",
            Medium::Heat => "the heat meter",
            Medium::WarmWater => "the warm water meter",
            Medium::Electricity => "the electricity sub-meter",
            Medium::Cooling => "the cooling meter",
        }
    }
}

/// An M-Bus meter's reading, in the catalogue's units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Amount {
    /// A volume.
    Litres(f64),
    /// Energy, kept as a float (to the thousandth of a Wh).
    Wh(f64),
}

impl Amount {
    /// A value in its unit: `m3`, `dm3`, `L`; `Wh`, `kWh`, `MWh`, `MJ` or `GJ`
    /// (1 MJ = 277.778 Wh, 1 GJ = 277,777.78 Wh). None for another unit.
    pub fn of(n: f64, unit: &str) -> Option<Amount> {
        if !n.is_finite() {
            return None;
        }
        let wh = |per: f64| Some(Amount::Wh((n * per * 1000.0).round() / 1000.0));
        match unit.trim() {
            "m3" | "m^3" | "M3" | "m³" => Some(Amount::Litres((n * 10_000.0).round() / 10.0)),
            "dm3" | "L" | "l" => Some(Amount::Litres((n * 10.0).round() / 10.0)),
            u if u.eq_ignore_ascii_case("wh") => wh(1.0),
            u if u.eq_ignore_ascii_case("kwh") => wh(1_000.0),
            u if u.eq_ignore_ascii_case("mwh") => wh(1_000_000.0),
            u if u.eq_ignore_ascii_case("mj") => wh(1_000_000.0 / 3600.0),
            u if u.eq_ignore_ascii_case("gj") => wh(1_000_000_000.0 / 3600.0),
            _ => None,
        }
    }
}

/// An M-Bus channel: a meter whose reading the smart meter passes on, with
/// the time that meter read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Channel {
    /// 1 to 4.
    pub number: u8,
    /// The M-Bus device type (`0-n:24.1.0`).
    pub device_type: Option<u32>,
    /// Its equipment id.
    pub id: Option<String>,
    /// Its reading.
    pub amount: Option<Amount>,
    /// When that meter read it, ms since 1970 (UTC).
    pub at: Option<i64>,
}

impl Channel {
    pub fn medium(&self) -> Option<Medium> {
        self.device_type.and_then(Medium::of_device_type)
    }

    /// Its reading in its medium's unit (litres of gas or water, Wh of heat,
    /// electricity or cooling): none for a medium that is not read, or a
    /// reading in a unit that is not its medium's (a heat meter in m³).
    pub fn value(&self) -> Option<f64> {
        match (self.medium()?.by_volume(), self.amount?) {
            (true, Amount::Litres(x)) | (false, Amount::Wh(x)) => Some(x),
            _ => None,
        }
    }
}

/// Which kind of telegram or answer it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    /// A DSMR telegram: 4.x and 5.x carry their version (`1-3:0.2.8`) and a
    /// CRC; 2.2 and 3 neither.
    #[default]
    Dsmr,
    /// Belgium's e-MUCS: DSMR 5 with its own lines.
    Emucs,
    /// HomeWizard's local API.
    HomeWizard,
}

/// What one telegram or answer told.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Measurement {
    pub source: Source,
    /// Its bytes were checked: a telegram whose CRC held, or HomeWizard's
    /// answer; a telegram of DSMR 2.2 or 3 has no CRC.
    pub checked: bool,
    /// The protocol's version as people write it: `5.0`, `4.2`; e-MUCS's
    /// own (`0-0:96.1.4`).
    pub version: Option<String>,
    /// The meter's maker and model, where it tells them.
    pub maker: Option<String>,
    pub model: Option<String>,
    /// The equipment id (`0-0:96.1.1`), as text.
    pub equipment: Option<String>,
    /// Energy drawn from the grid, and returned to it.
    pub imported: Registers,
    pub exported: Registers,
    /// The tariff in force (`0-0:96.14.0`).
    pub tariff: Option<f64>,
    /// The power now, W, positive drawn from the grid.
    pub power: Option<f64>,
    pub phases: [Phase; 3],
    /// e-MUCS: the average power of the running quarter hour (`1-0:1.4.0`),
    /// and the highest quarter hour of the month (`1-0:1.6.0`), W.
    pub demand: Option<f64>,
    pub peak: Option<f64>,
    pub channels: Vec<Channel>,
}

impl Measurement {
    /// Whether it says anything this module reads.
    pub fn is_empty(&self) -> bool {
        self.imported.is_empty()
            && self.exported.is_empty()
            && self.power.is_none()
            && self.phases.iter().all(Phase::is_empty)
            && self.channels.iter().all(|c| c.value().is_none())
    }
}

/// The meters keep Central European time (DSMR in the Netherlands and
/// Luxembourg, e-MUCS in Belgium): CET in winter, CEST in summer.
fn meters_zone() -> Option<TimeZone> {
    TimeZone::from_posix("CET-1CEST,M3.5.0,M10.5.0/3")
}

/// A meter's time `YYMMDDhhmmss`, with DSMR's `W` (winter: UTC+1) or `S`
/// (summer: UTC+2) after it, or without (DSMR 2.2's and HomeWizard's),
/// when it is read by Central European time's rule. Ms since 1970, UTC.
pub fn meter_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let (digits, flag) = match s.as_bytes().last() {
        Some(b'W' | b'w') => (&s[..s.len() - 1], Some(1)),
        Some(b'S' | b's') => (&s[..s.len() - 1], Some(2)),
        _ => (s, None),
    };
    if digits.len() != 12 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |i: usize| digits[i..i + 2].parse::<u32>().ok();
    let c = Civil {
        year: 2000 + i64::from(n(0)?),
        month: n(2)?,
        day: n(4)?,
        hour: n(6)?,
        minute: n(8)?,
        second: n(10)?,
        milli: 0,
    };
    if !(1..=12).contains(&c.month)
        || c.day == 0
        || c.day > 31
        || c.hour > 23
        || c.minute > 59
        || c.second > 60
    {
        return None;
    }
    // "000101000001W", the meters' way of saying "never".
    if c.year == 2000 && c.month == 1 && c.day == 1 {
        return None;
    }
    match flag {
        Some(hours) => Some(c.to_ms_utc() - hours * 3_600_000),
        None => meters_zone().map(|z| z.instant(&c)),
    }
}

/// An equipment id as text: DSMR sends it as the hex of its letters.
pub fn equipment_text(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.bytes().all(|b| b == b'0') {
        return None;
    }
    if raw.len().is_multiple_of(2) && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes: Option<Vec<u8>> = (0..raw.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&raw[i..i + 2], 16).ok())
            .collect();
        if let Some(b) = bytes
            && b.iter().all(|c| c.is_ascii_graphic() || *c == b' ')
        {
            let t = String::from_utf8_lossy(&b).trim().to_owned();
            if !t.is_empty() {
                return Some(t.chars().take(64).collect());
            }
        }
    }
    Some(raw.chars().take(64).collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::parse_rfc3339;

    #[test]
    fn meter_times_by_their_flag_and_by_the_rule() {
        // DSMR's example: 9 December 2010 11:30:20 winter time.
        assert_eq!(meter_time("101209113020W"), parse_rfc3339("2010-12-09T10:30:20Z"));
        assert_eq!(meter_time("200512135409S"), parse_rfc3339("2020-05-12T11:54:09Z"));
        // Without a flag, Central European time's own rule.
        assert_eq!(meter_time("210606140010"), parse_rfc3339("2021-06-06T12:00:10Z"));
        assert_eq!(meter_time("090212160000"), parse_rfc3339("2009-02-12T15:00:00Z"));
        assert_eq!(meter_time("000101000001W"), None);
        assert_eq!(meter_time("1012091130W"), None);
        assert_eq!(meter_time("101309113020W"), None);
    }

    #[test]
    fn equipment_ids_read_as_text() {
        assert_eq!(
            equipment_text("4B384547303034303436333935353037").as_deref(),
            Some("K8EG004046395507")
        );
        assert_eq!(equipment_text("00000000000000"), None);
        assert_eq!(
            equipment_text("E0042006523312345").as_deref(),
            Some("E0042006523312345")
        );
    }

    #[test]
    fn energy_waits_for_every_register_it_had() {
        let r = Registers {
            total: None,
            tariffs: [Some(10.0), Some(5.0), None, None],
        };
        assert_eq!(r.mask(), 0b110);
        assert_eq!(r.energy(r.mask()), Some(15.0));
        let cut = Registers {
            total: None,
            tariffs: [Some(10.0), None, None, None],
        };
        assert_eq!(cut.energy(0b110), None);
        let total = Registers {
            total: Some(7.0),
            tariffs: [None; 4],
        };
        assert_eq!(total.energy(0b1), Some(7.0));
    }
}
