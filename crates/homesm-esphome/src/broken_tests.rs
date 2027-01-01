//! Broken input never ends the module: what ESPHome's devices send,
//! damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_protocol::{Availability, CommandParams};
use serde_json::json;

use crate::proto::{self, DeviceInfo, Entity, State, StateValue, Writer, id};
use crate::{bluetooth, fake, map};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const STATES: [u32; 14] = [
    id::BINARY_SENSOR_STATE,
    id::SENSOR_STATE,
    id::SWITCH_STATE,
    id::SIREN_STATE,
    id::LOCK_STATE,
    id::ALARM_PANEL_STATE,
    id::EVENT,
    id::LIGHT_STATE,
    id::COVER_STATE,
    id::VALVE_STATE,
    id::FAN_STATE,
    id::CLIMATE_STATE,
    id::MEDIA_PLAYER_STATE,
    0,
];

/// States with a value in every field, of every wire type.
fn states() -> Vec<Vec<u8>> {
    let (mut floats, mut numbers, mut texts) = (Writer::new(), Writer::new(), Writer::new());
    for f in 1..=17 {
        floats = floats.float(f, 0.4 * f as f32);
        numbers = numbers.uint(f, u64::from(f));
        texts = texts.string(f, "None €");
    }
    vec![floats.finish(), numbers.finish(), texts.finish()]
}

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
        ("thermostat", "set_setpoint", json!({"setpoint": 21.5})),
        ("fan", "set_speed", json!({"speed": 70})),
    ]
    .into_iter()
    .map(|(cap, command, args)| {
        serde_json::from_value(json!({
            "op": "op_1", "device": "esphome_x", "part": "x", "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    })
    .collect()
}

/// A device with these entities: laid out, described, and every entity
/// given each of these states.
fn drive(entities: Vec<Entity>, states: &[StateValue], commands: &[CommandParams]) {
    let info = DeviceInfo {
        name: "test-node".into(),
        friendly_name: "Test node €".into(),
        ..DeviceInfo::default()
    };
    let p = map::Profile::from_session(&info, entities);
    let l = map::layout(&p);
    map::describe(
        "esphome_aabbcc000001",
        "aabbcc000001",
        &p,
        &l,
        Availability::Online,
    );
    for m in &l.mapped {
        for v in states {
            let r = map::readings_with(m, v, &|_, _| Some(f32::MAX));
            map::words(&r);
            map::all_shown(&r, &r);
            for c in commands {
                let _ = map::plan(
                    m,
                    c,
                    &map::Context {
                        on: None,
                        state: Some(v),
                        code: None,
                    },
                );
            }
        }
    }
    map::relayout(p, &l);
}

#[test]
fn entities_and_what_is_made_of_them() {
    let (plain, radar) = (fake::Setup::plain().entities, fake::Setup::ld2450().entities);
    let all: Vec<fake::Msg> = plain.iter().chain(&radar).cloned().collect();
    // One entity damaged among the others.
    let good: Vec<Entity> = all
        .iter()
        .filter_map(|(t, b)| Entity::decode(*t, b).unwrap())
        .collect();
    let mut some: Vec<StateValue> = Vec::new();
    for t in STATES {
        some.extend(
            states()
                .iter()
                .filter_map(|b| State::decode(t, b).ok()?.map(|s| s.value)),
        );
    }
    let commands = commands();
    let mut nth = 0;
    let seeds: Vec<&Vec<u8>> = all.iter().map(|(_, b)| b).collect();
    broken::bytes("ESPHome entity", &seeds, 20_000, |b| {
        nth += 1;
        let (t, _) = all[nth % all.len()];
        proto::Service::decode(b).ok();
        let Ok(Some(e)) = Entity::decode(t, b) else { return };
        // The whole layout for some of them: it is dear.
        if nth % 40 == 0 {
            let mut list = good.clone();
            let at = nth % list.len();
            list[at] = e;
            drive(list, &some[nth % some.len()..][..1], &commands);
        } else {
            drive(vec![e], &some[nth % some.len()..][..1], &commands[..1]);
        }
    });
}

#[test]
fn the_states_of_every_entity() {
    let entities: Vec<Entity> = fake::Setup::plain()
        .entities
        .iter()
        .filter_map(|(t, b)| Entity::decode(*t, b).unwrap())
        .collect();
    let p = map::Profile::from_session(&DeviceInfo::default(), entities);
    let l = map::layout(&p);
    let commands = commands();
    let mut nth = 0;
    broken::bytes("ESPHome state", &states(), 10_000, |b| {
        nth += 1;
        let Ok(Some(s)) = State::decode(STATES[nth % STATES.len()], b) else {
            return;
        };
        // As the module takes it, whatever the entity is.
        for m in &l.mapped {
            map::readings_with(m, &s.value, &|_, _| None);
            let state = Some(&s.value);
            for c in &commands[nth % commands.len()..][..1] {
                let _ = map::plan(
                    m,
                    c,
                    &map::Context {
                        on: Some(true),
                        state,
                        code: Some("1234"),
                    },
                );
            }
        }
    });
}

#[test]
fn other_messages() {
    let info = Writer::new()
        .string(2, "node")
        .string(3, "A8:42:E3:C3:A1:B2")
        .string(4, "2025.10.3")
        .uint(15, 3)
        .finish();
    let hello = Writer::new()
        .uint(1, 1)
        .uint(2, 12)
        .string(3, "x €")
        .string(4, "node")
        .finish();
    let adverts =
        bluetooth::raw_advertisements_message(&[(0x5448_E68F_80A5, -61, &[2, 1, 6]), (1, -100, &[])]);
    let decoded = Writer::new()
        .uint(1, 0xA4C1_3812_3456)
        .bytes(2, b"ATC_123456")
        .uint(3, 121)
        .bytes(
            5,
            &Writer::new().string(1, "0xFCD2").bytes(3, &[0x40, 1]).finish(),
        )
        .bytes(
            6,
            &Writer::new().string(1, "0x004C").bytes(3, &[2, 0x15]).finish(),
        )
        .finish();
    let service = Writer::new()
        .string(1, "say")
        .fixed32(2, 7)
        .bytes(3, &Writer::new().string(1, "text").uint(2, 3).finish())
        .finish();
    let seeds = [info, hello, adverts, decoded, service, vec![8, 1]];
    broken::bytes("ESPHome message", &seeds, 40_000, |b| {
        if let Ok(i) = DeviceInfo::decode(b) {
            i.bluetooth_proxy();
            map::normalize_mac(&i.mac_address);
            map::Profile::from_session(&i, Vec::new()).display_name();
        }
        proto::HelloResponse::decode(b).ok();
        proto::connect_response_invalid(b).ok();
        proto::Service::decode(b).ok();
        bluetooth::Scanner::decode(b).ok();
        bluetooth::raw_advertisements(b).ok();
        bluetooth::Decoded::decode(b).ok();
        bluetooth::short_id(b);
    });
}

/// What a device sends before and instead of messages.
#[tokio::test]
async fn frames() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = l.local_addr().unwrap();
    let (s, _) = tokio::join!(tokio::net::TcpStream::connect(to), l.accept());
    let mut c = crate::conn::Conn::accepted(s.unwrap());
    let plain = [&[0, 4, 2, 8, 1, 16, 12, 0, 200, 1, 172, 2][..], &[7; 200]].concat();
    let noise = b"\x01\0\x06\x01node\0\x01\0\x02\x01x".to_vec();
    broken::bytes("ESPHome frame", &[plain, noise], 40_000, |b| c.read_from(b));
}
