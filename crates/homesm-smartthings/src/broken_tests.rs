//! Broken input never ends the module: SmartThings' event stream, devices
//! and states, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_base::Data;
use serde_json::{Value, json};

use crate::{api, model};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn the_event_stream() {
    let seeds = [
        "event: DEVICE_EVENT\ndata: {\"a\":1}\n\n:x\r\n\r\ndata:a\ndata: €\n\n".as_bytes(),
        b"data:\n\n",
    ];
    broken::bytes("an event stream", &seeds, 15_000, |b| {
        let mut s = api::Sse::default();
        for part in b.chunks(7) {
            s.feed(part);
        }
    });
}

/// A device, and its state.
const LIGHT: &str = r#"{"device":{"deviceId":"d1","label":"Lamp €","manufacturerName":"M","components":[{"id":"main","categories":[{"name":"Light"}],"capabilities":[{"id":"switch"},{"id":"switchLevel"},{"id":"colorTemperature"},{"id":"colorControl"}]}]},
    "status":{"components":{"main":{"switch":{"switch":{"value":"on"}},"switchLevel":{"level":{"value":40,"unit":"%"}},"colorTemperature":{"colorTemperature":{"value":2700,"unit":"K"}},"colorControl":{"hue":{"value":50},"saturation":{"value":80}}}}}}"#;
const CLIMATE: &str = r#"{"device":{"deviceId":"d2","components":[{"id":"main","categories":[{"name":"AirConditioner"}],"capabilities":[{"id":"switch"},{"id":"temperatureMeasurement"},{"id":"thermostatCoolingSetpoint"},{"id":"airConditionerMode"},{"id":"airConditionerFanMode"},{"id":"powerConsumptionReport"}]}]},
    "status":{"components":{"main":{"switch":{"switch":{"value":"on"}},"temperatureMeasurement":{"temperature":{"value":75,"unit":"F"}},"thermostatCoolingSetpoint":{"coolingSetpoint":{"value":24,"unit":"C"}},"airConditionerMode":{"airConditionerMode":{"value":"cool"},"supportedAcModes":{"value":["cool","dry"]}},"airConditionerFanMode":{"fanMode":{"value":"low"},"supportedAcFanModes":{"value":["low","high"]}},"powerConsumptionReport":{"powerConsumption":{"value":{"energy":1234,"power":5}}}}}}}"#;

#[test]
fn devices() {
    broken::json("a device", &[LIGHT, CLIMATE], 4_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        let st = model::parse_status(&v["status"]);
        let Some(k) = model::known(&v["device"]) else {
            return;
        };
        model::plan(&k, &st);
        model::readings(&k, &st);
        for (cap, cmd, args) in [
            ("dimmer", "set_level", json!({"level": 50})),
            ("thermostat", "set_setpoint", json!({"setpoint": 22.5})),
            ("fan", "set_speed", json!({"speed": 60})),
            ("onoff", "on", json!({})),
        ] {
            let args: BTreeMap<String, Data> = serde_json::from_value(args).unwrap();
            let _ = model::command(&k, &st, "main", cap, cmd, &args);
        }
    });
    broken::text(
        "a component or a press",
        &["main", "pushed_2x", "2nd€"],
        10_000,
        |t| {
            model::part_id(t);
            model::button_event(t);
            model::kind(t);
        },
    );
}
