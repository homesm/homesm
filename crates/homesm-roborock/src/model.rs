//! What a robot is in HomeSM: a device of kind `vacuum` with `vacuum`,
//! `battery` and `identify` on its part `main`, and a part with
//! `supply_level` for each brush, filter and sensor it wears out; its values
//! from the robot's status (`get_status`), its consumables
//! (`get_consumable`) and the data points it pushes.
//!
//! The robots' state, error and level codes are as python-roborock
//! (Apache-2.0) and Home Assistant's Roborock integration read them.

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability};
use serde_json::{Map, Value as Json};

use crate::rpc::dps;
use crate::store::Robot;

/// `vacuum`'s `state` for a robot's state code.
pub fn state(code: i64) -> &'static str {
    match code {
        8 | 100 | 22 | 23 | 25 => "docked",
        1 | 4 | 5 | 7 | 11 | 16 | 17 | 18 | 29 | 30 | 32 | 6301..=6307 => "cleaning",
        10 => "paused",
        6 | 15 | 26 => "returning",
        9 | 12 => "error",
        _ => "idle",
    }
}

/// What an error code means, in words; none for 0.
pub fn error_text(code: i64) -> Option<String> {
    let t = match code {
        0 => return None,
        1 => "Lidar blocked",
        2 => "Bumper stuck",
        3 => "Wheels lifted",
        4 => "Cliff sensor error",
        5 => "Main brush jammed",
        6 => "Side brush jammed",
        7 => "Wheels jammed",
        8 => "Robot trapped",
        9 => "No dustbin",
        10 => "Filter wet or blocked",
        11 => "Strong magnetic field",
        12 => "Low battery",
        13 => "Charging error",
        14 => "Battery error",
        15 => "Wall sensor dirty",
        16 => "Robot tilted",
        17 => "Side brush error",
        18 => "Fan error",
        19 => "The dock has no power",
        20 => "Optical flow sensor dirty",
        21 => "Vertical bumper pressed",
        22 => "Dock locator error",
        23 => "Could not return to the dock",
        24 => "No-go zone detected",
        25 => "Camera error",
        26 => "Wall sensor error",
        27 => "VibraRise jammed",
        28 => "Robot on carpet",
        29 => "Filter blocked",
        30 => "Invisible wall detected",
        31 => "Cannot cross the carpet",
        32 => "Internal error",
        34 => "Clean the auto-empty dock",
        35 => "Auto-empty dock voltage error",
        36 | 45 => "Wash roller may be jammed",
        37 => "Wash roller not lowered properly",
        38 => "Check the clean water tank",
        39 => "Check the dirty water tank",
        40 => "Reinstall the water filter",
        41 => "Clean water tank empty",
        42 => "Check that the water filter is installed",
        43 => "Positioning button error",
        44 => "Clean the dock's water filter",
        48 => "Water could not be pumped up",
        49 => "Water could not be drained",
        51 => "Too hot: the robot protects itself",
        52 | 55 => "Check the cleaning tray",
        53 => "The cleaning tray is full of water",
        54 => "The water tank dropped",
        56 => "Speaker error",
        n => return Some(format!("Error {n}")),
    };
    Some(t.to_owned())
}

/// A level's name by its code: suction, mop water, mopping.
pub fn level_name(code: u32) -> Option<&'static str> {
    Some(match code {
        38 | 101 => "Quiet",
        60 | 102 => "Balanced",
        75 | 103 => "Turbo",
        100 | 104 => "Max",
        105 => "Off",
        106 | 204 | 207 | 302 => "Custom",
        108 => "Max+",
        110 | 209 | 306 => "Smart",
        200 => "Off",
        201 => "Low",
        202 => "Medium",
        203 => "High",
        208 => "Extreme",
        300 => "Standard",
        301 => "Deep",
        303 => "Deep+",
        304 => "Fast",
        _ => return None,
    })
}

/// The levels a robot offers, from its status: the suction of its
/// generation (codes from 101, or the older 38 to 100) with any it reports
/// beside them; the mop's water and the mopping where it reports them.
pub fn levels(status: &Map<String, Json>) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    let code = |k: &str| status.get(k).and_then(Json::as_u64).map(|c| c as u32);
    let mut fan: Vec<u32> = match code("fan_power") {
        Some(c) if c >= 101 => vec![101, 102, 103, 104],
        Some(_) => vec![38, 60, 75, 100],
        None => Vec::new(),
    };
    let mut water = Vec::new();
    if let Some(w) = code("water_box_mode") {
        water = vec![200, 201, 202, 203];
        if fan.first() == Some(&101) {
            fan.push(105);
        }
        if !water.contains(&w) && level_name(w).is_some() {
            water.push(w);
        }
    }
    if let Some(f) = code("fan_power")
        && !fan.contains(&f)
        && level_name(f).is_some()
    {
        fan.push(f);
    }
    let mut mop = Vec::new();
    if let Some(m) = code("mop_mode") {
        mop = vec![300, 301, 303, 304];
        if !mop.contains(&m) && level_name(m).is_some() {
            mop.push(m);
        }
    }
    (fan, water, mop)
}

