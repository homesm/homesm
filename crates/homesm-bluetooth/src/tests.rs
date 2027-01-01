#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

#[test]
fn ids_and_parts() {
    assert_eq!(
        device_id(Some(&[0xA4, 0xC1, 0x38, 0x12, 0x34, 0x56]), None),
        "bt_a4c138123456"
    );
    let b = device_id(None, Some("e2c56db5-dffb-48d2-b060-d0f5a71096e0:1:258"));
    assert!(b.starts_with("ib_") && b.len() == 15);
    assert_eq!(
        b,
        device_id(None, Some("e2c56db5-dffb-48d2-b060-d0f5a71096e0:1:258"))
    );
    assert_eq!(part_of(1, "temperature_measurement"), "main");
    assert_eq!(part_of(2, "temperature_measurement"), "main_2");
    assert_eq!(part_of(1, "gas_meter"), "gas");
    assert_eq!(part_of(2, "water_meter"), "water_2");
    assert!(optional("battery", "level"));
    assert!(optional("presence", "distance"));
    assert!(!optional("temperature_measurement", "temperature"));
}

#[test]
fn every_reading_is_in_the_catalogue() {
    let cat = homesm_base::catalogue::Catalogue::get();
    let all = [
        Measure::Temperature(1.0),
        Measure::Humidity(1.0),
        Measure::Pressure(1.0),
        Measure::Illuminance(1.0),
        Measure::Battery(1.0),
        Measure::BatteryLow(true),
        Measure::BatteryVoltage(1.0),
        Measure::Power(1.0),
        Measure::Voltage(1.0),
        Measure::Current(1.0),
        Measure::Energy(1.0),
        Measure::Gas(1.0),
        Measure::Water(1.0),
        Measure::GasFlow(1.0),
        Measure::WaterFlow(1.0),
        Measure::Co2(1.0),
        Measure::Pm25(1.0),
        Measure::Pm10(1.0),
        Measure::Open(true),
        Measure::Leak(true),
        Measure::Occupied(true),
        Measure::Smoke(true),
        Measure::CarbonMonoxide(true),
    ];
    let mut pairs: Vec<(&str, &str)> = all.iter().map(|m| (m.target().0, m.target().1)).collect();
    for f in [
        Family::Bthome,
        Family::Xiaomi,
        Family::Ibeacon,
        Family::Govee,
        Family::Ruuvi,
        Family::Switchbot,
    ] {
        pairs.extend(typical(f, None));
    }
    for m in ["Meter Pro CO2", "Contact Sensor", "Motion Sensor"] {
        pairs.extend(typical(Family::Switchbot, Some(m)));
    }
    pairs.extend(typical(Family::Xiaomi, Some("LYWSD03MMC")));
    pairs.extend(typical(Family::Xiaomi, Some("HHCCJCY01")));
    pairs.push(("signal", "strength"));
    for (c, v) in pairs {
        let cap = cat.capability(c).unwrap_or_else(|| panic!("no capability {c}"));
        assert!(cap.values.iter().any(|x| x.id == v), "{c} has no value {v}");
    }
    assert!(
        cat.capability("button")
            .unwrap()
            .events
            .iter()
            .any(|e| e.id == "multi_pressed")
    );
}

#[test]
fn kinds_are_in_the_catalogue() {
    let cat = homesm_base::catalogue::Catalogue::get();
    for (family, model) in [
        (Family::Ibeacon, None),
        (Family::Govee, Some("H5075")),
        (Family::Ruuvi, None),
        (Family::Xiaomi, Some("LYWSD03MMC")),
        (Family::Xiaomi, Some("RTCGQ02LM")),
        (Family::Xiaomi, Some("MCCGQ02HL")),
        (Family::Xiaomi, Some("SJWS01LM")),
    ] {
        let s = Saved {
            id: "x".into(),
            family,
            address: None,
            beacon: None,
            model: model.map(str::to_owned),
            key: None,
            on_event: false,
            reports: Vec::new(),
        };
        let k = kind_of(&s).unwrap();
        assert!(cat.kind(k).is_some(), "no kind {k}");
    }
}

/// A flow its advertisement gives no meter for is the device's one gas or
/// water meter's; a BTHome device that counts only gas or only water is
/// that meter.
#[test]
fn a_gas_or_water_meter_s_flow_and_kind() {
    let of = |caps: &[&str]| -> Vec<(String, String, String)> {
        caps.iter()
            .map(|c| (part_of(1, c), (*c).to_owned(), "volume".to_owned()))
            .collect()
    };
    assert_eq!(flow_of(&of(&["gas_meter"]), 2.5), Some(Measure::GasFlow(2.5)));
    assert_eq!(flow_of(&of(&["water_meter"]), 2.5), Some(Measure::WaterFlow(2.5)));
    assert_eq!(flow_of(&of(&["gas_meter", "water_meter"]), 2.5), None);
    assert_eq!(flow_of(&[], 2.5), None);
    let cat = homesm_base::catalogue::Catalogue::get();
    for (caps, kind) in [
        (vec!["gas_meter"], Some("gas_meter")),
        (vec!["water_meter"], Some("water_meter")),
        (vec!["water_meter", "gas_meter"], None),
        (vec!["gas_meter", "energy_meter"], None),
        (vec!["temperature_measurement"], None),
    ] {
        let s = Saved {
            id: "x".into(),
            family: Family::Bthome,
            address: None,
            beacon: None,
            model: None,
            key: None,
            on_event: false,
            reports: of(&caps),
        };
        assert_eq!(kind_of(&s), kind, "{caps:?}");
        if let Some(k) = kind {
            assert!(cat.kind(k).is_some(), "{k}");
        }
    }
    assert_eq!(of(&["gas_meter"])[0].0, "gas");
    assert!(optional("water_meter", "flow"));
}

/// A gas or a water meter's part is of its meter's kind, labelled "Gas" or
/// "Water" ("Water 2" for a second); the others as before.
#[test]
fn a_meter_s_part_has_its_kind_and_label() {
    for (part, label, kind) in [
        ("gas", Some("Gas"), Some("gas_meter")),
        ("gas_2", Some("Gas 2"), Some("gas_meter")),
        ("water", Some("Water"), Some("water_meter")),
        ("water_2", Some("Water 2"), Some("water_meter")),
        ("main", None, None),
        ("main_2", Some("Sensor 2"), None),
        ("button_1", Some("Button 1"), None),
    ] {
        let (l, k) = part_label(part);
        assert_eq!((l.as_deref(), k), (label, kind), "{part}");
    }
    let cat = homesm_base::catalogue::Catalogue::get();
    assert!(cat.kind("gas_meter").is_some() && cat.kind("water_meter").is_some());
}
