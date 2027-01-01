//! Broken input never ends the module: what Kasa and Tapo devices answer,
//! damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;

use homesm_protocol::{Availability, CommandParams};
use serde_json::{Value, json};

use crate::api::{self, Profile, Snapshot};
use crate::{crypto, discovery, http, kasa, tapo};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const KASA: [&str; 4] = [
    include_str!("../tests/fixtures/hs110.json"),
    include_str!("../tests/fixtures/hs220.json"),
    include_str!("../tests/fixtures/hs300.json"),
    include_str!("../tests/fixtures/kl130.json"),
];

const TAPO: [&str; 2] = [
    r#"{"device_id":"802D1A","fw_ver":"1.1.0 Build 230823 Rel.183140","hw_ver":"3.0","type":"SMART.TAPOBULB","model":"L530",
        "mac":"AA-BB-CC-00-00-30","nickname":"RGVzayBsYW1w","device_on":true,"brightness":40,"hue":0,"saturation":100,
        "color_temp":2700,"color_temp_range":[2500,6500],"rssi":-51,"signal_level":3}"#,
    r#"{"device_id":"802D1B","fw_ver":"1.0","hw_ver":"1.0","type":"SMART.KASASWITCH","model":"P110","mac":"AABBCC000031",
        "nickname":"w6k=","device_on":false,"brightness":1,"rssi":-60}"#,
];

fn commands(part: &str) -> Vec<CommandParams> {
    [
        ("onoff", "toggle", json!({})),
        ("level", "set_level", json!({"level": 42, "transition": "PT2S"})),
        ("color", "set_color", json!({"color": {"hs": [240, 80]}})),
        (
            "color_temperature",
            "set_color_temperature",
            json!({"kelvin": 3000}),
        ),
    ]
    .into_iter()
    .map(|(cap, command, args)| {
        serde_json::from_value(json!({
            "op": "op_1", "device": "tplink_x", "part": part, "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    })
    .collect()
}

/// What the module does with a profile and what the device shows.
fn drive(p: &Profile, s: &Snapshot) {
    let d = api::describe("tplink_x", "aabbcc000030", p, Availability::Online);
    api::readings(p, s);
    for part in &d.parts {
        for c in commands(&part.part) {
            let _ = kasa::plan(p, s, &c);
            let _ = tapo::plan(p, s, &c);
        }
    }
}

#[test]
fn the_answers_to_the_search() {
    let from: SocketAddr = "192.168.1.30:20002".parse().unwrap();
    let tdp = [
        r#"{"error_code":0,"result":{"device_id":"x","device_type":"SMART.TAPOBULB","device_model":"L530E(EU)","ip":"192.168.1.30","mac":"AA-BB-CC-00-00-30","factory_default":false,"mgt_encrypt_schm":{"is_support_https":false,"encrypt_type":"KLAP","http_port":80,"lv":2}}}"#,
        r#"{"error_code":0,"result":{"device_type":"IOT.SMARTPLUGSWITCH","device_model":"HS300(US)","mac":"B0-A7-B9-00-00-01","mgt_encrypt_schm":{"encrypt_type":"AES","http_port":80}}}"#,
    ];
    let mut head = vec![2, 0, 0, 1, 0, 0, 17, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    broken::json("TP-Link search answer", &tdp, 10_000, |t| {
        head.truncate(16);
        head.extend(t.as_bytes());
        discovery::parse_tdp(&head, from.ip());
    });
    broken::bytes("TP-Link search answer", &tdp, 10_000, |b| {
        discovery::parse_tdp(b, from.ip());
        discovery::parse_legacy(b, from);
    });
    // The older devices' answer, damaged behind its scrambling.
    broken::json("Kasa search answer", &KASA, 4_000, |t| {
        discovery::parse_legacy(&crypto::xor_encrypt(t.as_bytes()), from);
    });
}

#[test]
fn a_kasa_devices_answers() {
    broken::json("Kasa", &KASA, 4_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        kasa::error(&v);
        let si = &v["system"]["get_sysinfo"];
        if let Ok(p) = kasa::profile(si) {
            drive(&p, &kasa::snapshot(&p, si));
        }
    });
}

#[test]
fn a_tapo_devices_answers() {
    broken::json("Tapo", &TAPO, 10_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        tapo::error(&v);
        tapo::from_child(&v);
        if let Ok(p) = tapo::profile(&v) {
            drive(&p, &tapo::snapshot(&p, &v));
        }
    });
}

#[test]
fn cookies_and_encrypted_answers() {
    broken::text(
        "session cookie",
        &["TP_SESSIONID=8216C5F1A1B7;TIMEOUT=86400;", "TIMEOUT=1"],
        20_000,
        |t| {
            http::session_cookie([t].into_iter());
        },
    );
    let (key, iv) = ([7u8; 16], [9u8; 16]);
    let sealed = crypto::cbc_encrypt(&key, &iv, br#"{"error_code":0}"#);
    broken::bytes("AES", &[sealed], 4_000, |b| {
        let _ = crypto::cbc_decrypt(&key, &iv, b);
        // Whole blocks, so that the padding is looked at.
        let _ = crypto::cbc_decrypt(&key, &iv, &b[..b.len() / 16 * 16]);
        crypto::xor_decrypt(b);
    });
}
