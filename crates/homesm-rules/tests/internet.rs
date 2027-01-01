//! Rules that use a device whose values come from the internet (a weather
//! service) are marked as needing it, and so are the rules that run a
//! routine which does; the others work without it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use homesm_rules::{DeviceInfo, DocKind, PartInfo};
use serde_json::json;

/// A weather forecast as the online services module describes it, and an awning.
fn weather_home(w: &mut World) {
    let now = [
        "condition",
        "temperature",
        "humidity",
        "wind_speed",
        "wind_direction",
        "pressure",
        "precipitation",
        "cloud_cover",
        "daylight",
    ];
    let hour = [
        "condition",
        "starts",
        "temperature",
        "precipitation",
        "wind_speed",
        "daylight",
    ];
    let day = [
        "condition",
        "starts",
        "temperature_max",
        "temperature_min",
        "precipitation",
        "wind_speed",
    ];
    let part = |id: &str, values: &[&str]| PartInfo {
        id: id.into(),
        kind: None,
        capabilities: vec![cap("weather", values)],
    };
    w.home.devices.insert(
        "d_weather".into(),
        DeviceInfo {
            id: "d_weather".into(),
            name: "Weather".into(),
            kind: "weather".into(),
            place: Some("p_home".into()),
            parts: vec![
                part("now", &now),
                part("hour_1", &hour),
                part("today", &day),
                part("tomorrow", &day),
            ],
            online: true,
            firmware_too_old: false,
        },
    );
    w.home.add(
        "d_terrace_awning",
        "Awning",
        "blind",
        "p_garden",
        vec![cap("window_covering", &["position"])],
    );
    w.home.internet.push("d_weather".into());
}

#[test]
fn rules_that_read_a_weather_service_need_the_internet() {
    let mut w = World::new("2026-11-07T12:00:00Z");
    weather_home(&mut w);
    for name in ["awning-before-rain.rule.json", "hot-tomorrow.rule.json"] {
        let doc = w.put(example(name));
        let st = w.engine.state(doc.kind(), doc.id()).unwrap();
        assert!(st.problems.is_empty(), "{name}: {:#?}", st.problems);
        assert!(st.needs_internet, "{name}");
    }
    // Through a routine: the routine and the rule that runs it.
    w.put(json!({ "format": 1, "type": "routine", "id": "weather_report", "name": "Weather report",
        "steps": [{ "id": "tell", "do": "notify", "to": "everyone", "importance": "low",
            "title": [{ "text": "Weather" }],
            "message": [{ "expr": { "value": { "device": "d_weather", "part": "now", "capability": "weather", "value": "temperature" } } }] }] }));
    w.put(
        json!({ "format": 1, "type": "rule", "id": "morning", "name": "Morning", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "r", "do": "run_routine", "routine": "weather_report" }] }),
    );
    assert!(
        w.engine
            .state(DocKind::Routine, "weather_report")
            .unwrap()
            .needs_internet
    );
    assert!(w.engine.state(DocKind::Rule, "morning").unwrap().needs_internet);
    // A rule of the home's own devices does not.
    let doc = w.put(example("leak-alert.rule.json"));
    assert!(!w.engine.state(doc.kind(), doc.id()).unwrap().needs_internet);
    // When the device no longer needs the internet, a recheck says so.
    w.home.internet.clear();
    w.engine.recheck_all(&w.home, w.now);
    assert!(!w.engine.state(DocKind::Rule, "morning").unwrap().needs_internet);
    assert!(
        !w.engine
            .state(DocKind::Rule, "awning_before_rain")
            .unwrap()
            .needs_internet
    );
}
