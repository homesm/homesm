//! Fronius's Solar API v1, plain HTTP on the home network with no password
//! (a Datamanager, a Symo GEN24, a Primo), as Fronius's inverters answer it.
//! Fronius publishes its specification only as a PDF; the fields, units and
//! signs here are those its recorded answers show (Home Assistant's and
//! pyfronius's test answers):
//!
//! - `GetPowerFlowRealtimeData.fcgi`, every read: `Site` `P_Grid` (W,
//!   positive while the home draws), `P_PV` (W, the panels', positive while
//!   producing), `P_Akku` (W, positive while the battery discharges),
//!   `Meter_Location`, and each inverter's `P`, `SOC` and `Battery_Mode`;
//!   `P_Load`, the home's use worked out by Fronius, is not taken;
//! - `GetInverterRealtimeData.cgi?Scope=Device&DeviceId=<n>&DataCollection=CommonInverterData`,
//!   every read: `TOTAL_ENERGY` (Wh produced) and each string's `UDC_k` and
//!   `IDC_k` (V, A);
//! - with the totals: `GetMeterRealtimeData.cgi?Scope=System` (the meter at
//!   the feed-in point, `Meter_Location_Current` 0:
//!   `EnergyReal_WAC_Sum_Consumed` drawn and `EnergyReal_WAC_Sum_Produced`
//!   returned, Wh, and its `Details`), `GetStorageRealtimeData.cgi?Scope=System`
//!   (`StateOfCharge_Relative`, `Capacity_Maximum` in Wh, `Details`) and
//!   `GetInverterInfo.cgi` (each inverter's `UniqueID`).
//!
//! An answer whose `Head.Status.Code` is not 0, or whose `Body.Data` is
//! empty, has nothing of that kind: no meter, no storage. A battery has no
//! totals in this API: its power and charge alone.

use std::collections::BTreeMap;

use homesm_modkit::local::{self, Call, Target};
use serde_json::Value;

use crate::model::{BATTERY, GRID, Ident, Kind, SOLAR, Thing, Values, percent, watts, wh};
use crate::source::Failure;

pub const POWER_FLOW: &str = "/solar_api/v1/GetPowerFlowRealtimeData.fcgi";
pub const METER: &str = "/solar_api/v1/GetMeterRealtimeData.cgi?Scope=System";
pub const STORAGE: &str = "/solar_api/v1/GetStorageRealtimeData.cgi?Scope=System";
pub const INVERTER_INFO: &str = "/solar_api/v1/GetInverterInfo.cgi";
/// An answer read at most.
const LIMIT: usize = 256 * 1024;
/// Inverters of one Datamanager read at most.
const MAX_INVERTERS: usize = 8;
/// Strings of one inverter read at most.
const MAX_STRINGS: usize = 8;

pub fn inverter_path(id: &str) -> String {
    format!(
        "/solar_api/v1/GetInverterRealtimeData.cgi?Scope=Device&DeviceId={id}&DataCollection=CommonInverterData"
    )
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

/// A value Fronius gives as `{"Value": …, "Unit": …}`.
fn valued(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| num(&x["Value"]))
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().chars().take(60).collect()
}

/// `Body.Data` of an answer whose status is 0; none for any other status
/// and for an empty `Data`.
pub fn data(v: &Value) -> Option<&Value> {
    if v["Head"]["Status"]["Code"].as_i64() != Some(0) {
        return None;
    }
    v["Body"]["Data"].as_object().filter(|o| !o.is_empty())?;
    Some(&v["Body"]["Data"])
}

/// An inverter of the power flow.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlowInverter {
    pub id: String,
    pub power: Option<f64>,
    pub soc: Option<f64>,
    pub battery_mode: Option<String>,
}

/// What the power flow says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Flow {
    pub grid: Option<f64>,
    pub pv: Option<f64>,
    pub akku: Option<f64>,
    pub meter_location: String,
    pub inverters: Vec<FlowInverter>,
}

