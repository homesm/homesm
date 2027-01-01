//! Broken input never ends the module: what Tasmota devices answer over
//! HTTP and send over the broker, in clear text, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_base::{Color, Data};
use homesm_protocol::{Availability, CommandParams};
use serde_json::Value;

use crate::api::{self, Profile, Shown};
use crate::http;

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const STATUS: [&str; 5] = [
    include_str!("../tests/fixtures/plug_pow.json"),
    include_str!("../tests/fixtures/two_relays_sensors.json"),
    include_str!("../tests/fixtures/bulb_rgbcct.json"),
    include_str!("../tests/fixtures/dimmer.json"),
    include_str!("../tests/fixtures/strip_rgb_fahrenheit.json"),
];

/// What the module makes of a message of a device it knows as `p`.
fn take(p: &Profile, shown: &mut Shown, v: &Value) {
    api::state_readings(p, v);
    api::sensor_readings(p, v);
    let reported = api::reported_outputs(v);
    shown.apply(p, v);
    for (command, arg, data) in [
        ("toggle", "", Data::Null),
        ("set_level", "level", Data::Number(50.0)),
        (
            "set_color",
            "color",
            Data::Color(Color {
                xy: None,
                hs: Some([240.0, 80.0]),
                rgb: None,
            }),
        ),
        ("set_color_temperature", "kelvin", Data::Number(2700.0)),
    ] {
        let capability = match command {
            "toggle" => "onoff",
            "set_level" => "level",
            "set_color" => "color",
            _ => "color_temperature",
        };
        let mut c = CommandParams::new("op", "tasmota_x", api::LIGHT, capability, command);
        c.args = BTreeMap::from([(arg.to_owned(), data)]);
        if let Ok(plan) = api::plan(p, shown, &c) {
            plan.expect.met(shown, &reported);
            plan.expect.words();
        }
    }
}

#[test]
fn a_devices_status() {
    broken::json("Tasmota's status", &STATUS, 6_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let p = Profile::build(&v, Some("%prefix%/%topic%/"));
        api::describe("tasmota_x", "a842e3c3a1b2", &p, Availability::Online);
        take(&p, &mut Shown::default(), &v["StatusSTS"]);
        take(&p, &mut Shown::default(), &v["StatusSNS"]);
    });
}

#[test]
fn a_devices_messages() {
    let status = STATUS.map(|t| serde_json::from_str::<Value>(t).unwrap());
    let profiles = status.each_ref().map(|v| Profile::build(v, None));
    let seeds: Vec<String> = status
        .iter()
        .flat_map(|v| [v["StatusSTS"].to_string(), v["StatusSNS"].to_string()])
        .collect();
    let mut shown = Shown::default();
    broken::json("Tasmota's message", &seeds, 6_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        for p in &profiles {
            take(p, &mut shown, &v);
        }
    });
    broken::text(
        "Tasmota's names",
        &["A8:42:E3:C3:A1:B2", "192.168.1.70:80"],
        20_000,
        |t| {
            if let Some(mac) = api::hex12(t) {
                api::mac_colons(&mac);
            }
            http::authority(t);
            http::path(t, Some(t));
        },
    );
}
