//! Broken input never ends the module: what a robot at home and Roborock's
//! cloud send, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use serde_json::{Value as Json, json};

use crate::frame::{self, Message, Reader};
use crate::store::{Robot, Room};
use crate::{model, rpc};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const KEY: &str = "qWKYcdQWrbm9hPqe";

fn message(payload: Option<Vec<u8>>) -> Message {
    Message {
        seq: 1,
        random: 2,
        timestamp: 1_700_000_000,
        protocol: 4,
        payload,
    }
}

#[test]
fn frames_at_home() {
    let answer = br#"{"dps":{"102":"{\"id\":5,\"result\":[\"ok\"]}"},"t":1700000000}"#;
    let whole = message(Some(answer.to_vec()));
    let seeds = [
        frame::encode_local(&whole, KEY),
        frame::encode_local(&message(None), KEY),
        frame::encode(&whole, KEY),
    ];
    broken::bytes("Roborock frame", &seeds, 20_000, |b| {
        let _ = frame::decode(b, KEY);
        let mut r = Reader::default();
        let (first, rest) = b.split_at(b.len() / 2);
        let _ = r.push(first, KEY);
        let _ = r.push(rest, KEY);
        // And with a checksum that is right.
        if b.len() > 4 {
            let mut b = b[..b.len() - 4].to_vec();
            b.extend(homesm_modkit::https::crc32(&b).to_be_bytes());
            let _ = frame::decode(&b, KEY);
        }
    });
}

#[test]
fn what_the_frames_say() {
    let robot = Robot {
        duid: "6HL2zfniaoYYV01CfVuFhL".into(),
        product: "Roborock S7 €".into(),
        rooms: vec![Room {
            segment: 16,
            name: "Kitchen".into(),
        }],
        ..serde_json::from_value(json!({"duid": "x"})).unwrap()
    };
    let mut seeds = broken::samples(include_str!("rpc.rs"), "dps");
    let status = r#"{"dps":{"102":{"id":5,"result":[{"state":8,"battery":100,"fan_power":108,"water_box_mode":202,"mop_mode":300,
        "error_code":0,"clean_time":1200,"clean_area":12500000,"main_brush_work_time":100000,"side_brush_work_time":1,
        "filter_work_time":1,"sensor_dirty_time":1,"in_cleaning":0,"clean_percent":0,"dock_error_status":0}]},"121":8,"122":100}}"#;
    seeds.push(status);
    broken::json("Roborock answer", &seeds, 10_000, |t| {
        let Some(rpc::Inbound::Answer { result: Ok(r), .. }) = rpc::read(t.as_bytes()) else {
            return;
        };
        rpc::is_ok(&r);
        let Some(o) = r.get(0).and_then(Json::as_object) else {
            return;
        };
        let (fan, water, mop) = model::levels(o);
        model::level_code(&fan, "turbo");
        let r = Robot {
            fan,
            water,
            mop,
            ..robot.clone()
        };
        model::values(&r, o, o);
        model::device(&r, homesm_protocol::Availability::Online, None);
        for v in o.values().filter_map(Json::as_i64) {
            let _ = (model::state(v), model::error_text(v));
        }
    });
}
