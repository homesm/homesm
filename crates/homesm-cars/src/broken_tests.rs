//! Broken input never ends the module: what the car makers' services
//! answer, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::Value;

use crate::{bmw, car, skoda, tesla, volvo};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn cars() {
    let seeds = [
        include_str!("../fixtures/bmw/telematic.json"),
        include_str!("../fixtures/bmw/mappings.json"),
        include_str!("../fixtures/bmw/basic_data.json"),
        include_str!("../fixtures/skoda/vehicle.json"),
        include_str!("../fixtures/tesla/vehicle_data.json"),
        include_str!("../fixtures/tesla/vehicles.json"),
        include_str!("../fixtures/tesla/region.json"),
    ];
    broken::json("a car's answer", &seeds, 1_500, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        bmw::ours(&v);
        bmw::primary(&v);
        bmw::basic(&v);
        skoda::model(&v);
        skoda::features(&v);
        tesla::cars(&v);
        tesla::signed(&v, "5YJ3E1EA7KF317000");
        tesla::take_base(&v, None);
        for s in [bmw::status(&v), skoda::status(&v), tesla::status(&v)] {
            s.values();
            s.given();
        }
    });
    broken::text(
        "a VIN",
        &["5YJ3E1EA7KF317000, WBA€", "2026-11-11T12:10:00Z"],
        10_000,
        |t| {
            car::vin(t);
            let _ = car::vins(t);
            tesla::model(t);
            car::instant(Some(&Value::String(t.to_owned())));
        },
    );
}

#[test]
fn volvos() {
    let seeds = [
        include_str!("../fixtures/volvo/vehicle.json"),
        include_str!("../fixtures/volvo/commands.json"),
        include_str!("../fixtures/volvo/doors.json"),
        include_str!("../fixtures/volvo/windows.json"),
        include_str!("../fixtures/volvo/odometer.json"),
        include_str!("../fixtures/volvo/statistics.json"),
        include_str!("../fixtures/volvo/location.json"),
        include_str!("../fixtures/volvo/energy.json"),
    ];
    broken::json("a Volvo's answer", &seeds, 3_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        volvo::details(&v);
        volvo::features(Some(&v));
        let one = || Some(v.clone());
        let s = volvo::status(&volvo::Parts {
            doors: one(),
            windows: one(),
            odometer: one(),
            statistics: one(),
            location: one(),
            energy: one(),
            fuel: one(),
        });
        s.values();
    });
}