/// Reads the power flow; none when it is not Fronius's.
pub fn flow(v: &Value) -> Option<Flow> {
    // A sleeping inverter's answer is Code 0 with its Site and no Inverters.
    if v["Head"]["Status"]["Code"].as_i64() != Some(0) {
        return None;
    }
    let d = &v["Body"]["Data"];
    let site = d.get("Site")?;
    let mut inverters: Vec<FlowInverter> = d["Inverters"]
        .as_object()
        .map(|o| {
            o.iter()
                .take(MAX_INVERTERS)
                .map(|(id, x)| FlowInverter {
                    id: id.chars().filter(char::is_ascii_digit).take(3).collect(),
                    power: num(&x["P"]),
                    soc: num(&x["SOC"]),
                    battery_mode: x["Battery_Mode"].as_str().map(|m| m.chars().take(40).collect()),
                })
                .filter(|i| !i.id.is_empty())
                .collect()
        })
        .unwrap_or_default();
    inverters.sort_by_key(|i| i.id.parse::<u32>().ok());
    Some(Flow {
        grid: num(&site["P_Grid"]),
        pv: num(&site["P_PV"]),
        akku: num(&site["P_Akku"]),
        meter_location: text(&site["Meter_Location"]),
        inverters,
    })
}

/// What an inverter's own answer gives: what it produced in all, and its
/// strings' power.
pub type InverterData = (Option<f64>, Vec<(String, Option<f64>)>);

/// An inverter's own answer: what it produced in all, and its strings'
/// power from their voltage and current.
pub fn inverter_data(v: &Value) -> InverterData {
    let Some(d) = data(v) else {
        return (None, Vec::new());
    };
    // A GEN24 may give 0 while it updates its firmware: no total.
    let total = valued(d, "TOTAL_ENERGY").filter(|e| *e > 0.0).and_then(wh);
    let mut strings = Vec::new();
    for k in 1..=MAX_STRINGS {
        let (u, i) = if k == 1 {
            ("UDC".to_owned(), "IDC".to_owned())
        } else {
            (format!("UDC_{k}"), format!("IDC_{k}"))
        };
        if d.get(&u).is_none() {
            break;
        }
        // What the string gives: its voltage times its current.
        let p = valued(d, &u).zip(valued(d, &i)).map(|(u, i)| watts(u * i));
        strings.push((String::new(), p));
    }
    // A string input with nothing on it gives no value at all.
    while strings.last().is_some_and(|s| s.1.is_none()) {
        strings.pop();
    }
    (total, strings)
}

/// The meter at the feed-in point: its totals and how it is known.
pub fn meter(v: &Value) -> Option<(Values, Ident)> {
    let d = data(v)?.as_object()?;
    let m = d
        .values()
        .find(|m| num(&m["Meter_Location_Current"]) == Some(0.0))?;
    let ident = Ident {
        maker: text(&m["Details"]["Manufacturer"]),
        model: text(&m["Details"]["Model"]),
        serial: text(&m["Details"]["Serial"]),
        version: String::new(),
    };
    let values = Values {
        power: num(&m["PowerReal_P_Sum"]).map(watts),
        imported: num(&m["EnergyReal_WAC_Sum_Consumed"]).and_then(wh),
        exported: num(&m["EnergyReal_WAC_Sum_Produced"]).and_then(wh),
        ..Default::default()
    };
    Some((values, ident))
}

/// The storage: its charge, its capacity in Wh and how it is known.
pub fn storage(v: &Value) -> Option<(Values, Ident)> {
    let d = data(v)?.as_object()?;
    let c = &d.values().next()?["Controller"];
    c.as_object()?;
    let ident = Ident {
        maker: text(&c["Details"]["Manufacturer"]),
        model: text(&c["Details"]["Model"]),
        serial: text(&c["Details"]["Serial"]),
        version: String::new(),
    };
    let values = Values {
        level: num(&c["StateOfCharge_Relative"]).and_then(percent),
        capacity: num(&c["Capacity_Maximum"]).filter(|c| *c > 0.0).and_then(wh),
        ..Default::default()
    };
    Some((values, ident))
}

