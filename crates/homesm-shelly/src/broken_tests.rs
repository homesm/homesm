//! Broken input never ends the module: what Shelly devices of every
//! generation send, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::{Availability, CommandParams};
use serde_json::{Value, json};

use crate::api::{self, Held, Info, Profile};
use crate::{coiot, gen1, rpc};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const GEN1: [&str; 9] = [
    include_str!("../tests/fixtures/gen1_1pm.json"),
    include_str!("../tests/fixtures/gen1_25_roller.json"),
    include_str!("../tests/fixtures/gen1_3em.json"),
    include_str!("../tests/fixtures/gen1_duo.json"),
    include_str!("../tests/fixtures/gen1_dw2.json"),
    include_str!("../tests/fixtures/gen1_flood.json"),
    include_str!("../tests/fixtures/gen1_ht.json"),
    include_str!("../tests/fixtures/gen1_i3.json"),
    include_str!("../tests/fixtures/gen1_rgbw2.json"),
];

const GEN2: [&str; 14] = [
    include_str!("../tests/fixtures/cct.json"),
    include_str!("../tests/fixtures/dimmerg3.json"),
    include_str!("../tests/fixtures/floodg4.json"),
    include_str!("../tests/fixtures/plus1pm.json"),
    include_str!("../tests/fixtures/plus2pm_cover.json"),
    include_str!("../tests/fixtures/plusht.json"),
    include_str!("../tests/fixtures/plusi4.json"),
    include_str!("../tests/fixtures/plusplugs.json"),
    include_str!("../tests/fixtures/plusrgbwpm.json"),
    include_str!("../tests/fixtures/plussmoke.json"),
    include_str!("../tests/fixtures/pmminig3.json"),
    include_str!("../tests/fixtures/pro3em_monophase.json"),
    include_str!("../tests/fixtures/pro3em_triphase.json"),
    include_str!("../tests/fixtures/proem.json"),
];

fn commands() -> Vec<CommandParams> {
    [
        ("onoff", "toggle", json!({})),
        ("level", "set_level", json!({"level": 42, "transition": "PT2S"})),
        ("color", "set_color", json!({"color": {"hs": [240, 80]}})),
        (
            "color_temperature",
            "set_color_temperature",
            json!({"kelvin": 3000}),
        ),
        ("window_covering", "set_position", json!({"position": 30})),
        ("window_covering", "open", json!({})),
    ]
    .into_iter()
    .map(|(cap, command, args)| {
        serde_json::from_value(json!({
            "op": "op_1", "device": "shelly_x", "part": "x", "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    })
    .collect()
}

/// A device's status, component by component, as the module takes it.
fn drive<'a>(p: &Profile, deltas: impl Iterator<Item = (&'a String, Value)>) {
    api::describe("shelly_x", "a4cf12f45678", p, Availability::Online);
    let (mut held, mut out) = (Held::default(), api::OutState::default());
    for (key, delta) in deltas {
        let Some(c) = p.comp(key) else { continue };
        // Twice: what a report before left behind is used too.
        api::readings_held(c, &delta, &mut held);
        api::readings_held(c, &delta, &mut held);
        api::signal(&delta);
        out.apply(&delta);
        p.data_of(c);
    }
}

/// A CoIoT status with these options and this payload.
fn status(options: &[(u32, &[u8])], payload: &str) -> Vec<u8> {
    let mut p = vec![0x50, 30, 0x12, 0x34];
    let mut last = 0;
    for (n, v) in options {
        let delta = n - last;
        last = *n;
        let (dn, dx) = if delta >= 269 {
            (14, ((delta - 269) as u16).to_be_bytes().to_vec())
        } else {
            (delta as u8, Vec::new())
        };
        let (ln, lx) = if v.len() >= 13 {
            (13, vec![(v.len() - 13) as u8])
        } else {
            (v.len() as u8, Vec::new())
        };
        p.push((dn << 4) | ln);
        p.extend(dx);
        p.extend(lx);
        p.extend(*v);
    }
    p.push(0xff);
    p.extend(payload.as_bytes());
    p
}

#[test]
fn coiot_messages() {
    let device: &[u8] = b"SHSW-PM#A4CF12F45678#2";
    let seeds = [
        status(
            &[
                (11, b"cit"),
                (11, b"s"),
                (3332, device),
                (3412, &[0, 77]),
                (3420, &[0, 9]),
            ],
            r#"{"G":[[0,1101,1]]}"#,
        ),
        status(&[(3332, b"SHHT-1#5E3F60#2")], "{}"),
    ];
    broken::bytes("CoIoT", &seeds, 40_000, |b| {
        if let Some(m) = coiot::parse(b) {
            m.is_from("a4cf12f45678");
            m.device_hex();
        }
    });
}

#[test]
fn first_generation_devices() {
    broken::json("Shelly of the first generation", &GEN1, 3_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let Some(info) = gen1::Info1::parse(&v["shelly"]) else {
            return;
        };
        let _ = (info.version(), info.model_name());
        let _ = gen1::check_coiot("x", &v["settings"], Some("192.168.1.2"));
        let (p, g) = gen1::build(&info, &v["settings"], &v["status"], &v["cit_d"]);
        for r in [
            gen1::coiot_report(&g, &v["cit_s"]),
            gen1::status_report(&p, &v["status"]),
        ] {
            drive(&p, r.deltas.iter().map(|(k, d)| (k, Value::Object(d.clone()))));
            for press in &r.presses {
                gen1::press_event(&press.event);
            }
        }
        for c in &p.components {
            gen1::answer_delta(c, &v["status"]);
            for cmd in commands() {
                if let Ok(plan) = api::plan(c, &cmd) {
                    gen1::request(&g, c, &plan);
                }
            }
        }
    });
}

#[test]
fn later_generations() {
    broken::json("Shelly", &GEN2, 6_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let Some(info) = Info::parse(&v["info"]) else {
            return;
        };
        let _ = (info.realm(), info.title());
        let p = Profile::build(&info, &v["config"], &v["status"]);
        if let Some(o) = v["status"].as_object() {
            drive(&p, o.iter().map(|(k, d)| (k, d.clone())));
        }
        for c in &p.components {
            for cmd in commands() {
                let _ = api::plan(c, &cmd);
            }
        }
    });
}

#[test]
fn frames_and_challenges() {
    let secret = rpc::Secret::new("shellyplus1pm-441793d69718", "secret");
    let seeds = [
        r#"{"id":3,"src":"shellyplus1-a8032ab636ec","dst":"homesm","result":{"was_on":false}}"#,
        r#"{"id":4,"src":"x","error":{"code":401,"message":"{\"auth_type\":\"digest\"}"}}"#,
        r#"{"src":"x","method":"NotifyStatus","params":{"ts":1.5,"switch:0":{"id":0,"output":true}}}"#,
        r#"{"auth_type":"digest","nonce":1625038762,"nc":1,"realm":"shellyplus1pm-441793d69718","algorithm":"SHA-256"}"#,
        r#"{"auth_type":"digest","nonce":"60dc2ad3","realm":"shellyplus1pm-441793d69718"}"#,
    ];
    let mut each = |t: &str| {
        rpc::parse(t);
        if let Ok(mut a) = rpc::Auth::from_challenge(t, &secret) {
            a.next(7);
            a.next(8);
        }
        api::split_key(t);
    };
    broken::json("Shelly frame", &seeds, 10_000, &mut each);
    broken::text("Shelly frame", &seeds, 10_000, &mut each);
}
