//! evcc's local API as this module reads it: `/api/state` (the whole
//! state, with or without evcc's older `result` wrapper), the WebSocket
//! `/ws`, whose messages carry changed keys flattened
//! (`"loadpoints.0.chargePower": 3680`), and the loadpoint requests
//! (`POST /api/loadpoints/<n>/mode/<mode>`, `…/maxcurrent/<amperes>`, `n`
//! from 1). Each loadpoint is an `ev_charger`; each vehicle evcc knows, a
//! car; the site's grid meter, solar meters, home batteries and the home's
//! use are the parts of one device ([`SiteValues`]).

use std::collections::BTreeSet;

use homesm_base::Data;
use homesm_protocol::{RpcError, code};
use serde_json::{Map, Value};

/// The port evcc answers on unless set otherwise.
pub const DEFAULT_PORT: u16 = 7070;
/// Loadpoints and vehicles of one evcc, at most.
pub const MAX_LOADPOINTS: usize = 8;
pub const MAX_VEHICLES: usize = 16;
/// evcc's modes, as the part's limit `mode`.
pub const MODES: [&str; 4] = ["off", "now", "minpv", "pv"];

/// The keys of a loadpoint this module reads; the rest of what evcc sends
/// is not kept.
const LOADPOINT_KEYS: [&str; 16] = [
    "title",
    "mode",
    "charging",
    "connected",
    "enabled",
    "chargePower",
    "chargedEnergy",
    "sessionEnergy",
    "chargeTotalImport",
    "minCurrent",
    "maxCurrent",
    "vehicleName",
    "vehicleSoc",
    "vehicleRange",
    "effectiveLimitSoc",
    "limitSoc",
];

/// The keys of the site this module reads: the grid, the solar meters, the
/// home batteries and the home's use, in evcc's newer objects (`grid`, `pv`,
/// `battery`) and its older flat keys. The WebSocket sends each whole under
/// its key.
const SITE_KEYS: [&str; 15] = [
    "gridConfigured",
    "grid",
    "gridPower",
    "gridEnergy",
    "pvConfigured",
    "pv",
    "pvPower",
    "pvEnergy",
    "batteryConfigured",
    "battery",
    "batteryPower",
    "batterySoc",
    "batteryCapacity",
    "batteryMode",
    "homePower",
];
/// Solar meters and home batteries of one evcc, at most.
pub const MAX_SITE_METERS: usize = 8;

/// A meter or a battery of the site, as evcc tells it: evcc's own signs and
/// units (W, kWh, %).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meter {
    /// evcc's own name for it (its configuration's reference), where given.
    pub name: String,
    pub title: String,
    /// The grid's positive while the home draws, a solar meter's while it
    /// produces, a battery's while it discharges.
    pub power: Option<f64>,
    /// kWh: the grid's drawn, a solar meter's produced, a battery's
    /// discharged.
    pub energy: Option<f64>,
    /// kWh, evcc 0.307 on: the grid's returned, a battery's charged.
    pub return_energy: Option<f64>,
    /// A battery's charge, %.
    pub soc: Option<f64>,
    /// A battery's capacity, kWh.
    pub capacity: Option<f64>,
}

/// The site's meters and batteries now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SiteValues {
    pub grid: Option<Meter>,
    pub pv: Vec<Meter>,
    pub battery: Vec<Meter>,
    /// The home's use, the cars included: its power alone.
    pub home: Option<Meter>,
    /// evcc's mode for its batteries (`normal`, `holddischarge`, `charge`…),
    /// as evcc says it.
    pub battery_mode: Option<String>,
}

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn num_at(m: &Map<String, Value>, key: &str) -> Option<f64> {
    m.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn meter(v: &Value) -> Meter {
    // Its title as the person gave it in evcc; its `name` is the
    // configuration's reference (`pv1`, `grid`), no name for people.
    let title = v["title"].as_str().unwrap_or_default().chars().take(60).collect();
    Meter {
        name: v["name"].as_str().unwrap_or_default().chars().take(60).collect(),
        title,
        power: num(v, "power"),
        energy: num(v, "energy"),
        return_energy: num(v, "returnEnergy"),
        soc: num(v, "soc"),
        capacity: num(v, "capacity").filter(|c| *c > 0.0),
    }
}

fn meters(v: Option<&Value>) -> Option<Vec<Meter>> {
    v.and_then(Value::as_array).map(|a| {
        a.iter()
            .filter(|m| m.is_object())
            .take(MAX_SITE_METERS)
            .map(meter)
            .collect()
    })
}

/// A vehicle evcc knows: its name in evcc's configuration, its title, its
/// charge limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Vehicle {
    pub name: String,
    pub title: String,
    pub limit_soc: Option<f64>,
}