/// The code of a level by its name among those the robot offers.
pub fn level_code(offered: &[u32], name: &str) -> Option<u32> {
    offered
        .iter()
        .copied()
        .find(|c| level_name(*c).is_some_and(|n| n.eq_ignore_ascii_case(name.trim())))
}

/// The parts it wears out: its part, label, the consumable's key and how
/// long it lasts in seconds.
pub const SUPPLIES: &[(&str, &str, &str, f64)] = &[
    ("main_brush", "Main brush", "main_brush_work_time", 300.0 * 3600.0),
    ("side_brush", "Side brush", "side_brush_work_time", 200.0 * 3600.0),
    ("filter", "Filter", "filter_work_time", 150.0 * 3600.0),
    ("sensors", "Sensors", "sensor_dirty_time", 30.0 * 3600.0),
];

/// The status key a pushed data point changes.
pub fn dps_key(code: u32) -> Option<&'static str> {
    Some(match code {
        dps::ERROR_CODE => "error_code",
        dps::STATE => "state",
        dps::BATTERY => "battery",
        dps::FAN_POWER => "fan_power",
        dps::WATER_BOX_MODE => "water_box_mode",
        dps::MAIN_BRUSH_WORK_TIME => "main_brush_work_time",
        dps::SIDE_BRUSH_WORK_TIME => "side_brush_work_time",
        dps::FILTER_WORK_TIME => "filter_work_time",
        _ => return None,
    })
}

fn names(codes: &[u32]) -> Vec<String> {
    codes
        .iter()
        .filter_map(|c| level_name(*c))
        .map(str::to_owned)
        .collect()
}

/// The device's parts.
pub fn parts(r: &Robot) -> Vec<Part> {
    let mut features = Vec::new();
    let mut values = vec!["error"];
    let mut cap = PartCapability::new("vacuum");
    if !r.rooms.is_empty() {
        features.push("rooms");
        cap = cap.with_limit(
            "room",
            Limits::new().options(r.rooms.iter().map(|x| x.name.clone()).collect::<Vec<_>>()),
        );
    }
    for (feature, codes) in [
        ("fan_speed", &r.fan),
        ("water_level", &r.water),
        ("mop_mode", &r.mop),
    ] {
        if !codes.is_empty() {
            features.push(feature);
            values.push(feature);
            cap = cap.with_limit(feature, Limits::new().options(names(codes)));
        }
    }
    let cap = cap.with_features(&features).with_values(&values);
    let mut parts = vec![Part::new(
        "main",
        vec![
            cap,
            PartCapability::new("battery"),
            PartCapability::new("identify"),
        ],
    )];
    for (part, label, _, _) in SUPPLIES {
        parts.push(
            Part::new(
                *part,
                vec![PartCapability::new("supply_level").with_values(&["level"])],
            )
            .label((*label).to_owned()),
        );
    }
    parts
}

pub fn device(r: &Robot, availability: Availability, name: Option<String>) -> Device {
    Device::new(
        r.duid.clone(),
        vec![Identifier::new("vendor", format!("roborock:{}", r.duid))],
        availability,
        parts(r),
    )
    .maker("Roborock".to_owned())
    .model((!r.product.is_empty()).then(|| r.product.clone()))
    .model_id((!r.model.is_empty()).then(|| r.model.clone()))
    .kind("vacuum".to_owned())
    .suggested_name(name)
}

