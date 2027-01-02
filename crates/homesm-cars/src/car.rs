//! What a car is in HomeSM, whatever its maker: the `vehicle` values its
//! maker's answer gave ([`Status`]), the commands ([`Cmd`]) and what each
//! leads to, and the units the makers use, converted to the catalogue's
//! (metres, watts, per cent, degrees Celsius).

use std::collections::BTreeSet;

use homesm_base::Data;
use serde_json::Value as Json;

/// One kilometre, one mile, one foot in metres.
pub const KM: f64 = 1000.0;
pub const MILE: f64 = 1609.344;
pub const FOOT: f64 = 0.3048;

/// The catalogue's `charging` states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeState {
    Disconnected,
    Plugged,
    Charging,
    Complete,
    Stopped,
    Error,
}

impl ChargeState {
    pub fn id(self) -> &'static str {
        match self {
            ChargeState::Disconnected => "disconnected",
            ChargeState::Plugged => "plugged",
            ChargeState::Charging => "charging",
            ChargeState::Complete => "complete",
            ChargeState::Stopped => "stopped",
            ChargeState::Error => "error",
        }
    }
}

/// What one read of a car gave; `None` is a value its maker did not give
/// this time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub charge_level: Option<f64>,
    pub fuel_level: Option<f64>,
    /// Metres.
    pub range: Option<f64>,
    pub charging: Option<ChargeState>,
    /// Watts.
    pub charge_power: Option<f64>,
    pub charge_limit: Option<f64>,
    /// Milliseconds since 1970.
    pub charge_ends_at: Option<i64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub locked: Option<bool>,
    pub doors_open: Option<bool>,
    pub windows_open: Option<bool>,
    pub climate: Option<bool>,
    /// Degrees Celsius.
    pub inside_temperature: Option<f64>,
    /// Metres.
    pub odometer: Option<f64>,
    /// When the car reported it, as its maker says, in milliseconds since
    /// 1970.
    pub at: Option<i64>,
}

/// Every value of the catalogue's `vehicle`, in its order.
pub const VALUES: [&str; 15] = [
    "charge_level",
    "fuel_level",
    "range",
    "charging",
    "charge_power",
    "charge_limit",
    "charge_ends_at",
    "latitude",
    "longitude",
    "locked",
    "doors_open",
    "windows_open",
    "climate",
    "inside_temperature",
    "odometer",
];

/// The values of an electric car's maker that gives them all.
pub const ELECTRIC: [&str; 14] = [
    "charge_level",
    "range",
    "charging",
    "charge_power",
    "charge_limit",
    "charge_ends_at",
    "latitude",
    "longitude",
    "locked",
    "doors_open",
    "windows_open",
    "climate",
    "inside_temperature",
    "odometer",
];

fn round(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    (v * f).round() / f
}

fn pct(v: Option<f64>) -> Option<f64> {
    v.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 100.0).round())
}

impl Status {
    /// The values given, in the catalogue's units and decimals.
    pub fn values(&self) -> Vec<(&'static str, Data)> {
        let mut out = Vec::new();
        let mut num = |id: &'static str, v: Option<f64>| {
            if let Some(v) = v.filter(|v| v.is_finite()) {
                out.push((id, Data::Number(v)));
            }
        };
        num("charge_level", pct(self.charge_level));
        num("fuel_level", pct(self.fuel_level));
        num("range", self.range.map(|m| m.clamp(0.0, 3_000_000.0).round()));
        num(
            "charge_power",
            self.charge_power.map(|w| w.clamp(0.0, 1_000_000.0).round()),
        );
        num("charge_limit", pct(self.charge_limit));
        num(
            "latitude",
            self.latitude
                .filter(|v| (-90.0..=90.0).contains(v))
                .map(|v| round(v, 5)),
        );
        num(
            "longitude",
            self.longitude
                .filter(|v| (-180.0..=180.0).contains(v))
                .map(|v| round(v, 5)),
        );
        num(
            "inside_temperature",
            self.inside_temperature
                .filter(|v| (-50.0..=80.0).contains(v))
                .map(|v| round(v, 1)),
        );
        num(
            "odometer",
            self.odometer.map(|m| m.clamp(0.0, 10_000_000_000.0).round()),
        );
        if let Some(c) = self.charging {
            out.push(("charging", Data::Text(c.id().to_owned())));
        }
        if let Some(t) = self.charge_ends_at {
            out.push(("charge_ends_at", Data::Text(homesm_base::time::format_rfc3339(t))));
        }
        for (id, b) in [
            ("locked", self.locked),
            ("doors_open", self.doors_open),
            ("windows_open", self.windows_open),
            ("climate", self.climate),
        ] {
            if let Some(b) = b {
                out.push((id, Data::Bool(b)));
            }
        }
        out.sort_by_key(|(id, _)| VALUES.iter().position(|v| v == id));
        out
    }

    /// The ids of the values given.
    pub fn given(&self) -> BTreeSet<&'static str> {
        self.values().into_iter().map(|(id, _)| id).collect()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.values().is_empty()
    }
}