/// Each inverter's serial number.
pub fn serials(v: &Value) -> BTreeMap<String, String> {
    data(v)
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .map(|(id, x)| (id.clone(), text(&x["UniqueID"])))
                .filter(|(_, s)| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// What the module keeps between reads of the totals.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kept {
    pub meter: Option<(Values, Ident)>,
    pub storage: Option<(Values, Ident)>,
    pub serials: BTreeMap<String, String>,
}

/// The things of one read: each inverter (`inverter_<n>`); the grid meter
/// (with a meter at the grid) and the battery (while the power flow gives
/// its power, or an inverter its mode other than disabled). The inverter
/// the battery is behind ([`battery_inverters`]) is a hybrid: one device
/// with its panels (`solar`), its battery and the meter at the feed-in point
/// (`grid`) as its parts, its `TOTAL_ENERGY`, which counts the battery's
/// discharge, a reading of its AC output. One inverter's power is the
/// panels' (`P_PV`); of several, the battery's gives `P` less `P_Akku`,
/// whose discharge its AC output carries, the others their `P`. Without a
/// hybrid the meter and the battery are devices of their own: when the
/// battery's inverter cannot be told, no inverter gives a total, and the
/// battery's power is inside one inverter's power too.
#[cfg(test)]
pub fn things(f: &Flow, inverters: &BTreeMap<String, InverterData>, kept: &Kept) -> Vec<Thing> {
    things_of(f, inverters, kept, None)
}

/// The things of one read of a source whose inverter `hybrid` was a hybrid
/// before: it stays one, the meter its grid and the battery its battery, also
/// while it sleeps (a power flow with the site and no inverter) or no
/// inverter names the battery; a part that gave nothing has no readings.
pub fn things_of(
    f: &Flow,
    inverters: &BTreeMap<String, InverterData>,
    kept: &Kept,
    hybrid: Option<&str>,
) -> Vec<Thing> {
    let mut meter = (f.meter_location == "grid").then_some(f.grid).flatten().map(|p| {
        let mut v = Values {
            power: Some(watts(p)),
            ..Default::default()
        };
        let mut ident = Ident::default();
        if let Some((m, i)) = &kept.meter {
            v.imported = m.imported;
            v.exported = m.exported;
            ident = i.clone();
        }
        (v, ident)
    });
    let one = f.inverters.len() == 1;
    let owners = battery_inverters(f);
    let told = owners.as_ref().and_then(|o| {
        f.inverters
            .iter()
            .find(|i| o.contains(&i.id))
            .map(|i| i.id.clone())
    });
    // The hybrid: the inverter the battery is behind, else the one that was.
    let hybrid = told.or_else(|| hybrid.map(str::to_owned));
    // A battery whose inverter cannot be told: no inverter's total counts.
    let untold = owners.is_none() && hybrid.is_none();
    let owners = owners.unwrap_or_default();
    let behind = |i: &FlowInverter| owners.contains(&i.id) || hybrid.as_ref() == Some(&i.id);
    let with_battery = f.inverters.iter().find(|i| behind(i));
    let mut battery = (f.akku.is_some() || with_battery.is_some()).then(|| {
        // Fronius's battery power is positive while it discharges.
        let mut v = Values {
            power: f.akku.map(|w| watts(-w)),
            level: with_battery
                .and_then(|i| i.soc)
                .and_then(percent)
                .or_else(|| kept.storage.as_ref().and_then(|s| s.0.level)),
            mode: with_battery
                .and_then(|i| i.battery_mode.clone())
                .filter(|m| *m != "disabled"),
            ..Default::default()
        };
        let mut ident = Ident::default();
        if let Some((s, i)) = &kept.storage {
            v.capacity = s.capacity;
            ident = i.clone();
        }
        (v, ident)
    });
    let mut out = Vec::new();
    if hybrid.is_none()
        && let Some((v, ident)) = meter.take()
    {
        let mut t = Thing::new("meter", Kind::Grid);
        t.values = v;
        t.ident = ident;
        out.push(t);
    }
    for inv in &f.inverters {
        let p = if one {
            // At night the panels' power is null and the inverter's 0.
            f.pv.or(inv.power.map(|_| 0.0))
        } else if behind(inv) {
            // Its AC output carries its battery's discharge (P_Akku,
            // positive while discharging), counted at the battery.
            inv.power.map(|p| p - f.akku.unwrap_or(0.0))
        } else {
            inv.power
        };
        let (total, strings) = inverters.get(&inv.id).cloned().unwrap_or_default();
        let solar = Values {
            power: p.map(|w| watts(-w)),
            exported: total.filter(|_| !behind(inv) && !untold),
            ..Default::default()
        };
        let key = format!("inverter_{}", inv.id);
        let mut t = if hybrid.as_ref() == Some(&inv.id) {
            let mut t = Thing::hybrid(key).with(SOLAR, Kind::Inverter, solar);
            if let Some((v, _)) = battery.take() {
                t = t.with(BATTERY, Kind::Battery, v);
            }
            if let Some((v, _)) = meter.take() {
                t = t.with(GRID, Kind::Grid, v);
            }
            t.ac = total;
            t
        } else {
            let mut t = Thing::new(key, Kind::Inverter);
            t.values = solar;
            t
        };
        t.strings = strings;
        t.ident.maker = "Fronius".into();
        if let Some(s) = kept.serials.get(&inv.id) {
            t.ident.serial.clone_from(s);
        }
        out.push(t);
    }
    // A hybrid asleep, its inverter not in the power flow: still one
    // device, its panels giving nothing.
    if let Some(id) = hybrid
        .as_ref()
        .filter(|id| f.inverters.iter().all(|i| i.id != **id))
    {
        let mut t = Thing::hybrid(format!("inverter_{id}")).with(SOLAR, Kind::Inverter, Values::default());
        if let Some((v, _)) = battery.take() {
            t = t.with(BATTERY, Kind::Battery, v);
        }
        if let Some((v, _)) = meter.take() {
            t = t.with(GRID, Kind::Grid, v);
        }
        t.ident.maker = "Fronius".into();
        if let Some(s) = kept.serials.get(id) {
            t.ident.serial.clone_from(s);
        }
        out.push(t);
    }
    if let Some((v, ident)) = battery {
        let mut t = Thing::new("battery", Kind::Battery);
        t.values = v;
        t.ident = ident;
        out.push(t);
    }
    out
}

/// The inverters the battery is behind: those whose `Battery_Mode` is
/// anything but disabled; failing that, with a battery (`P_Akku`), the one
/// inverter that gives no `Battery_Mode`, or among those the one that gives
/// a `SOC`. None when the battery's inverter cannot be told.
pub fn battery_inverters(f: &Flow) -> Option<Vec<String>> {
    let named: Vec<String> = f
        .inverters
        .iter()
        .filter(|i| i.battery_mode.as_deref().is_some_and(|m| m != "disabled"))
        .map(|i| i.id.clone())
        .collect();
    if !named.is_empty() || f.akku.is_none() {
        return Some(named);
    }
    // Those that give no Battery_Mode: the one of them, or the one of them
    // that gives a SOC.
    let open: Vec<&FlowInverter> = f.inverters.iter().filter(|i| i.battery_mode.is_none()).collect();
    if let [one] = open.as_slice() {
        return Some(vec![one.id.clone()]);
    }
    let soc: Vec<String> = open
        .iter()
        .filter(|i| i.soc.is_some())
        .map(|i| i.id.clone())
        .collect();
    (soc.len() == 1).then_some(soc)
}

/// One Fronius on the home network.
#[derive(Debug, Clone)]
pub struct Reader {
    target: Target,
    kept: Kept,
    /// The inverter that was a hybrid: it stays one.
    hybrid: Option<String>,
}

impl Reader {
    /// `hybrid`: the inverter a read before found a hybrid.
    pub fn new(host: &str, port: u16, hybrid: Option<String>) -> Reader {
        Reader {
            target: Target::plain(host.to_owned(), port),
            kept: Kept::default(),
            hybrid,
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Failure> {
        let at = self.target.authority();
        let a = local::send(&self.target, &Call::get(path, LIMIT))
            .await
            .map_err(|e| Failure::Unreachable(format!("nothing answers at {at}: {e}")))?;
        // A server error or an empty answer is a missed read: a Datamanager
        // or a GEN24 busy with itself answers so for a moment.
        if a.status >= 500 {
            return Err(Failure::Unreachable(format!(
                "{at} answered HTTP {} to {path}",
                a.status
            )));
        }
        if a.status != 200 {
            return Err(Failure::NotThis(format!(
                "{at} answers, but not as a Fronius inverter's Solar API does (HTTP {})",
                a.status
            )));
        }
        if a.body.iter().all(u8::is_ascii_whitespace) {
            return Err(Failure::Unreachable(format!("{at} answered {path} with nothing")));
        }
        a.json()
            .ok_or_else(|| Failure::NotThis(format!("{at} answers, but not with the Solar API's JSON")))
    }

    pub async fn read(&mut self, totals: bool) -> Result<Vec<Thing>, Failure> {
        let at = self.target.authority();
        let f = flow(&self.get(POWER_FLOW).await?).ok_or_else(|| {
            Failure::NotThis(format!(
                "{at} answers, but gives no power flow as a Fronius inverter's Solar API does"
            ))
        })?;
        let mut inverters = BTreeMap::new();
        for inv in &f.inverters {
            let v = self.get(&inverter_path(&inv.id)).await?;
            inverters.insert(inv.id.clone(), inverter_data(&v));
        }
        if totals {
            // What a Fronius does not have answers with another status.
            let meter = self.get(METER).await.ok().as_ref().and_then(meter);
            let storage = self.get(STORAGE).await.ok().as_ref().and_then(storage);
            let serials = self
                .get(INVERTER_INFO)
                .await
                .ok()
                .map(|v| serials(&v))
                .unwrap_or_default();
            self.kept = Kept {
                meter,
                storage,
                serials,
            };
        }
        let out = things_of(&f, &inverters, &self.kept, self.hybrid.as_deref());
        if let Some(t) = out.iter().find(|t| !t.streams.is_empty()) {
            self.hybrid = t.key.strip_prefix("inverter_").map(str::to_owned);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "gen24_storage_powerflow" => {
                include_str!("../tests/fixtures/fronius/gen24_storage_powerflow.json")
            }
            "gen24_powerflow" => include_str!("../tests/fixtures/fronius/gen24_powerflow.json"),
            "gen24_storage_inverter" => include_str!("../tests/fixtures/fronius/gen24_storage_inverter.json"),
            "gen24_storage_meter" => include_str!("../tests/fixtures/fronius/gen24_storage_meter.json"),
            "gen24_storage_storage" => include_str!("../tests/fixtures/fronius/gen24_storage_storage.json"),
            "gen24_storage_inverter_info" => {
                include_str!("../tests/fixtures/fronius/gen24_storage_inverter_info.json")
            }
            "symo_night_powerflow" => include_str!("../tests/fixtures/fronius/symo_night_powerflow.json"),
            "symo_storage" => include_str!("../tests/fixtures/fronius/symo_storage.json"),
            _ => panic!("{name}"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn kept() -> Kept {
        Kept {
            meter: meter(&fixture("gen24_storage_meter")),
            storage: storage(&fixture("gen24_storage_storage")),
            serials: serials(&fixture("gen24_storage_inverter_info")),
        }
    }

    fn by<'a>(t: &'a [Thing], key: &str) -> &'a Thing {
        t.iter().find(|t| t.key == key).unwrap()
    }

    /// A part's kind and values.
    fn part<'a>(t: &'a Thing, name: &str) -> (Kind, &'a Values) {
        t.parts()
            .into_iter()
            .find(|(p, _, _)| *p == name)
            .map(|(_, k, v)| (k, v))
            .unwrap()
    }

    /// A Symo GEN24 with a BYD battery as Home Assistant's recorded answers
    /// show it: drawing 2,274.9 W, the panels giving 216.4 W, the battery
    /// all but idle at 4.6 %; the meter's totals, the storage's capacity.
    /// The GEN24 is a hybrid: one device, its battery and its meter at the
    /// feed-in point parts of it.
    #[test]
    fn a_gen24_with_its_battery_as_recorded() {
        let f = flow(&fixture("gen24_storage_powerflow")).unwrap();
        let mut inv = BTreeMap::new();
        inv.insert("1".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        let t = things(&f, &inv, &kept());
        assert_eq!(t.len(), 1);
        let i = by(&t, "inverter_1");
        assert_eq!(i.kind.kind(), "solar_inverter");
        let names: Vec<&str> = i.parts().iter().map(|(p, _, _)| *p).collect();
        assert_eq!(names, ["solar", "battery", "grid"]);
        let (k, m) = part(i, "grid");
        // A meter at the feed-in point is the grid's.
        assert_eq!(k.kind(), "grid_meter");
        assert_eq!(m.power, Some(2274.9));
        assert_eq!(m.imported, Some(1_247_204.0));
        assert_eq!(m.exported, Some(1_705_128.0));
        let (k, s) = part(i, "solar");
        assert_eq!(k.kind(), "solar_inverter");
        assert_eq!(s.power, Some(-216.4));
        // Its total counts the battery's discharge too: no meter, a reading
        // of its AC output.
        assert_eq!(s.exported, None);
        assert_eq!(i.ac, Some(7_512_794.0));
        assert_eq!(i.ident.serial, "12345678");
        // 419.10 V at 0.3952 A, 318.81 V at 0.3564 A; the third input empty.
        assert_eq!(
            i.strings,
            [("".to_owned(), Some(165.6)), ("".to_owned(), Some(113.6))]
        );
        let (k, b) = part(i, "battery");
        assert_eq!(k.kind(), "home_battery");
        assert_eq!(b.power, Some(-0.2));
        assert_eq!(b.level, Some(4.6));
        assert_eq!(b.capacity, Some(16_588.0));
        assert_eq!(b.mode.as_deref(), Some("suspended"));
        assert_eq!(b.imported, None);
    }

    /// A day built from the same answer: producing 4,000 W, the battery
    /// charging with 1,500 W (Fronius's `P_Akku` below zero), returning
    /// 2,000 W (`P_Grid` below zero); signs turned.
    #[test]
    fn a_day_producing_charging_and_returning() {
        let mut v = fixture("gen24_storage_powerflow");
        let site = &mut v["Body"]["Data"]["Site"];
        site["P_PV"] = 4000.0.into();
        site["P_Akku"] = (-1500.0).into();
        site["P_Grid"] = (-2000.0).into();
        v["Body"]["Data"]["Inverters"]["1"]["Battery_Mode"] = "normal".into();
        let t = things(&flow(&v).unwrap(), &BTreeMap::new(), &Kept::default());
        let i = by(&t, "inverter_1");
        assert_eq!(part(i, "grid").1.power, Some(-2000.0));
        assert_eq!(part(i, "solar").1.power, Some(-4000.0));
        assert_eq!(part(i, "battery").1.power, Some(1500.0));
    }

    /// A night: a Symo with no battery as recorded (drawing, nothing from
    /// the panels), and one built with its battery discharging.
    #[test]
    fn a_night_drawing_and_discharging() {
        let t = things(
            &flow(&fixture("symo_night_powerflow")).unwrap(),
            &BTreeMap::new(),
            &Kept::default(),
        );
        assert_eq!(t.len(), 2);
        assert_eq!(by(&t, "meter").values.power, Some(975.3));
        assert_eq!(by(&t, "inverter_1").values.power, Some(0.0));
        let mut v = fixture("gen24_storage_powerflow");
        let site = &mut v["Body"]["Data"]["Site"];
        site["P_PV"] = Value::Null;
        site["P_Akku"] = 650.4.into();
        site["P_Grid"] = 310.2.into();
        v["Body"]["Data"]["Inverters"]["1"]["SOC"] = 38.0.into();
        let t = things(&flow(&v).unwrap(), &BTreeMap::new(), &Kept::default());
        let i = by(&t, "inverter_1");
        let b = part(i, "battery").1;
        assert_eq!((b.power, b.level), (Some(-650.4), Some(38.0)));
        assert_eq!(part(i, "solar").1.power, Some(0.0));
        // Asleep after a hybrid read: the site and no inverter. The hybrid
        // stays one device, the meter its grid, no device of its own.
        let asleep = serde_json::json!({
            "Body": {"Data": {"Site": {"Meter_Location": "grid", "P_Grid": 250.5, "P_PV": null,
                                       "P_Akku": null}, "Inverters": {}}},
            "Head": {"Status": {"Code": 0}}
        });
        let t = things_of(
            &flow(&asleep).unwrap(),
            &BTreeMap::new(),
            &Kept::default(),
            Some("1"),
        );
        assert_eq!(t.len(), 1);
        let i = by(&t, "inverter_1");
        assert_eq!(part(i, "grid").1.power, Some(250.5));
        assert_eq!(part(i, "solar").1.power, None);
        // Its owner not told for a moment: still the hybrid's battery.
        let mut untold = fixture("gen24_storage_powerflow");
        if let Some(o) = untold["Body"]["Data"]["Inverters"]["1"].as_object_mut() {
            o.remove("Battery_Mode");
            o.remove("SOC");
        }
        untold["Body"]["Data"]["Inverters"]["2"] = serde_json::json!({"DT": 1, "P": 100.0});
        let t = things_of(
            &flow(&untold).unwrap(),
            &BTreeMap::new(),
            &Kept::default(),
            Some("1"),
        );
        assert!(t.iter().all(|t| t.key != "meter" && t.key != "battery"));
        assert!(part(by(&t, "inverter_1"), "battery").1.power.is_some());
    }

    /// A GEN24 and a Symo, the GEN24's battery discharging 600 W: the GEN24
    /// gives its AC power less the battery's, the Symo its own, and only
    /// the Symo's total counts as produced. Built from the recorded answers.
    #[test]
    fn several_inverters_and_a_battery_count_it_once() {
        let mut v = fixture("gen24_storage_powerflow");
        let d = &mut v["Body"]["Data"];
        d["Site"]["P_PV"] = 3000.0.into();
        d["Site"]["P_Akku"] = 600.0.into();
        d["Inverters"]["1"]["P"] = 1500.0.into();
        d["Inverters"]["1"]["Battery_Mode"] = "normal".into();
        d["Inverters"]["2"] = serde_json::json!({"DT": 121, "P": 2000.0, "E_Total": 44186900});
        let mut inv = BTreeMap::new();
        inv.insert("1".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        inv.insert("2".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        let t = things(&flow(&v).unwrap(), &inv, &Kept::default());
        let gen24 = by(&t, "inverter_1");
        assert_eq!(part(gen24, "solar").1.power, Some(-900.0));
        assert_eq!(part(gen24, "solar").1.exported, None);
        assert_eq!(part(gen24, "battery").1.power, Some(-600.0));
        // The Symo is an inverter of its own.
        assert_eq!(by(&t, "inverter_2").values.power, Some(-2000.0));
        assert_eq!(by(&t, "inverter_2").values.exported, Some(7_512_794.0));
        assert!(by(&t, "inverter_2").streams.is_empty());
        // A GEN24 without a battery gives its total.
        let mut alone = BTreeMap::new();
        alone.insert("1".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        let t = things(
            &flow(&fixture("gen24_powerflow")).unwrap(),
            &alone,
            &Kept::default(),
        );
        assert_eq!(by(&t, "inverter_1").values.exported, Some(7_512_794.0));
    }

    /// A battery known by its power alone, no inverter giving its
    /// `Battery_Mode`: the one inverter is its, or among several the one
    /// with a `SOC`; when none can be told, no inverter's total counts.
    #[test]
    fn the_batterys_inverter_without_a_battery_mode() {
        let mut v = fixture("gen24_storage_powerflow");
        let d = &mut v["Body"]["Data"];
        if let Some(o) = d["Inverters"]["1"].as_object_mut() {
            o.remove("Battery_Mode");
        }
        let mut inv = BTreeMap::new();
        inv.insert("1".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        inv.insert("2".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        let t = things(&flow(&v).unwrap(), &inv, &Kept::default());
        assert_eq!(part(by(&t, "inverter_1"), "solar").1.exported, None);
        assert!(part(by(&t, "inverter_1"), "battery").1.power.is_some());
        // Two inverters, the battery's giving a SOC.
        let d = &mut v["Body"]["Data"];
        d["Site"]["P_Akku"] = 600.0.into();
        d["Inverters"]["1"]["P"] = 1500.0.into();
        d["Inverters"]["2"] = serde_json::json!({"DT": 121, "P": 2000.0});
        let t = things(&flow(&v).unwrap(), &inv, &Kept::default());
        assert_eq!(part(by(&t, "inverter_1"), "solar").1.power, Some(-900.0));
        assert_eq!(part(by(&t, "inverter_1"), "solar").1.exported, None);
        assert_eq!(by(&t, "inverter_2").values.exported, Some(7_512_794.0));
        // Neither gives a SOC: the battery's inverter cannot be told, so no
        // hybrid: the battery and the meter are devices of their own.
        if let Some(o) = v["Body"]["Data"]["Inverters"]["1"].as_object_mut() {
            o.remove("SOC");
        }
        let t = things(&flow(&v).unwrap(), &inv, &Kept::default());
        assert_eq!(by(&t, "inverter_1").values.power, Some(-1500.0));
        assert!(t.iter().all(|t| t.streams.is_empty()));
        assert_eq!(by(&t, "battery").values.power, Some(-600.0));
        assert_eq!(by(&t, "meter").kind, Kind::Grid);
        assert!(
            t.iter()
                .filter(|t| t.kind == Kind::Inverter)
                .all(|t| t.values.exported.is_none())
        );
    }

    /// A mixed site: one inverter's battery mode disabled, the battery behind
    /// the other, which gives none.
    #[test]
    fn a_mixed_sites_battery_is_behind_the_inverter_that_names_no_mode() {
        let mut v = fixture("gen24_storage_powerflow");
        let d = &mut v["Body"]["Data"];
        d["Site"]["P_Akku"] = 600.0.into();
        d["Inverters"]["1"]["Battery_Mode"] = "disabled".into();
        d["Inverters"]["2"] = serde_json::json!({"DT": 1, "P": 1500.0});
        let mut inv = BTreeMap::new();
        inv.insert("1".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        inv.insert("2".to_owned(), inverter_data(&fixture("gen24_storage_inverter")));
        let t = things(&flow(&v).unwrap(), &inv, &Kept::default());
        assert_eq!(part(by(&t, "inverter_2"), "solar").1.power, Some(-900.0));
        assert_eq!(part(by(&t, "inverter_2"), "solar").1.exported, None);
        assert_eq!(by(&t, "inverter_1").values.exported, Some(7_512_794.0));
    }

    /// A GEN24 without a battery: none, its mode disabled; no storage where
    /// the Datamanager says it has none (code 255); a total of 0 while the
    /// firmware updates is none; another answer is not Fronius's.
    #[test]
    fn what_a_fronius_does_not_have() {
        let t = things(
            &flow(&fixture("gen24_powerflow")).unwrap(),
            &BTreeMap::new(),
            &Kept::default(),
        );
        assert!(t.iter().all(|t| t.key != "battery" && t.streams.is_empty()));
        // Without a battery the inverter is no hybrid: the meter is a device
        // of its own.
        assert_eq!(by(&t, "meter").kind.kind(), "grid_meter");
        assert!(storage(&fixture("symo_storage")).is_none());
        let mut v = fixture("gen24_storage_inverter");
        v["Body"]["Data"]["TOTAL_ENERGY"]["Value"] = 0.into();
        assert_eq!(inverter_data(&v).0, None);
        assert!(flow(&serde_json::json!({"hello": 1})).is_none());
        let mut produce_only = fixture("symo_night_powerflow");
        produce_only["Body"]["Data"]["Site"]["Meter_Location"] = "unknown".into();
        produce_only["Body"]["Data"]["Site"]["P_Grid"] = Value::Null;
        let t = things(&flow(&produce_only).unwrap(), &BTreeMap::new(), &Kept::default());
        assert!(t.iter().all(|t| t.key != "meter"));
    }
}