/// What this module keeps of an evcc's state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub title: String,
    pub version: String,
    /// Each an object, read as `Value`s so that a key evcc left out reads
    /// as null.
    pub loadpoints: Vec<Value>,
    pub vehicles: Vec<Vehicle>,
    /// The site's keys this module reads ([`SITE_KEYS`]), as evcc sent them.
    pub site: Map<String, Value>,
}

/// What a message changed.
#[derive(Debug, Default, PartialEq)]
pub struct Changed {
    pub loadpoints: BTreeSet<usize>,
    pub vehicles: bool,
    /// The loadpoints or vehicles evcc has, or their titles.
    pub profile: bool,
    /// A key of the site.
    pub site: bool,
}

fn kept(lp: &Value) -> Value {
    Value::Object(
        LOADPOINT_KEYS
            .iter()
            .filter_map(|k| lp.get(*k).map(|v| ((*k).to_owned(), v.clone())))
            .collect(),
    )
}

fn vehicles(v: &Value) -> Vec<Vehicle> {
    let mut out: Vec<Vehicle> = match v {
        Value::Object(m) => m
            .iter()
            .map(|(name, x)| Vehicle {
                name: name.clone(),
                title: x["title"].as_str().unwrap_or(name).to_owned(),
                limit_soc: x["limitSoc"].as_f64().filter(|l| *l > 0.0),
            })
            .collect(),
        // evcc before its vehicles had names: their titles.
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|t| Vehicle {
                name: t.to_owned(),
                title: t.to_owned(),
                limit_soc: None,
            })
            .collect(),
        _ => Vec::new(),
    };
    out.truncate(MAX_VEHICLES);
    out
}

impl State {
    /// Reads `/api/state`; None when the answer is not evcc's.
    pub fn from_api(v: &Value) -> Option<State> {
        let v = match v.get("result") {
            Some(r) if r.is_object() => r,
            _ => v,
        };
        let lps = v.get("loadpoints")?.as_array()?;
        Some(State {
            title: v["siteTitle"].as_str().unwrap_or_default().to_owned(),
            version: v["version"].as_str().unwrap_or_default().to_owned(),
            loadpoints: lps.iter().take(MAX_LOADPOINTS).map(kept).collect(),
            vehicles: v.get("vehicles").map(vehicles).unwrap_or_default(),
            site: SITE_KEYS
                .iter()
                .filter_map(|k| v.get(*k).map(|x| ((*k).to_owned(), x.clone())))
                .collect(),
        })
    }