/// A command of the catalogue's `vehicle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Lock,
    Unlock,
    StartCharging,
    StopCharging,
    SetChargeLimit(u8),
    ClimateOn,
    ClimateOff,
}

impl Cmd {
    /// The feature a part needs for it.
    pub fn feature(self) -> &'static str {
        match self {
            Cmd::Lock | Cmd::Unlock => "lock",
            Cmd::StartCharging | Cmd::StopCharging => "charging",
            Cmd::SetChargeLimit(_) => "charge_limit",
            Cmd::ClimateOn | Cmd::ClimateOff => "climate",
        }
    }

    /// Whether a read shows the state it leads to: `None` when the read
    /// does not give the value that would.
    pub fn shown(self, s: &Status) -> Option<bool> {
        match self {
            Cmd::Lock => s.locked,
            Cmd::Unlock => s.locked.map(|l| !l),
            Cmd::StartCharging => s.charging.map(|c| c == ChargeState::Charging),
            Cmd::StopCharging => s.charging.map(|c| c != ChargeState::Charging),
            Cmd::SetChargeLimit(n) => s.charge_limit.map(|l| l.round() == f64::from(n)),
            Cmd::ClimateOn => s.climate,
            Cmd::ClimateOff => s.climate.map(|c| !c),
        }
    }

    /// In words, for evidence.
    pub fn shows(self) -> &'static str {
        match self {
            Cmd::Lock => "the car reported it locked",
            Cmd::Unlock => "the car reported it unlocked",
            Cmd::StartCharging => "the car reported it charging",
            Cmd::StopCharging => "the car reported it not charging",
            Cmd::SetChargeLimit(_) => "the car reported the new charge limit",
            Cmd::ClimateOn => "the car reported its climate on",
            Cmd::ClimateOff => "the car reported its climate off",
        }
    }
}

/// A command and its arguments, as the core sends them: `Err` with the
/// reason for arguments that are not right (1003); `Ok(None)` for a
/// command the catalogue does not have.
pub fn command(name: &str, args: &std::collections::BTreeMap<String, Data>) -> Result<Option<Cmd>, String> {
    let none = |c: Cmd| {
        if args.is_empty() {
            Ok(Some(c))
        } else {
            Err(format!("{name} takes no arguments"))
        }
    };
    match name {
        "lock" => none(Cmd::Lock),
        "unlock" => none(Cmd::Unlock),
        "start_charging" => none(Cmd::StartCharging),
        "stop_charging" => none(Cmd::StopCharging),
        "climate_on" => none(Cmd::ClimateOn),
        "climate_off" => none(Cmd::ClimateOff),
        "set_charge_limit" => {
            if args.keys().any(|k| k != "limit") {
                return Err("set_charge_limit takes only limit".into());
            }
            match args.get("limit").and_then(Data::as_f64) {
                Some(l) if (50.0..=100.0).contains(&l) => Ok(Some(Cmd::SetChargeLimit(l.round() as u8))),
                _ => Err("limit is 50 to 100 %".into()),
            }
        }
        _ => Ok(None),
    }
}

// ------------------------------------------------------------- reading answers

