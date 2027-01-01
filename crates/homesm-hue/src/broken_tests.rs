//! Broken input never ends the module: what a Hue bridge answers and
//! pushes, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use homesm_protocol::CommandParams;
use serde_json::{Value, json};

use crate::model::{Model, Res};
use crate::{http, sse, tls};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const HOME: &str = include_str!("../tests/fixtures/bridge.json");

fn commands(device: &str) -> Vec<CommandParams> {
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
            "op": "op_1", "device": device, "part": "main", "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    })
    .collect()
}

#[test]
fn a_bridges_home() {
    let home: BTreeMap<String, Vec<Res>> = serde_json::from_str(HOME).unwrap();
    let all: Vec<Res> = home.into_values().flatten().collect();
    broken::json("Hue home", &[HOME], 1_200, |t| {
        let Ok(v) = serde_json::from_str::<BTreeMap<String, Vec<Res>>>(t) else {
            return;
        };
        let list: Vec<Res> = v.into_values().flatten().collect();
        let mut m = Model::default();
        m.load(list.clone());
        for id in m.devices.keys() {
            for c in commands(id) {
                let _ = m.plan(&c);
            }
        }
        for r in &list {
            m.availability(&r.id);
            m.readings(&r.id, None);
            m.presses(r);
        }
        // The same as a push, onto the home as it was.
        let mut m = Model::default();
        m.load(all.clone());
        for r in list {
            let id = r.id.clone();
            m.insert(r);
            m.readings(&id, None);
        }
    });
}

#[test]
fn the_stream_and_answers() {
    let seeds = [
        ": hi\n\nid: 1:0\ndata: [{\"type\":\"update\",\"data\":[{\"id\":\"a\",\"on\":{\"on\":true}}]}]\n\n",
        "data: a\r\ndata: b\r\n\r\nretry: 5\n",
    ];
    broken::bytes("event stream", &seeds, 40_000, |b| {
        let (mut r, mut out) = (sse::Reader::default(), Vec::new());
        let (first, rest) = b.split_at(b.len() / 3);
        let _ = r.push(first, &mut out);
        let _ = r.push(rest, &mut out);
    });
    let error = r#"{"errors":[{"description":"device (light) has communication issues"}],"data":[]}"#;
    broken::json(
        "Hue answer",
        &[
            error,
            r#"[{"error":{"type":101,"description":"link button not pressed"}}]"#,
        ],
        10_000,
        |t| {
            http::first_error(&serde_json::from_str::<Value>(t).unwrap());
        },
    );
}

/// A certificate is read before anything about it is known.
#[test]
fn certificates() {
    let seeds: [&[u8]; 2] = [
        include_bytes!("../tests/certs/bridge-a.der"),
        include_bytes!("../tests/certs/bridge-b.der"),
    ];
    broken::bytes("certificate", &seeds, 20_000, |b| {
        tls::common_name(b);
    });
}