    /// The site's grid meter, solar meters and batteries, from evcc's newer
    /// objects where it sends them, else from its older flat keys:
    ///
    /// - the grid: `grid` (evcc 0.133 on: `power`, `energy` drawn,
    ///   `returnEnergy` returned), else `gridPower` and `gridEnergy`; none
    ///   when `gridConfigured` is false (evcc then estimates its power);
    /// - solar: an entry of `pv` each (`power`, `energy` produced), else
    ///   `pvPower` and `pvEnergy` as one, for an evcc without the list;
    /// - batteries: `battery.devices` (evcc 0.301 on, each with `power`,
    ///   `soc`, `capacity`, `energy` discharged and `returnEnergy` charged),
    ///   else an entry of the older list `battery` each, else
    ///   `batteryPower`, `batterySoc` and `batteryCapacity` as one;
    /// - the home: everything it uses, the cars included: `homePower`
    ///   (which evcc gives without what its loadpoints charge) and each
    ///   loadpoint's `chargePower`, the sum never below zero; while evcc has
    ///   a grid meter (without one its grid, and so the home's use, is an
    ///   estimate).
    pub fn site_values(&self) -> SiteValues {
        let s = &self.site;
        let off = |k: &str| s.get(k).and_then(Value::as_bool) == Some(false);
        let flat = |power: &str, energy: &str| {
            num_at(s, power).map(|p| Meter {
                power: Some(p),
                energy: num_at(s, energy),
                ..Default::default()
            })
        };
        let grid = if off("gridConfigured") {
            None
        } else {
            match s.get("grid") {
                Some(g) if g.is_object() => Some(meter(g)).filter(|m| m.power.is_some()),
                _ => flat("gridPower", "gridEnergy"),
            }
        };
        let pv = if off("pvConfigured") {
            Vec::new()
        } else {
            meters(s.get("pv")).unwrap_or_else(|| flat("pvPower", "pvEnergy").into_iter().collect())
        };
        let battery = if off("batteryConfigured") {
            Vec::new()
        } else {
            match s.get("battery") {
                Some(b) if b.is_object() => meters(b.get("devices")).unwrap_or_default(),
                Some(b) if b.is_array() => meters(Some(b)).unwrap_or_default(),
                _ => num_at(s, "batteryPower")
                    .map(|p| Meter {
                        power: Some(p),
                        soc: num_at(s, "batterySoc"),
                        capacity: num_at(s, "batteryCapacity").filter(|c| *c > 0.0),
                        ..Default::default()
                    })
                    .into_iter()
                    .collect(),
            }
        };
        let charging: f64 = self
            .loadpoints
            .iter()
            .filter_map(|lp| num(lp, "chargePower"))
            .sum();
        let home = grid.as_ref().and_then(|_| {
            num_at(s, "homePower").map(|p| Meter {
                power: Some((p + charging).max(0.0)),
                ..Default::default()
            })
        });
        SiteValues {
            grid,
            pv,
            battery,
            home,
            battery_mode: s
                .get("batteryMode")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty() && *m != "unknown")
                .map(|m| m.chars().take(40).collect()),
        }
    }

    /// Applies a WebSocket message.
    pub fn apply(&mut self, msg: &Map<String, Value>) -> Changed {
        let mut c = Changed::default();
        for (k, v) in msg {
            if k == "vehicles" {
                let new = vehicles(v);
                c.profile |= new
                    .iter()
                    .map(|x| (&x.name, &x.title))
                    .ne(self.vehicles.iter().map(|x| (&x.name, &x.title)));
                c.vehicles |= new != self.vehicles;
                self.vehicles = new;
            } else if k == "siteTitle" {
                self.title = v.as_str().unwrap_or_default().to_owned();
            } else if k == "version" {
                self.version = v.as_str().unwrap_or_default().to_owned();
            } else if SITE_KEYS.contains(&k.as_str()) {
                if self.site.get(k) != Some(v) {
                    self.site.insert(k.clone(), v.clone());
                    c.site = true;
                }
            } else if k == "loadpoints" {
                if let Some(a) = v.as_array() {
                    let new: Vec<Value> = a.iter().take(MAX_LOADPOINTS).map(kept).collect();
                    c.profile |= new.len() != self.loadpoints.len();
                    c.loadpoints.extend(0..new.len());
                    c.vehicles = true;
                    self.loadpoints = new;
                }
            } else if let Some(rest) = k.strip_prefix("loadpoints.")
                && let Some((i, key)) = rest.split_once('.')
                && let Ok(i) = i.parse::<usize>()
                && i < MAX_LOADPOINTS
                && LOADPOINT_KEYS.contains(&key)
            {
                if i >= self.loadpoints.len() {
                    self.loadpoints.resize_with(i + 1, || Value::Object(Map::new()));
                    c.profile = true;
                }
                if key == "title" && self.loadpoints[i].get("title") != Some(v) {
                    c.profile = true;
                }
                if let Some(o) = self.loadpoints[i].as_object_mut() {
                    o.insert(key.to_owned(), v.clone());
                }
                c.loadpoints.insert(i);
                if key.starts_with("vehicle") || matches!(key, "charging" | "connected" | "effectiveLimitSoc")
                {
                    c.vehicles = true;
                }
            }
        }
        c
    }

    /// The loadpoint a vehicle is at, connected.
    fn at(&self, name: &str) -> Option<&Value> {
        self.loadpoints
            .iter()
            .find(|lp| lp["vehicleName"].as_str() == Some(name) && lp["connected"].as_bool() == Some(true))
    }

    /// A vehicle's readings: its charge and range while it is at a
    /// loadpoint, its limit, whether it charges.
    pub fn vehicle_readings(&self, v: &Vehicle) -> Vec<(&'static str, Data)> {
        let mut out = Vec::new();
        let lp = self.at(&v.name);
        let limit = v.limit_soc.or_else(|| {
            lp.and_then(|l| l["effectiveLimitSoc"].as_f64())
                .filter(|l| *l > 0.0)
        });
        if let Some(l) = limit {
            out.push(("charge_limit", Data::Number(l.clamp(0.0, 100.0))));
        }
        let Some(lp) = lp else {
            out.push(("charging", Data::Text("disconnected".into())));
            return out;
        };
        let soc = lp["vehicleSoc"].as_f64();
        if let Some(s) = soc {
            out.push(("charge_level", Data::Number(s.clamp(0.0, 100.0).round())));
        }
        if let Some(km) = lp["vehicleRange"].as_f64().filter(|r| *r > 0.0) {
            out.push(("range", Data::Number((km * 1000.0).round())));
        }
        let charging = if lp["charging"].as_bool() == Some(true) {
            "charging"
        } else if soc.zip(limit).is_some_and(|(s, l)| s >= l) {
            "complete"
        } else {
            "plugged"
        };
        out.push(("charging", Data::Text(charging.into())));
        out
    }
}

