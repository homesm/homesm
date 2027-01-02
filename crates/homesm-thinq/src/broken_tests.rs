//! Broken input never ends the module: LG's profiles and states, damaged
//! (`homesm-base/src/broken.rs`), and the commands made from them.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_base::Data;
use serde_json::{Value, json};

use crate::model::{self, Flat};
use crate::store::Known;

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

/// An appliance: its kind, its profile and its state.
const AIR_CONDITIONER: &str = r#"{"type":"DEVICE_AIR_CONDITIONER","profile":{"property":{
    "airConJobMode":{"currentJobMode":{"mode":["r","w"],"type":"enum","value":{"r":["AIR_CLEAN","COOL","AIR_DRY"],"w":["AIR_CLEAN","COOL","AIR_DRY"]}}},
    "airFlow":{"windStrength":{"mode":["r","w"],"type":"enum","value":{"r":["LOW","MID","HIGH","AUTO"],"w":["LOW","MID","HIGH","AUTO"]}}},
    "airQualitySensor":{"PM2":{"mode":["r"],"type":"number"},"humidity":{"mode":["r"],"type":"number"}},
    "operation":{"airConOperationMode":{"mode":["r","w"],"type":"enum","value":{"r":["POWER_ON","POWER_OFF"],"w":["POWER_ON","POWER_OFF"]}}},
    "temperature":{"currentTemperature":{"mode":["r"],"type":"number"},"targetTemperature":{"mode":["r","w"],"type":"range","value":{"r":{"max":30,"min":18,"step":1},"w":{"max":30,"min":18,"step":1}}},"unit":{"mode":["r"],"type":"enum","value":{"r":["C","F"]}}}}},
    "state":{"airConJobMode":{"currentJobMode":"COOL"},"airFlow":{"windStrength":"MID"},"airQualitySensor":{"PM2":24,"humidity":40},"operation":{"airConOperationMode":"POWER_ON"},"temperature":{"currentTemperature":25,"targetTemperature":19,"unit":"C"}}}"#;
const WASHER: &str = r#"{"type":"DEVICE_WASHER","profile":{"notification":{"push":["WASHING_IS_COMPLETE"]},"property":[{
    "cycle":{"cycleCount":{"mode":["r"],"type":"number"}},"location":{"locationName":"MAIN"},
    "operation":{"washerOperationMode":{"mode":["w"],"type":"enum","value":{"w":["START","STOP","POWER_OFF","POWER_ON"]}}},
    "remoteControlEnable":{"remoteControlEnabled":{"mode":["r"],"type":"boolean","value":{"r":[false,true]}}},
    "runState":{"currentState":{"mode":["r"],"type":"enum","value":{"r":["END","RUNNING","RINSING"]}}},
    "timer":{"remainHour":{"mode":["r"],"type":"range","value":{"r":{"max":30,"min":0,"step":1}}},"remainMinute":{"mode":["r"],"type":"range","value":{"r":{"max":59,"min":0,"step":1}}}}}]},
    "state":{"cycle":{"cycleCount":10},"location":{"locationName":"MAIN"},"remoteControlEnable":{"remoteControlEnabled":true},"runState":{"currentState":"RINSING"},"timer":{"remainHour":0,"remainMinute":45}}}"#;

/// Everything the module does with an appliance.
fn drive(v: &Value) {
    let known = Known {
        id: "d".into(),
        device_type: v["type"].as_str().unwrap_or("DEVICE_WASHER").into(),
        model: None,
        profile: v["profile"].clone(),
        events_until: 0,
    };
    let mut flat = Flat::new();
    model::flatten(&v["state"], &mut flat);
    for now in [0, 1_795_000_000_000] {
        model::readings(&known, &flat, now);
    }
    model::plan(&known, &flat);
    for (cap, cmd, args) in [
        ("thermostat", "set_setpoint", json!({"setpoint": 22.4})),
        ("thermostat", "set_mode", json!({"mode": "dry"})),
        ("fan", "set_speed", json!({"speed": 100})),
        ("operational_state", "stop", json!({})),
        ("onoff", "on", json!({})),
    ] {
        let args: BTreeMap<String, Data> = serde_json::from_value(args).unwrap();
        if let Ok(c) = model::command(&known, &flat, "main", cap, cmd, &args) {
            model::holds(&flat, &c.expect);
        }
    }
}

#[test]
fn appliances() {
    broken::json("an appliance", &[AIR_CONDITIONER, WASHER], 2_000, |t| {
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            drive(&v);
        }
    });
    broken::text("LG's words", &["RINSE_AND_SPIN", "MAIN", "€_A"], 5_000, |t| {
        model::words(t);
        model::run_state(t);
        model::push_event(t);
        model::part_id(t);
        model::family(t);
    });
}

/// A range written the wrong way round, and a remaining time that no clock
/// can hold.
#[test]
fn ranges_and_times_that_cannot_be() {
    let turned = AIR_CONDITIONER.replace(r#""max":30,"min":18"#, r#""max":18,"min":30"#);
    drive(&serde_json::from_str(&turned).unwrap());
    let long = WASHER.replace(r#""remainHour":0"#, r#""remainHour":9223372036854775807"#);
    drive(&serde_json::from_str(&long).unwrap());
}
