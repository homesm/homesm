//! Broken input never ends the module: answers and messages of described
//! devices, and descriptions other people wrote, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_base::catalogue::Catalogue;
use serde_json::json;

use crate::convert::{MapEntry, Transform};
use crate::desc::{RegType, WordOrder};
use crate::pattern::Pattern;
use crate::{convert, desc, find, modbus, share, topic, written};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn modbus_answers() {
    let types = [
        RegType::Bool,
        RegType::U16,
        RegType::I16,
        RegType::U32,
        RegType::I32,
        RegType::F32,
        RegType::U64,
        RegType::F64,
    ];
    let seeds: [&[u8]; 3] = [
        &[3, 8, 0x43, 0x66, 0x19, 0x9A, 0, 1, 0xff, 0xff],
        &[1, 2, 0xff, 1],
        &[0x83, 2],
    ];
    broken::bytes("Modbus answer", &seeds, 40_000, |b| {
        let code = b.first().copied().unwrap_or(3);
        for (code, count) in [(3, 4), (1, 9), (code, b.len() as u16)] {
            let Ok(regs) = modbus::read_answer(code, count, b) else {
                continue;
            };
            for ty in types {
                for order in [WordOrder::Big, WordOrder::Little] {
                    if let Some(v) = modbus::decode(&regs, ty, order) {
                        let _ = modbus::encode(&v, ty, order);
                    }
                }
            }
        }
    });
}

/// A device's payload, made into each kind of value the catalogue has.
#[test]
fn payloads() {
    let catalogue = Catalogue::get();
    let defs: Vec<_> = catalogue
        .capabilities
        .iter()
        .flat_map(|c| c.values.iter())
        .collect();
    assert!(defs.len() > 50);
    let transforms = [
        Transform::default(),
        Transform {
            bit: Some(63),
            ..Transform::default()
        },
        Transform {
            scale: Some(0.1),
            offset: Some(-1e300),
            ..Transform::default()
        },
        Transform {
            mireds: true,
            ..Transform::default()
        },
        Transform {
            map: vec![MapEntry {
                device: json!("1"),
                value: json!(true),
            }],
            ..Transform::default()
        },
    ];
    let seeds = [
        r#"{"StatusSNS":{"ENERGY":{"Power":12.5,"on":"1"}},"list":[1,"PT5M","12:30",{"hs":[240,80]}]}"#,
        "ON €",
        "23.5",
    ];
    let mut nth = 0;
    broken::text("payload", &seeds, 15_000, |t| {
        nth += 1;
        let v = convert::parse_payload(t.as_bytes());
        for p in [
            None,
            Some("/StatusSNS/ENERGY/Power"),
            Some("/list/1"),
            Some("/list/3"),
        ] {
            let Some(v) = convert::pointer(&v, p) else {
                continue;
            };
            for k in 0..transforms.len() {
                convert::to_catalogue(v, &transforms[k], defs[(nth + k * 7) % defs.len()]);
            }
            convert::setting_text(v);
            convert::payload_bytes(v);
        }
        let (text, _) = topic::text_of(t.as_bytes());
        topic::number_of(&text);
    });
}

#[test]
fn hosts_topics_and_patterns() {
    let seeds = [
        "plug.local:8080",
        "[fd00::1]:502",
        "home/+/plug-{id}/#",
        "{name}{",
        "_http._tcp",
    ];
    broken::text("host or topic", &seeds, 25_000, |t| {
        if convert::valid_host(t) {
            convert::host_port(t, 80);
        }
        let _ = convert::fill(t, |n| Some(n.to_owned()));
        convert::placeholders(t);
        convert::url_encode(t);
        convert::base64(t.as_bytes());
        topic::matches("home/+/plug/#", t);
        topic::matches(t, "home/a/plug/b");
        topic::listen_problem(t);
        topic::publish_problem(t);
        find::valid_service(t);
        find::clean_name(t);
    });
    let seeds = [
        r"^plug-[0-9a-f]{2,6}$|^ep1$",
        r"^(?:a|b(c|d)*?)+[^\]\d-x]{3}.$",
        r"((((a*)*)*)*)*$",
    ];
    broken::text("pattern", &seeds, 10_000, |t| {
        let _ = crate::pattern::anchored(t);
        let _ = crate::pattern::fixed_starts(t);
        if let Ok(p) = Pattern::within(t, 200) {
            let mut budget = 5_000;
            for text in ["plug-0a1b", "aaaaaaaaaaaaaaaaaaaaaaaa", "€", ""] {
                p.is_match_within(text, &mut budget);
            }
        }
    });
}

/// Descriptions come from the marketplace and from other people.
#[test]
fn descriptions() {
    let seeds = [
        include_str!("../../../contracts/examples/device-descriptions/eastron-sdm120.device.yaml"),
        include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml"),
        include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml"),
        include_str!("../../../contracts/examples/device-descriptions/tasmota-sensor-mqtt.device.yaml"),
    ];
    for s in seeds {
        assert!(desc::parse(s, "x").is_ok());
    }
    broken::text("description", &seeds, 1_500, |t| {
        if let Ok(Some(m)) = desc::parse(t, "x.device.yaml") {
            m.label();
        }
        share::check(t);
        share::item_name(t);
        written::refused(t);
    });
}
