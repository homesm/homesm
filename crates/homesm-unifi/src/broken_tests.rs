//! Broken input never ends the module: what a UniFi console says, damaged
//! (`homesm-base/src/broken.rs`), its updates also inside their compression.

#![allow(clippy::unwrap_used)]

use homesm_modkit::pictures;
use homesm_protocol::Availability;
use serde_json::{Value, json};

use crate::{network, protect};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn network_devices_and_clients() {
    let seeds = [
        include_str!("../tests/fixtures/network_devices.json"),
        r#"[{"mac":"00:11:22:aa:bb:cc","name":"Phone €","hostname":"p","last_seen":1795000000,"user":"00:11:22:aa:bb:cc","key":"EVT_WU_Connected"}]"#,
    ];
    broken::json("network devices", &seeds, 700, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        let list = v.as_array().or_else(|| v["data"].as_array());
        for d in list.into_iter().flatten() {
            network::describe(d);
            network::readings(d);
            network::poe_ports(d);
            let mut set = d.clone();
            network::set_poe(&mut set, 1, "off", &network::overrides(d, 1, "off"));
            network::merge(&mut set, d);
            network::client_event(d);
            if let (Some(m), Some(name)) = (d["mac"].as_str().and_then(network::mac), network::client_name(d))
            {
                network::describe_client(&m, &name, Availability::Online);
            }
            network::last_seen_ms(d);
        }
        network::known_clients(&v, &v, 10);
    });
    broken::text(
        "an address or a part",
        &["00:11:22:aa:bb:cc", "port_12"],
        15_000,
        |t| {
            if let Some(m) = network::mac(t) {
                network::hex(&m);
                network::device_id(&m);
            }
            network::part_port(t);
        },
    );
}

#[test]
fn protects_devices() {
    let nvr: Value = serde_json::from_str(include_str!("../tests/fixtures/sample_nvr.json")).unwrap();
    let nvr = protect::Nvr::from(&nvr, "x");
    let seeds = [
        include_str!("../tests/fixtures/sample_camera_all_features.json"),
        include_str!("../tests/fixtures/sample_light.json"),
        include_str!("../tests/fixtures/sample_sensor.json"),
    ];
    broken::json("a Protect device", &seeds, 500, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        protect::Nvr::from(&v, "x");
        for m in [
            protect::Model::Camera,
            protect::Model::Light,
            protect::Model::Sensor,
        ] {
            protect::describe(m, &v, &nvr);
            protect::readings(m, &v, &nvr, &protect::Detections::default());
        }
    });
}

#[test]
fn updates() {
    let action = json!({"action": "update", "modelKey": "camera", "id": "a"});
    let data = json!({"isMotionDetected": true, "name": "€"});
    let seeds = [
        protect::encode(&action, &data, false),
        protect::encode(&action, &data, true),
    ];
    broken::bytes("an update", &seeds, 15_000, |b| {
        protect::decode(b);
        pictures::is_jpeg(b);
    });
}
