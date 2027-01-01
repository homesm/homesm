//! Broken input never ends the module: what Tuya's devices send at home and
//! what its cloud answers, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::net::IpAddr;

use homesm_base::Data;
use serde_json::{Value, json};

use crate::frame::{self, Codec, Version, cmd};
use crate::{cloud, crypto, local, model};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const KEY: &crypto::Key = b"0123456789abcdef";
const VALUES: &[u8] = br#"{"devId":"x","dps":{"1":true,"20":5,"24":"000003e803e8"},"t":1}"#;

/// The well-known key of the broadcasts.
fn open_key() -> crypto::Key {
    crypto::md5(b"yGAdlopoPVldABfn")
}

const HELLO: &str = r#"{"ip":"192.168.1.40","gwId":"bf0123456789abcdefgh","active":2,"encrypt":true,"productKey":"k","version":"3.4"}"#;

#[test]
fn broadcasts() {
    let key = open_key();
    let from: IpAddr = "10.0.0.9".parse().unwrap();
    let sealed = crypto::ecb_encrypt(&key, HELLO.as_bytes());
    let seeds = [
        frame::frame_55aa(0, cmd::UDP_NEW, Some(0), &sealed, None),
        frame::frame_55aa(0, cmd::UDP_NEW, Some(0), HELLO.as_bytes(), None),
        frame::frame_6699(0, cmd::UDP_NEW, Some(0), HELLO.as_bytes(), &key, &[7; 12]),
        frame::devinfo_request("192.168.1.2"),
    ];
    broken::bytes("Tuya broadcast", &seeds, 20_000, |b| {
        local::heard(b, from);
    });
    // Behind the encryption: what a sender who knows the key may write.
    broken::bytes("Tuya broadcast's text", &[HELLO, ""], 10_000, |b| {
        local::heard(&frame::frame_6699(0, cmd::UDP_NEW, None, b, &key, &[7; 12]), from);
        local::heard(
            &frame::frame_55aa(0, cmd::UDP_NEW, Some(0), &crypto::ecb_encrypt(&key, b), None),
            from,
        );
    });
}

#[test]
fn frames_of_every_version() {
    for version in [Version::V33, Version::V34, Version::V35] {
        let sealed = crypto::ecb_encrypt(KEY, VALUES);
        let hmac = (version == Version::V34).then_some(KEY);
        // The codec's own frames, and a device's with its return code.
        let mut codec = Codec::new(version, *KEY);
        let whole = match version {
            Version::V35 => frame::frame_6699(1, cmd::STATUS, Some(0), VALUES, KEY, &[7; 12]),
            _ => frame::frame_55aa(1, cmd::STATUS, Some(0), &sealed, hmac),
        };
        assert!(frame::decode_with(version, KEY, &whole).is_ok());
        let seeds = [
            whole,
            codec.encode(cmd::CONTROL, VALUES),
            codec.encode(cmd::HEART_BEAT, b""),
        ];
        broken::bytes("Tuya frame", &seeds, 6_000, |b| {
            let _ = Codec::frame_len(b);
            let _ = frame::decode_with(version, KEY, b);
        });
        // Behind the checksum, the HMAC and the encryption.
        let mut inner = vec![sealed, b"3.3\0\0\0\0\0\0\0\0\0\0\0\0{}".to_vec(), VALUES.to_vec()];
        inner.push([version.as_str().as_bytes(), &[0; 12], VALUES].concat());
        broken::bytes("Tuya payload", &inner, 6_000, |b| {
            for retcode in [None, Some(0)] {
                let f = match version {
                    Version::V35 => frame::frame_6699(1, cmd::STATUS, retcode, b, KEY, &[7; 12]),
                    _ => frame::frame_55aa(1, cmd::STATUS, retcode, b, hmac),
                };
                if let Ok(f) = frame::decode_with(version, KEY, &f) {
                    local::values(&f.payload);
                    let _ = Codec::new(version, *KEY).finish(&[1; 16], &f);
                }
            }
        });
    }
}

const SPEC: &str = r#"{"category":"CATEGORY","status":[
    {"code":"switch_led","type":"Boolean","values":"{}"},
    {"code":"work_mode","type":"Enum","values":{"range":["white","colour","scene","music"]}},
    {"code":"bright_value_v2","type":"Integer","values":{"min":10,"max":1000,"scale":0,"step":1}},
    {"code":"temp_value_v2","type":"Integer","values":{"min":0,"max":1000,"scale":0,"step":1}},
    {"code":"colour_data_v2","type":"Json","values":{"h":{"min":0,"max":360},"s":{"min":0,"max":1000},"v":{"min":0,"max":1000}}},
    {"code":"cur_power","type":"Integer","values":{"unit":"W","min":0,"max":80000,"scale":1,"step":1}},
    {"code":"add_ele","type":"Integer","values":{"unit":"kW·h","min":0,"max":50000,"scale":3,"step":100}},
    {"code":"temp_set","type":"Integer","values":{"unit":"℃","min":160,"max":310,"scale":1,"step":5}},
    {"code":"temp_current","type":"Integer","values":{"unit":"℉","min":-200,"max":600,"scale":1,"step":5}},
    {"code":"mode","type":"Enum","values":{"range":["auto","cold","hot","wet","wind"]}},
    {"code":"fan_speed_enum","type":"Enum","values":{"range":["low","middle","high","auto"]}},
    {"code":"fan_speed_percent","type":"Integer","values":{"min":1,"max":100,"scale":0,"step":1}},
    {"code":"control","type":"Enum","values":{"range":["open","stop","close"]}},
    {"code":"percent_control","type":"Integer","values":{"unit":"%","min":0,"max":100,"scale":0,"step":1}},
    {"code":"percent_state","type":"Integer","values":{"unit":"%","min":0,"max":100,"scale":0,"step":1}},
    {"code":"va_temperature","type":"Integer","values":{"unit":"℃","min":-200,"max":600,"scale":1,"step":1}},
    {"code":"va_humidity","type":"Integer","values":{"unit":"%","min":0,"max":1000,"scale":1,"step":1}},
    {"code":"battery_percentage","type":"Integer","values":{"unit":"%","min":0,"max":100,"scale":0,"step":1}}],
  "values":{"switch_led":true,"work_mode":"colour","bright_value_v2":500,"temp_value_v2":10,
    "colour_data_v2":"{\"h\":120,\"s\":1000,\"v\":1000}","colour_data":"ff00000000ffff","cur_power":1234,"add_ele":5,
    "temp_set":215,"temp_current":700,"mode":"cold","fan_speed_enum":"low","fan_speed_percent":30,"control":"stop",
    "percent_control":40,"percent_state":40,"va_temperature":-15,"va_humidity":455,"battery_percentage":80}}"#;