/// Wh from evcc's kWh; a total below zero is none.
fn wh(kwh: Option<f64>) -> Option<f64> {
    kwh.filter(|k| *k >= 0.0).map(|k| (k * 1000.0).round())
}

/// A home battery's state from its power, positive while it charges, and
/// its charge: charging above 10 W, discharging below −10 W, idle between,
/// full at 100 % and empty at 0 % while idle.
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

/// A reading of a site's device: its capability, value and data.
pub type SiteReading = (&'static str, &'static str, Data);

fn power(w: f64) -> Data {
    Data::Number((w * 10.0).round() / 10.0 + 0.0)
}

/// The grid meter's readings in HomeSM's signs and units: its power as evcc
/// gives it (positive while the home draws), its totals drawn and returned
/// in Wh.
pub fn grid_readings(m: &Meter) -> Vec<SiteReading> {
    let mut out = Vec::new();
    if let Some(p) = m.power {
        out.push(("power_measurement", "power", power(p)));
    }
    if let Some(e) = wh(m.energy) {
        out.push(("energy_meter", "imported", Data::Number(e)));
    }
    if let Some(e) = wh(m.return_energy) {
        out.push(("energy_meter", "exported", Data::Number(e)));
    }
    out
}

/// The home's use: evcc's home power with the cars' charge, positive while
/// the home uses energy.
pub fn home_readings(m: &Meter) -> Vec<SiteReading> {
    m.power
        .map(|p| ("power_measurement", "power", power(p)))
        .into_iter()
        .collect()
}

/// A solar meter's: its power turned, below zero while it produces, and
/// what it produced as `exported`.
pub fn pv_readings(m: &Meter) -> Vec<SiteReading> {
    let mut out = Vec::new();
    if let Some(p) = m.power {
        out.push(("power_measurement", "power", power(-p)));
    }
    if let Some(e) = wh(m.energy) {
        out.push(("energy_meter", "exported", Data::Number(e)));
    }
    out
}

/// A battery's: its power turned (evcc's is positive while it discharges,
/// HomeSM's while it charges), its charge, capacity, state and evcc's mode,
/// and its totals where evcc gives both ways (0.307 on: `returnEnergy`
/// charged, `energy` discharged), since a lone `energy` of older versions
/// names no way.
pub fn battery_readings(m: &Meter, mode: Option<&str>) -> Vec<SiteReading> {
    let mut out = Vec::new();
    let level = m.soc.map(|s| s.clamp(0.0, 100.0).round());
    if let Some(l) = level {
        out.push(("energy_storage", "level", Data::Number(l)));
    }
    if let Some(c) = wh(m.capacity) {
        out.push(("energy_storage", "capacity", Data::Number(c)));
    }
    if let Some(p) = m.power {
        out.push(("power_measurement", "power", power(-p)));
        out.push((
            "energy_storage",
            "state",
            Data::Text(storage_state(-p, level).into()),
        ));
    }
    if let Some(mode) = mode {
        out.push(("energy_storage", "mode", Data::Text(mode.to_owned())));
    }
    if let (Some(charged), Some(discharged)) = (wh(m.return_energy), wh(m.energy)) {
        out.push(("energy_meter", "imported", Data::Number(charged)));
        out.push(("energy_meter", "exported", Data::Number(discharged)));
    }
    out
}

/// A loadpoint's state as the catalogue's: no car, charging, the car
/// taking nothing while evcc lets it charge, or evcc holding it back.
pub fn charger_state(lp: &Value) -> &'static str {
    if lp["connected"].as_bool() != Some(true) {
        "available"
    } else if lp["charging"].as_bool() == Some(true) {
        "charging"
    } else if lp["enabled"].as_bool() == Some(true) {
        "suspended_by_car"
    } else {
        "suspended_by_charger"
    }
}

/// A loadpoint's readings.
pub fn charger_readings(lp: &Value) -> Vec<(&'static str, Data)> {
    let mut out = vec![("state", Data::Text(charger_state(lp).into()))];
    if let Some(c) = lp["connected"].as_bool() {
        out.push(("plugged", Data::Bool(c)));
    }
    if let Some(p) = lp["chargePower"].as_f64() {
        out.push(("power", Data::Number(p.max(0.0).round())));
    }
    if let Some(e) = lp["sessionEnergy"]
        .as_f64()
        .or_else(|| lp["chargedEnergy"].as_f64())
    {
        out.push(("session_energy", Data::Number(e.max(0.0).round())));
    }
    if let Some(kwh) = lp["chargeTotalImport"].as_f64().filter(|t| *t > 0.0) {
        out.push(("energy", Data::Number((kwh * 1000.0).round())));
    }
    if let Some(a) = lp["maxCurrent"].as_f64() {
        out.push(("current_limit", Data::Number(a)));
    }
    if let Some(m) = lp["mode"].as_str().filter(|m| MODES.contains(m)) {
        out.push(("mode", Data::Text(m.into())));
    }
    out
}