/// One value of a part.
pub type Value = (&'static str, &'static str, &'static str, Data);

/// Every value of the robot now, from its status and consumables.
pub fn values(r: &Robot, status: &Map<String, Json>, consumable: &Map<String, Json>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let int = |k: &str| status.get(k).and_then(Json::as_i64);
    if let Some(s) = int("state") {
        out.push(("main", "vacuum", "state", Data::Text(state(s).into())));
    }
    if let Some(e) = int("error_code") {
        out.push((
            "main",
            "vacuum",
            "error",
            error_text(e).map_or(Data::Null, Data::Text),
        ));
    }
    for (key, value, offered) in [
        ("fan_power", "fan_speed", &r.fan),
        ("water_box_mode", "water_level", &r.water),
        ("mop_mode", "mop_mode", &r.mop),
    ] {
        if offered.is_empty() {
            continue;
        }
        if let Some(c) = int(key) {
            out.push((
                "main",
                "vacuum",
                value,
                level_name(c as u32).map_or(Data::Null, |n| Data::Text(n.to_owned())),
            ));
        }
    }
    if let Some(b) = int("battery") {
        out.push(("main", "battery", "level", Data::Number(b.clamp(0, 100) as f64)));
    }
    for (part, _, key, life) in SUPPLIES {
        let Some(t) = consumable
            .get(*key)
            .or_else(|| status.get(*key))
            .and_then(Json::as_f64)
        else {
            continue;
        };
        let left = (100.0 - t / life * 100.0).clamp(0.0, 100.0).round();
        let st = if left <= 0.0 {
            "empty"
        } else if left < 10.0 {
            "low"
        } else {
            "ok"
        };
        out.push((part, "supply_level", "state", Data::Text(st.into())));
        out.push((part, "supply_level", "level", Data::Number(left)));
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::store::Room;
    use serde_json::json;

    fn robot() -> Robot {
        Robot {
            duid: "6HL2zfniaoYYV01CfVuFhL".into(),
            product: "Roborock S7".into(),
            model: "roborock.vacuum.a15".into(),
            firmware: "02.29.02".into(),
            pv: "1.0".into(),
            rooms: vec![
                Room {
                    segment: 16,
                    name: "Kitchen".into(),
                },
                Room {
                    segment: 17,
                    name: "Hall".into(),
                },
            ],
            ip: None,
            fan: vec![],
            water: vec![],
            mop: vec![],
            rooms_at: 0,
        }
    }

    fn get<'a>(v: &'a [Value], part: &str, value: &str) -> Option<&'a Data> {
        v.iter().find(|x| x.0 == part && x.2 == value).map(|x| &x.3)
    }

    #[test]
    fn states_errors_and_levels() {
        assert_eq!(state(8), "docked");
        assert_eq!(state(18), "cleaning");
        assert_eq!(state(10), "paused");
        assert_eq!(state(6), "returning");
        assert_eq!(state(12), "error");
        assert_eq!(state(3), "idle");
        assert_eq!(error_text(0), None);
        assert_eq!(error_text(5).as_deref(), Some("Main brush jammed"));
        assert_eq!(error_text(777).as_deref(), Some("Error 777"));
        let s = json!({"state": 8, "fan_power": 108, "water_box_mode": 202, "mop_mode": 300});
        let (fan, water, mop) = levels(s.as_object().unwrap());
        assert_eq!(fan, [101, 102, 103, 104, 105, 108]);
        assert_eq!(water, [200, 201, 202, 203]);
        assert_eq!(mop, [300, 301, 303, 304]);
        let (fan, water, _) = levels(json!({"fan_power": 60}).as_object().unwrap());
        assert_eq!((fan, water), (vec![38, 60, 75, 100], vec![]));
        assert_eq!(level_code(&[101, 102, 103], "turbo"), Some(103));
        assert_eq!(level_code(&[101, 102], "Max"), None);
    }

    #[test]
    fn a_robot_with_rooms_levels_and_supplies() {
        let mut r = robot();
        r.fan = vec![101, 102, 103, 104];
        r.water = vec![200, 201, 202, 203];
        let d = serde_json::to_value(device(&r, Availability::Online, Some("Robbie".into()))).unwrap();
        assert_eq!(d["kind"], "vacuum");
        let v = &d["parts"][0]["capabilities"][0];
        assert_eq!(v["features"], json!(["rooms", "fan_speed", "water_level"]));
        assert_eq!(v["limits"]["room"]["options"], json!(["Kitchen", "Hall"]));
        assert_eq!(
            v["limits"]["fan_speed"]["options"],
            json!(["Quiet", "Balanced", "Turbo", "Max"])
        );
        assert_eq!(d["parts"][1]["label"], "Main brush");
        let st = json!({"state": 5, "battery": 87, "error_code": 0, "fan_power": 103, "water_box_mode": 201});
        let cons = json!({"main_brush_work_time": 540000, "side_brush_work_time": 720000, "filter_work_time": 513000, "sensor_dirty_time": 0});
        let v = values(&r, st.as_object().unwrap(), cons.as_object().unwrap());
        assert_eq!(get(&v, "main", "state"), Some(&Data::Text("cleaning".into())));
        assert_eq!(get(&v, "main", "error"), Some(&Data::Null));
        assert_eq!(get(&v, "main", "fan_speed"), Some(&Data::Text("Turbo".into())));
        assert_eq!(get(&v, "main", "water_level"), Some(&Data::Text("Low".into())));
        assert_eq!(get(&v, "main", "level"), Some(&Data::Number(87.0)));
        assert_eq!(get(&v, "main_brush", "level"), Some(&Data::Number(50.0)));
        assert_eq!(get(&v, "side_brush", "state"), Some(&Data::Text("empty".into())));
        assert_eq!(get(&v, "filter", "state"), Some(&Data::Text("low".into())));
        assert_eq!(get(&v, "sensors", "level"), Some(&Data::Number(100.0)));
    }
}
