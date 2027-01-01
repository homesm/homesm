//! What a source gives, in HomeSM's signs and units, whatever its maker:
//! a thing each (a grid meter, an inverter, a home battery, a hybrid
//! inverter) with its values: one stream, or a hybrid's streams each of a
//! kind of its own (its panels, its battery, its meter at the grid point).
//!
//! - **Signs:** power is positive into the part: a grid meter's while the
//!   home draws, an inverter's below zero while it produces, a battery's
//!   while it charges. Each source turns its own convention into this. A
//!   string's power is a reading of what it gives, above zero while it
//!   produces.
//! - **Units:** W, Wh, %.
//! - **Totals:** lifetime counts only (`imported`, `exported`); a day's,
//!   month's or year's never.

use serde::{Deserialize, Serialize};

/// What a thing is, and so the kind that suggests its role: a meter by its
/// place, where the source knows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A meter the source knows sits where the home meets the grid.
    #[default]
    Grid,
    /// A meter whose place the source does not tell (SunSpec's meter
    /// models: at the grid point or on a circuit).
    Meter,
    Inverter,
    Battery,
}

impl Kind {
    /// The catalogue's kind.
    pub fn kind(self) -> &'static str {
        match self {
            Kind::Grid => "grid_meter",
            Kind::Meter => "power_meter",
            Kind::Inverter => "solar_inverter",
            Kind::Battery => "home_battery",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Grid => "Grid meter",
            Kind::Meter => "Power meter",
            Kind::Inverter => "Solar inverter",
            Kind::Battery => "Home battery",
        }
    }

    /// How it is named in a sentence.
    pub fn words(self) -> &'static str {
        match self {
            Kind::Grid => "its grid meter",
            Kind::Meter => "its meter",
            Kind::Inverter => "its inverter",
            Kind::Battery => "its battery",
        }
    }
}

/// A thing's values as read now; each where the source gave it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Values {
    /// W, positive into the part.
    pub power: Option<f64>,
    /// Wh into the part: drawn from the grid, an inverter's own draw, a
    /// battery's charge.
    pub imported: Option<f64>,
    /// Wh out of it: returned to the grid, produced, discharged.
    pub exported: Option<f64>,
    /// A battery's charge, %.
    pub level: Option<f64>,
    /// A battery's usable capacity, Wh.
    pub capacity: Option<f64>,
    /// A battery's state as the source says it; else it follows the power.
    pub state: Option<&'static str>,
    /// The level a battery keeps for a power cut, %.
    pub reserve: Option<f64>,
    /// The maker's mode, in its own words.
    pub mode: Option<String>,
}

/// How a thing is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ident {
    pub maker: String,
    pub model: String,
    pub serial: String,
    pub version: String,
}

/// The part of a thing of one stream.
pub const MAIN: &str = "main";
/// A hybrid inverter's parts: what its panels produced, its battery, its own
/// meter at the grid point.
pub const SOLAR: &str = "solar";
pub const BATTERY: &str = "battery";
pub const GRID: &str = "grid";

/// One stream of a hybrid inverter: a part of its device, of a kind of its
/// own.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub part: &'static str,
    pub kind: Kind,
    pub values: Values,
}

/// One thing of a source.
#[derive(Debug, Clone, PartialEq)]
pub struct Thing {
    /// Its key within the source, part of its device's id: `meter`,
    /// `inverter`, `battery`, `inverter_2`.
    pub key: String,
    /// Its device's kind.
    pub kind: Kind,
    pub ident: Ident,
    /// The values of a thing of one stream, its part `main`.
    pub values: Values,
    /// A hybrid inverter's streams, each a part of its own (`solar`,
    /// `battery`, `grid`), in place of `values`.
    pub streams: Vec<Stream>,
    /// An inverter's strings or MPPTs, in order: each one's label where the
    /// source names it, and what it gives (W, above zero while producing): a
    /// reading of its own, never a meter, since the inverter's part holds
    /// what they produced together.
    pub strings: Vec<(String, Option<f64>)>,
    /// A hybrid's AC output, what it gave out in all (Wh), with the totals:
    /// a reading, never a meter, since it carries the battery's charge and
    /// discharge, which are counted at the battery.
    pub ac: Option<f64>,
}

impl Thing {
    /// A thing of one stream.
    pub fn new(key: impl Into<String>, kind: Kind) -> Thing {
        Thing {
            key: key.into(),
            kind,
            ident: Ident::default(),
            values: Values::default(),
            streams: Vec::new(),
            strings: Vec::new(),
            ac: None,
        }
    }

    /// A hybrid inverter: one device of kind `solar_inverter`, its streams
    /// added with [`Thing::with`].
    pub fn hybrid(key: impl Into<String>) -> Thing {
        Thing::new(key, Kind::Inverter)
    }

    /// A stream added, as a part of its own.
    pub fn with(mut self, part: &'static str, kind: Kind, values: Values) -> Thing {
        self.streams.push(Stream { part, kind, values });
        self
    }

    /// Its parts that count energy, each with its kind and values: `main`
    /// for a thing of one stream, else its streams.
    pub fn parts(&self) -> Vec<(&'static str, Kind, &Values)> {
        if self.streams.is_empty() {
            vec![(MAIN, self.kind, &self.values)]
        } else {
            self.streams.iter().map(|s| (s.part, s.kind, &s.values)).collect()
        }
    }

    /// A part's values, by its name.
    #[cfg(test)]
    pub fn stream(&self, part: &str) -> Option<&Values> {
        self.parts()
            .into_iter()
            .find(|(p, _, _)| *p == part)
            .map(|(_, _, v)| v)
    }
}

/// A battery's state from its power, positive while it charges, and its
/// charge: charging above 10 W, discharging below −10 W, idle between, full
/// at 100 % and empty at 0 % while idle.
pub fn storage_state(power: f64, level: Option<f64>) -> &'static str {
    if power > 10.0 {
        "charging"
    } else if power < -10.0 {
        "discharging"
    } else if level.is_some_and(|l| l >= 100.0) {
        "full"
    } else if level.is_some_and(|l| l <= 0.0) {
        "empty"
    } else {
        "idle"
    }
}

/// Power to a tenth of a watt, never −0.
pub fn watts(w: f64) -> f64 {
    (w * 10.0).round() / 10.0 + 0.0
}

/// A total to the watt-hour; none below zero or not a number.
pub fn wh(v: f64) -> Option<f64> {
    (v.is_finite() && v >= 0.0).then(|| v.round())
}

/// A percentage, 0 to 100.
pub fn percent(v: f64) -> Option<f64> {
    v.is_finite().then(|| v.clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batterys_state_follows_its_power_and_charge() {
        assert_eq!(storage_state(10.5, Some(50.0)), "charging");
        assert_eq!(storage_state(-10.5, Some(50.0)), "discharging");
        assert_eq!(storage_state(-10.0, Some(50.0)), "idle");
        assert_eq!(storage_state(2.0, Some(100.0)), "full");
        assert_eq!(storage_state(0.0, Some(0.0)), "empty");
        assert_eq!(storage_state(0.0, None), "idle");
        assert_eq!(storage_state(900.0, Some(100.0)), "charging");
        assert_eq!(watts(-0.04), 0.0);
        assert!(watts(-0.04).is_sign_positive());
        assert_eq!(wh(-1.0), None);
        assert_eq!(wh(f64::NAN), None);
        assert_eq!(wh(12.4), Some(12.0));
        assert_eq!(percent(100.4), Some(100.0));
    }
}