fn number(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{n:.0}")
    } else {
        format!("{}", (n * 10.0).round() / 10.0)
    }
}

/// A command to a loadpoint (`index` from 0) as evcc's request: its path,
/// and the key and value of the state it leads to. Start and stop charge
/// in evcc's modes `now` and `off`.
pub fn request(
    index: usize,
    lp: &Value,
    command: &str,
    arg: Option<&Data>,
) -> Result<(String, &'static str, Value), RpcError> {
    let n = index + 1;
    let mode = |m: &str| Ok((format!("/api/loadpoints/{n}/mode/{m}"), "mode", Value::from(m)));
    match command {
        "start" => mode("now"),
        "stop" => mode("off"),
        "set_mode" => match arg.and_then(Data::as_str) {
            Some(m) if MODES.contains(&m) => mode(m),
            _ => Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "mode is one of off, now, minpv, pv",
            )),
        },
        "set_current_limit" => {
            let a = arg.and_then(Data::as_f64).unwrap_or(0.0);
            if let Some(min) = lp["minCurrent"].as_f64()
                && a < min
            {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("evcc charges with at least {} A on this loadpoint", number(min)),
                )
                .with_data(serde_json::json!({"argument": "current_limit", "min": min})));
            }
            let a = (a * 10.0).round() / 10.0;
            Ok((
                format!("/api/loadpoints/{n}/maxcurrent/{}", number(a)),
                "maxCurrent",
                Value::from(a),
            ))
        }
        other => Err(RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("evcc's loadpoints have no {other}"),
        )),
    }
}

/// Whether the state shows what a request leads to.
pub fn shows(lp: &Value, key: &str, want: &Value) -> bool {
    match (lp.get(key), want) {
        (Some(Value::Number(a)), Value::Number(b)) => a
            .as_f64()
            .zip(b.as_f64())
            .is_some_and(|(a, b)| (a - b).abs() < 0.05),
        (Some(a), b) => a == b,
        (None, _) => false,
    }
}