/// A number in a JSON answer: a number, or a number written as a text.
pub fn num(v: Option<&Json>) -> Option<f64> {
    match v? {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

/// A truth in a JSON answer: a boolean, or `"true"`/`"false"`.
pub fn truth(v: Option<&Json>) -> Option<bool> {
    match v? {
        Json::Bool(b) => Some(*b),
        Json::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Json::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// A length with a unit, in metres: km, mi or miles, m, ft; `None` for a
/// unit not known.
pub fn length(value: f64, unit: &str) -> Option<f64> {
    match unit.trim().to_ascii_lowercase().as_str() {
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => Some(value * KM),
        "mi" | "mile" | "miles" => Some(value * MILE),
        "m" | "meter" | "meters" | "metre" | "metres" => Some(value),
        "ft" | "feet" | "foot" => Some(value * FOOT),
        _ => None,
    }
}

/// A power with a unit, in watts: kW or W.
pub fn power(value: f64, unit: &str) -> Option<f64> {
    match unit.trim().to_ascii_lowercase().as_str() {
        "kw" | "kilowatt" | "kilowatts" => Some(value * 1000.0),
        "w" | "watt" | "watts" => Some(value),
        _ => None,
    }
}

/// An instant written as RFC 3339, in milliseconds since 1970.
pub fn instant(v: Option<&Json>) -> Option<i64> {
    homesm_base::time::parse_rfc3339(v?.as_str()?.trim())
}

/// A VIN as written: 17 letters and digits, upper case.
pub fn vin(s: &str) -> Option<String> {
    let v = s.trim().to_ascii_uppercase();
    (v.len() == 17 && v.bytes().all(|b| b.is_ascii_alphanumeric()) && !v.contains(['I', 'O', 'Q']))
        .then_some(v)
}

/// The VINs in what a person typed: separated by commas, spaces or lines.
pub fn vins(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for w in s.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        if w.is_empty() {
            continue;
        }
        let v = vin(w).ok_or_else(|| {
            format!("{w} is not a VIN: a VIN has 17 letters and digits, without I, O and Q")
        })?;
        if !out.contains(&v) {
            out.push(v);
        }
    }
    if out.is_empty() {
        return Err("Enter the car's VIN: 17 letters and digits, as in the car's papers or its app.".into());
    }
    Ok(out)
}

/// A car's id in HomeSM: from its VIN, which is never shown in the id.
pub fn device_id(vin: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(vin.as_bytes());
    let hex: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("car_{hex}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn values_are_in_the_catalogues_units_and_order() {
        let s = Status {
            charge_level: Some(64.4),
            range: Some(298_123.4),
            charging: Some(ChargeState::Plugged),
            charge_power: Some(11_000.4),
            latitude: Some(51.511_083_3),
            longitude: Some(-0.134_867),
            locked: Some(true),
            inside_temperature: Some(21.46),
            charge_ends_at: Some(1_800_000_000_000),
            ..Status::default()
        };
        let v = s.values();
        let ids: Vec<&str> = v.iter().map(|(i, _)| *i).collect();
        assert_eq!(
            ids,
            [
                "charge_level",
                "range",
                "charging",
                "charge_power",
                "charge_ends_at",
                "latitude",
                "longitude",
                "locked",
                "inside_temperature"
            ]
        );
        assert_eq!(v[0].1, Data::Number(64.0));
        assert_eq!(v[1].1, Data::Number(298_123.0));
        assert_eq!(v[2].1, Data::Text("plugged".into()));
        assert_eq!(v[4].1, Data::Text("2027-01-15T08:00:00.000Z".into()));
        assert_eq!(v[5].1, Data::Number(51.51108));
        assert_eq!(v[8].1, Data::Number(21.5));
        assert!(Status::default().is_empty());
        let odd = Status {
            latitude: Some(91.0),
            charge_level: Some(f64::NAN),
            ..Status::default()
        };
        assert!(odd.is_empty(), "out of range or not a number is not given");
    }

    #[test]
    fn units_convert() {
        assert_eq!(length(10.0, "km"), Some(10_000.0));
        assert_eq!(length(1.0, "miles"), Some(1609.344));
        assert_eq!(length(1.0, "mi"), Some(1609.344));
        assert_eq!(length(100.0, "feet"), Some(30.48));
        assert_eq!(length(5.0, "meter"), Some(5.0));
        assert_eq!(length(5.0, "invalid"), None);
        assert_eq!(power(7.4, "kW"), Some(7400.0));
        assert_eq!(power(7400.0, "watts"), Some(7400.0));
        assert_eq!(num(Some(&json!("47.3"))), Some(47.3));
        assert_eq!(num(Some(&json!(3))), Some(3.0));
        assert_eq!(num(Some(&json!("x"))), None);
        assert_eq!(truth(Some(&json!("true"))), Some(true));
        assert_eq!(
            instant(Some(&json!("2026-11-11T10:00:00Z"))),
            Some(1_794_391_200_000)
        );
    }

    #[test]
    fn commands_and_what_shows_them() {
        let none = BTreeMap::new();
        assert_eq!(command("lock", &none), Ok(Some(Cmd::Lock)));
        assert_eq!(command("honk", &none), Ok(None));
        let mut a = BTreeMap::new();
        a.insert("limit".to_owned(), Data::Number(80.0));
        assert_eq!(command("set_charge_limit", &a), Ok(Some(Cmd::SetChargeLimit(80))));
        assert!(command("lock", &a).is_err());
        a.insert("limit".to_owned(), Data::Number(40.0));
        assert!(command("set_charge_limit", &a).is_err());
        assert!(command("set_charge_limit", &none).is_err());
        let s = Status {
            locked: Some(false),
            charging: Some(ChargeState::Stopped),
            charge_limit: Some(80.0),
            ..Status::default()
        };
        assert_eq!(Cmd::Lock.shown(&s), Some(false));
        assert_eq!(Cmd::Unlock.shown(&s), Some(true));
        assert_eq!(Cmd::StopCharging.shown(&s), Some(true));
        assert_eq!(Cmd::SetChargeLimit(80).shown(&s), Some(true));
        assert_eq!(Cmd::ClimateOn.shown(&s), None);
        assert_eq!(Cmd::ClimateOn.feature(), "climate");
    }

    #[test]
    fn vins_are_read_and_hidden() {
        assert_eq!(vins(" 5yj3e1ea7kf317000, TMBJJ7NE5L0123456\n").unwrap().len(), 2);
        assert!(vins("ABC").unwrap_err().contains("not a VIN"));
        assert!(vins("").is_err());
        assert!(vin("5YJ3E1EA7KF31700O").is_none(), "no O in a VIN");
        let id = device_id("5YJ3E1EA7KF317000");
        assert!(id.starts_with("car_") && id.len() == 20 && !id.contains("5YJ"));
    }
}