fn commands() -> Vec<(&'static str, &'static str, BTreeMap<String, Data>)> {
    let args = |v: Value| serde_json::from_value(v).unwrap();
    vec![
        ("onoff", "toggle", args(json!({}))),
        ("level", "set_level", args(json!({"level": 42}))),
        ("color", "set_color", args(json!({"color": {"hs": [240, 80]}}))),
        (
            "color_temperature",
            "set_color_temperature",
            args(json!({"kelvin": 3000})),
        ),
        ("thermostat", "set_setpoint", args(json!({"setpoint": 21.5}))),
        ("thermostat", "set_mode", args(json!({"mode": "cool"}))),
        ("fan", "set_speed", args(json!({"speed": 70}))),
        ("window_covering", "set_position", args(json!({"position": 30}))),
        ("window_covering", "open", args(json!({}))),
    ]
}

#[test]
fn the_clouds_devices_and_their_values() {
    let categories = ["dj", "cz", "kt", "wk", "cl", "fs", "wsdcg"];
    let seeds = categories.map(|c| SPEC.replace("CATEGORY", c));
    let commands = commands();
    broken::json("Tuya device", &seeds, 10_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        let spec = json!({"status": v["status"], "functions": v["status"]});
        let relation = json!({"dpStatusRelationDTOS": v["status"].as_array().map(|a| a.iter().enumerate()
            .map(|(i, f)| json!({"dpId": i, "statusCode": f["code"], "valueConvert": "default", "supportLocal": true}))
            .collect::<Vec<_>>())});
        let d = cloud::Details::parse(
            &spec,
            &relation,
            &json!(false),
            &json!([{"dp_code": "add_ele", "report_type": "sum"}]),
        );
        let plan = model::Plan::new(v["category"].as_str().unwrap_or("dj"), &d.specs, &d.sum);
        let status: BTreeMap<String, Value> = v["values"]
            .as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        plan.readings(&status, &d.specs, None);
        let dev = model::device("tuya_x", "dj", "Lamp €", &plan, true, Some("Lamp €"));
        for part in &dev.parts {
            for (cap, command, args) in &commands {
                if let Ok(list) = plan.command(&part.part, cap, command, args, &status, &d.specs) {
                    cloud::codes_to_dps(&d.dps, &list);
                }
            }
        }
    });
}

#[test]
fn colours_and_the_clouds_messages() {
    broken::text(
        "Tuya colour",
        &["ff00000000ffff", r#"{"h":120,"s":1000,"v":1000}"#, "00e303e803e8"],
        20_000,
        |t| {
            model::parse_hsv(&json!(t));
        },
    );
    let push = [
        r#"{"protocol":4,"pv":"2.0","t":1700000000,"data":{"devId":"bf01","status":[{"code":"switch_1","value":true,"t":1700000000}]}}"#,
        r#"{"protocol":4,"data":{"devId":"bf01","status":[{"dpId":1,"value":false,"t":1}]}}"#,
        r#"{"protocol":20,"data":{"bizCode":"offline","bizData":{"devId":"bf01"}}}"#,
        r#"{"url":"ssl://m1.tuya.com:8883","clientId":"c","username":"u","password":"p","expireTime":7200,"topic":{"ownerId":{"sub":"a/{ownerId}"},"devId":{"sub":"b/{devId}"}}}"#,
        r#"{"id":"bf01","name":"Lamp","local_key":"0123456789abcdef","category":"dj","product_id":"p","online":true,"status":[{"code":"switch_1","value":true}]}"#,
    ];
    broken::json("Tuya push", &push, 20_000, |t| {
        cloud::Push::parse(t.as_bytes());
        let v: Value = serde_json::from_str(t).unwrap();
        cloud::PushConfig::parse(&v);
        cloud::Listed::parse(&v, "home");
    });
    let sealed = cloud::seal("f6bb2f698d15dcd1", b"ABCDEFGHJKMN", b"{}");
    broken::text("Tuya sealed answer", &[sealed], 10_000, |t| {
        let _ = cloud::open("f6bb2f698d15dcd1", t);
    });
}