/// A device id's last part from a vehicle's name in evcc: what the
/// protocol allows of it, at most 40 characters, and never the start of a
/// loadpoint's or the site device's (`lp`, `site`), which get `v_` before
/// them.
pub fn vehicle_slug(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    if s.is_empty() {
        "vehicle".into()
    } else if ["lp", "site"].iter().any(|w| s.starts_with(w)) {
        format!("v_{s}")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn api() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/evcc_state.json")).unwrap()
    }

    #[test]
    fn the_state_is_read_with_or_without_its_wrapper() {
        let s = State::from_api(&api()).unwrap();
        assert_eq!(s.title, "Home");
        assert_eq!(s.loadpoints.len(), 2);
        assert_eq!(s.loadpoints[0]["title"], "Garage");
        assert!(
            s.loadpoints[0].get("smartCostLimit").is_none(),
            "only what is read is kept"
        );
        assert_eq!(s.vehicles.len(), 2);
        assert_eq!(s.vehicles[0].name, "db:1");
        assert_eq!(s.vehicles[0].title, "ID.4");
        assert_eq!(s.vehicles[0].limit_soc, Some(80.0));
        assert_eq!(State::from_api(&json!({"result": api()})).unwrap(), s);
        assert_eq!(State::from_api(&json!({"hello": 1})), None);
        let old = State::from_api(&json!({"loadpoints": [], "vehicles": ["Zoe"]})).unwrap();
        assert_eq!(old.vehicles[0].name, "Zoe");
    }

    #[test]
    fn loadpoints_and_vehicles_give_readings() {
        let s = State::from_api(&api()).unwrap();
        let r = charger_readings(&s.loadpoints[0]);
        let get = |r: &[(&str, Data)], k: &str| r.iter().find(|(x, _)| *x == k).map(|(_, d)| d.clone());
        assert_eq!(get(&r, "state"), Some(Data::Text("charging".into())));
        assert_eq!(get(&r, "plugged"), Some(Data::Bool(true)));
        assert_eq!(get(&r, "power"), Some(Data::Number(7361.0)));
        assert_eq!(get(&r, "session_energy"), Some(Data::Number(5230.0)));
        assert_eq!(get(&r, "energy"), Some(Data::Number(1_523_400.0)));
        assert_eq!(get(&r, "current_limit"), Some(Data::Number(16.0)));
        assert_eq!(get(&r, "mode"), Some(Data::Text("pv".into())));
        let r = charger_readings(&s.loadpoints[1]);
        assert_eq!(get(&r, "state"), Some(Data::Text("available".into())));
        let car = s.vehicle_readings(&s.vehicles[0]);
        assert_eq!(get(&car, "charge_level"), Some(Data::Number(54.0)));
        assert_eq!(get(&car, "range"), Some(Data::Number(231_000.0)));
        assert_eq!(get(&car, "charge_limit"), Some(Data::Number(80.0)));
        assert_eq!(get(&car, "charging"), Some(Data::Text("charging".into())));
        let away = s.vehicle_readings(&s.vehicles[1]);
        assert_eq!(get(&away, "charging"), Some(Data::Text("disconnected".into())));
        assert_eq!(get(&away, "charge_level"), None);
    }

    #[test]
    fn states_follow_the_loadpoint() {
        let lp = |v: Value| v;
        assert_eq!(
            charger_state(&lp(json!({"connected": false, "charging": false}))),
            "available"
        );
        assert_eq!(
            charger_state(&lp(json!({"connected": true, "charging": true}))),
            "charging"
        );
        assert_eq!(
            charger_state(&lp(json!({"connected": true, "enabled": true}))),
            "suspended_by_car"
        );
        assert_eq!(
            charger_state(&lp(json!({"connected": true, "enabled": false}))),
            "suspended_by_charger"
        );
    }

    #[test]
    fn pushed_keys_are_applied() {
        let mut s = State::from_api(&api()).unwrap();
        let msg = json!({"loadpoints.0.mode": "now", "loadpoints.1.chargePower": 1200, "loadpoints.0.smartCostLimit": 0.2, "gridPower": -3000});
        let c = s.apply(msg.as_object().unwrap());
        assert_eq!(c.loadpoints, BTreeSet::from([0, 1]));
        assert!(!c.profile && !c.vehicles);
        assert_eq!(s.loadpoints[0]["mode"], "now");
        assert!(s.loadpoints[0].get("smartCostLimit").is_none());
        let c = s.apply(json!({"loadpoints.0.vehicleSoc": 60}).as_object().unwrap());
        assert!(c.vehicles);
        let c = s.apply(json!({"loadpoints.2.title": "Carport"}).as_object().unwrap());
        assert!(c.profile);
        assert_eq!(s.loadpoints.len(), 3);
        let c = s.apply(json!({"loadpoints.9.title": "x"}).as_object().unwrap());
        assert_eq!(c, Changed::default());
        let c = s.apply(
            json!({"vehicles": {"db:1": {"title": "ID.4", "limitSoc": 90}}})
                .as_object()
                .unwrap(),
        );
        assert!(c.vehicles && c.profile);
        assert_eq!(s.vehicles.len(), 1);
    }

    fn by(r: &[SiteReading], cap: &str, value: &str) -> Option<Data> {
        r.iter()
            .find(|(c, v, _)| *c == cap && *v == value)
            .map(|(_, _, d)| d.clone())
    }

    /// A day in evcc 0.320's shape (the fixture, built from evcc's published
    /// state reference and its demo's answer): producing, the battery
    /// charging, the home returning to the grid; evcc's signs turned into
    /// HomeSM's and its kWh into Wh.
    #[test]
    fn the_site_of_a_day_in_evccs_newer_objects() {
        let s = State::from_api(&api()).unwrap();
        let v = s.site_values();
        let grid = grid_readings(v.grid.as_ref().unwrap());
        assert_eq!(
            by(&grid, "power_measurement", "power"),
            Some(Data::Number(-2498.7))
        );
        assert_eq!(
            by(&grid, "energy_meter", "imported"),
            Some(Data::Number(8_123_456.0))
        );
        assert_eq!(
            by(&grid, "energy_meter", "exported"),
            Some(Data::Number(5_310_200.0))
        );
        assert_eq!(v.pv.len(), 1);
        assert_eq!(v.pv[0].title, "Roof");
        let pv = pv_readings(&v.pv[0]);
        assert_eq!(
            by(&pv, "power_measurement", "power"),
            Some(Data::Number(-12_000.0))
        );
        assert_eq!(
            by(&pv, "energy_meter", "exported"),
            Some(Data::Number(21_345_700.0))
        );
        assert_eq!(by(&pv, "energy_meter", "imported"), None);
        assert_eq!(v.battery.len(), 1);
        assert_eq!(v.battery[0].title, "Garage battery");
        let b = battery_readings(&v.battery[0], v.battery_mode.as_deref());
        assert_eq!(by(&b, "power_measurement", "power"), Some(Data::Number(1500.0)));
        assert_eq!(
            by(&b, "energy_storage", "state"),
            Some(Data::Text("charging".into()))
        );
        assert_eq!(by(&b, "energy_storage", "level"), Some(Data::Number(54.0)));
        assert_eq!(by(&b, "energy_storage", "capacity"), Some(Data::Number(13_500.0)));
        assert_eq!(
            by(&b, "energy_storage", "mode"),
            Some(Data::Text("normal".into()))
        );
        // Charged in, discharged out.
        assert_eq!(
            by(&b, "energy_meter", "imported"),
            Some(Data::Number(2_290_800.0))
        );
        assert_eq!(
            by(&b, "energy_meter", "exported"),
            Some(Data::Number(2_100_400.0))
        );
        // The home's use, the cars included: evcc's home power (640.1 W)
        // and what the loadpoints charge (7,361.2 W and 0 W).
        assert_eq!(
            home_readings(v.home.as_ref().unwrap()),
            vec![("power_measurement", "power", Data::Number(8001.3))]
        );
    }

    /// The night after, pushed on the WebSocket as evcc does, each object
    /// whole under its key: drawing, nothing produced, discharging.
    #[test]
    fn the_site_at_night_as_pushed() {
        let mut s = State::from_api(&api()).unwrap();
        let msg = json!({
            "grid": {"name": "grid", "power": 820.5, "energy": 8124.1, "returnEnergy": 5310.2},
            "pv": [{"name": "pv1", "title": "Roof", "power": 0, "energy": 21345.7}],
            "battery": {"power": 650, "soc": 40, "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8,
                        "devices": [{"name": "battery1", "title": "Garage battery", "power": 650, "soc": 40,
                                     "capacity": 13.5, "energy": 2101.0, "returnEnergy": 2290.8}]},
            "homePower": 1470.5
        });
        let c = s.apply(msg.as_object().unwrap());
        assert!(c.site && !c.profile && c.loadpoints.is_empty());
        let v = s.site_values();
        let grid = grid_readings(v.grid.as_ref().unwrap());
        assert_eq!(by(&grid, "power_measurement", "power"), Some(Data::Number(820.5)));
        assert_eq!(
            by(&grid, "energy_meter", "imported"),
            Some(Data::Number(8_124_100.0))
        );
        let pv = pv_readings(&v.pv[0]);
        assert_eq!(by(&pv, "power_measurement", "power"), Some(Data::Number(0.0)));
        let b = battery_readings(&v.battery[0], v.battery_mode.as_deref());
        assert_eq!(by(&b, "power_measurement", "power"), Some(Data::Number(-650.0)));
        assert_eq!(
            by(&b, "energy_storage", "state"),
            Some(Data::Text("discharging".into()))
        );
        assert_eq!(
            by(&b, "energy_meter", "exported"),
            Some(Data::Number(2_101_000.0))
        );
        assert_eq!(
            home_readings(v.home.as_ref().unwrap()),
            vec![("power_measurement", "power", Data::Number(8831.7))]
        );
        // A key evcc sends again unchanged changes nothing.
        let c = s.apply(json!({"grid": msg["grid"].clone()}).as_object().unwrap());
        assert!(!c.site);
    }

    /// evcc before 0.133 sent the site in flat keys; from 0.114 to 0.300
    /// its solar meters and batteries also as lists, a battery's `energy`
    /// then naming no way.
    #[test]
    fn the_site_in_evccs_older_keys() {
        let old = State::from_api(&json!({
            "loadpoints": [], "gridPower": 812.4, "gridEnergy": 1234.5, "pvPower": 0,
            "batteryPower": 300, "batterySoc": 70.4, "batteryCapacity": 10, "homePower": 1112.4
        }))
        .unwrap();
        let v = old.site_values();
        let grid = grid_readings(v.grid.as_ref().unwrap());
        assert_eq!(by(&grid, "power_measurement", "power"), Some(Data::Number(812.4)));
        assert_eq!(
            by(&grid, "energy_meter", "imported"),
            Some(Data::Number(1_234_500.0))
        );
        assert_eq!(by(&grid, "energy_meter", "exported"), None);
        // No total of the solar's: power alone.
        assert_eq!(
            pv_readings(&v.pv[0]),
            vec![("power_measurement", "power", Data::Number(0.0))]
        );
        let b = battery_readings(&v.battery[0], None);
        assert_eq!(by(&b, "power_measurement", "power"), Some(Data::Number(-300.0)));
        assert_eq!(by(&b, "energy_storage", "level"), Some(Data::Number(70.0)));
        assert_eq!(by(&b, "energy_storage", "capacity"), Some(Data::Number(10_000.0)));
        assert_eq!(by(&b, "energy_meter", "imported"), None);
        // The home's use, from the flat key beside the grid's.
        assert_eq!(v.home.as_ref().and_then(|h| h.power), Some(1112.4));
        // With the cars' charge, never below zero.
        let low = State::from_api(&json!({
            "loadpoints": [{"chargePower": 2000}, {"chargePower": 500}], "gridPower": -3000,
            "homePower": -2600
        }))
        .unwrap();
        assert_eq!(low.site_values().home.and_then(|h| h.power), Some(0.0));
        let some = State::from_api(&json!({
            "loadpoints": [{"chargePower": 2000}, {"title": "no power"}], "gridPower": 300,
            "homePower": 450
        }))
        .unwrap();
        assert_eq!(some.site_values().home.and_then(|h| h.power), Some(2450.0));

        let lists = State::from_api(&json!({
            "loadpoints": [], "gridConfigured": false, "grid": {"power": 300},
            "pv": [{"power": 4000}, {"power": 1200, "energy": -1}],
            "battery": [{"power": -800, "soc": 99.6, "capacity": 7.7, "energy": 100}],
            "batteryMode": "unknown"
        }))
        .unwrap();
        let v = lists.site_values();
        // evcc only estimates a grid it has no meter for, and so the home's
        // use.
        assert!(v.grid.is_none());
        assert!(v.home.is_none());
        assert_eq!(v.pv.len(), 2);
        // A total below zero is none.
        assert_eq!(by(&pv_readings(&v.pv[1]), "energy_meter", "exported"), None);
        let b = battery_readings(&v.battery[0], v.battery_mode.as_deref());
        assert_eq!(by(&b, "power_measurement", "power"), Some(Data::Number(800.0)));
        assert_eq!(by(&b, "energy_storage", "level"), Some(Data::Number(100.0)));
        assert_eq!(by(&b, "energy_meter", "exported"), None);
        assert_eq!(by(&b, "energy_storage", "mode"), None);

        // An evcc without solar or batteries: none of them.
        let none = State::from_api(&json!({
            "loadpoints": [], "gridConfigured": true, "grid": {"power": 10}, "pv": [],
            "battery": {"power": 0, "soc": 0}
        }))
        .unwrap()
        .site_values();
        assert!(none.grid.is_some() && none.pv.is_empty() && none.battery.is_empty());
    }

    #[test]
    fn a_batterys_state_follows_its_power_and_charge() {
        assert_eq!(storage_state(10.5, Some(50.0)), "charging");
        assert_eq!(storage_state(-10.5, Some(50.0)), "discharging");
        assert_eq!(storage_state(10.0, Some(50.0)), "idle");
        assert_eq!(storage_state(-3.0, Some(100.0)), "full");
        assert_eq!(storage_state(0.0, Some(0.0)), "empty");
        assert_eq!(storage_state(0.0, None), "idle");
        // Charging at 100 % is still charging.
        assert_eq!(storage_state(400.0, Some(100.0)), "charging");
    }

    #[test]
    fn commands_become_requests() {
        let s = State::from_api(&api()).unwrap();
        let lp = &s.loadpoints[0];
        assert_eq!(
            request(0, lp, "start", None).unwrap(),
            ("/api/loadpoints/1/mode/now".into(), "mode", json!("now"))
        );
        assert_eq!(
            request(1, lp, "stop", None).unwrap().0,
            "/api/loadpoints/2/mode/off"
        );
        let pv = Data::Text("minpv".into());
        assert_eq!(
            request(0, lp, "set_mode", Some(&pv)).unwrap().0,
            "/api/loadpoints/1/mode/minpv"
        );
        let bad = Data::Text("fast".into());
        assert_eq!(
            request(0, lp, "set_mode", Some(&bad)).unwrap_err().code,
            code::INVALID_ARGUMENTS
        );
        let a = Data::Number(10.0);
        assert_eq!(
            request(0, lp, "set_current_limit", Some(&a)).unwrap(),
            (
                "/api/loadpoints/1/maxcurrent/10".into(),
                "maxCurrent",
                json!(10.0)
            )
        );
        let a = Data::Number(6.5);
        assert_eq!(
            request(0, lp, "set_current_limit", Some(&a)).unwrap().0,
            "/api/loadpoints/1/maxcurrent/6.5"
        );
        let low = Data::Number(5.0);
        assert_eq!(
            request(0, lp, "set_current_limit", Some(&low)).unwrap_err().code,
            code::INVALID_ARGUMENTS
        );
        assert!(shows(lp, "maxCurrent", &json!(16.0)));
        assert!(shows(lp, "mode", &json!("pv")));
        assert!(!shows(lp, "mode", &json!("now")));
        assert_eq!(vehicle_slug("db:1"), "db_1");
        assert_eq!(vehicle_slug("my car"), "my_car");
        // Never a loadpoint's or the site device's id.
        assert_eq!(vehicle_slug("lp1"), "v_lp1");
        assert_eq!(vehicle_slug("site"), "v_site");
        assert_eq!(vehicle_slug("grid"), "grid");
        assert_eq!(vehicle_slug("Polestar"), "Polestar");
    }
}
