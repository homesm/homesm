//! A core with a plug and a lamp, for the tests of the clock (clock_at_start.rs,
//! clock_ahead.rs).

use std::path::Path;
use std::sync::Arc;

use homesm_base::{Data, Quality};
use homesm_core::{Config, Core};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};

pub const MODULE: &str = "zigbee";

pub async fn open(dir: &Path) -> Arc<Core> {
    std::fs::create_dir_all(dir.join("run")).unwrap();
    let core = Core::open(Config {
        data_dir: dir.to_path_buf(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    core.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "plug",
                vec![Identifier::new("zigbee_ieee", "plug")],
                Availability::Online,
                vec![Part::new(
                    "main",
                    vec![
                        PartCapability::new("energy_meter"),
                        PartCapability::new("temperature_measurement"),
                    ],
                )],
            )
            .kind("plug")
            .model("Test"),
            proto::Device::new(
                "lamp",
                vec![Identifier::new("zigbee_ieee", "lamp")],
                Availability::Online,
                vec![Part::new("main", vec![PartCapability::new("onoff")])],
            )
            .kind("light")
            .model("Test"),
        ],
        true,
    );
    core
}

/// The plug's meter says `wh` and its thermometer 21 °C, at `at` by the clock the module sees.
pub fn reads(core: &Arc<Core>, wh: f64, at: i64) {
    let one = |cap: &str, value: &str, x: f64| {
        Reading::new("plug", "main", cap, value, Data::Number(x))
            .at(at)
            .quality(Quality::Fresh)
    };
    core.module_readings(
        MODULE,
        vec![
            one("energy_meter", "imported", wh),
            one("temperature_measurement", "temperature", 21.0 + wh % 7.0),
        ],
    );
}
