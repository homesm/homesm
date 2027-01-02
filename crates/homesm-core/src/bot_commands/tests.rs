//! Commands of one's own in a chat: given to a routine on the person's
//! own channel, checked, and run as the person when the chat sends it;
//! another person's word in the same chat stays theirs.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_protocol as proto;
use serde_json::json;

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Rights};

fn add_chat(c: &Arc<Core>) -> String {
    lock(&c.adding).hint("messages", "telegram_abc123", FIRST_HOME);
    c.module_devices(
        "messages",
        vec![
            proto::Device::new(
                "telegram_abc123".to_owned(),
                vec![proto::Identifier::new("vendor", "messages:telegram_abc123")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![
                        proto::PartCapability::new("messaging")
                            .with_features(&["buttons", "replies", "commands"]),
                    ],
                )],
            )
            .kind("message_channel"),
        ],
        false,
    );
    lock(&c.model)
        .device_id_for("messages", "telegram_abc123")
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn a_word_in_a_chat_runs_a_routine_as_its_person() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let chat = add_chat(c);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "type": "toggle", "name": "Lamp" })),
        &[],
    )
    .await;
    let lamp = r.json["id"].as_str().unwrap().to_owned();
    let routine = json!({ "format": 1, "type": "routine", "id": "lights_out", "name": "Lights out",
        "steps": [{ "id": "on", "do": "command", "target": { "device": lamp, "part": "main" }, "capability": "onoff", "command": "turn_on" }] });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/routines",
        Some(routine),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    // Not yet one of Amy's channels: refused.
    let cmds = json!({ "commands": [{ "device": chat, "command": "/Lights_Off", "routine": "lights_out" }] });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{amy}/commands"),
        Some(cmds.clone()),
        &[],
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/commands/0/device", "{}", r.json);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{amy}/channels"),
        Some(json!({ "channels": [{ "device": chat, "part": "main" }] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{amy}/commands"),
        Some(cmds),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["commands"][0]["command"], "lights_off");
    for (bad, field) in [
        (
            json!({ "device": chat, "command": "start", "routine": "lights_out" }),
            "/commands/0/command",
        ),
        (
            json!({ "device": chat, "command": "x", "routine": "nothing" }),
            "/commands/0/routine",
        ),
    ] {
        let r = call(
            c,
            As::Cookie(&s),
            None,
            "PUT",
            &format!("/people/{amy}/commands"),
            Some(json!({ "commands": [bad] })),
            &[],
        )
        .await;
        assert_eq!(r.json["error"]["field"], field, "{}", r.json);
    }
    // The chat says /lights_off: the routine runs, as Amy.
    let mut data = BTreeMap::new();
    data.insert("text".to_owned(), Data::Text("lights_off".into()));
    data.insert("by".to_owned(), Data::Text("Amy Brown (@amy_n)".into()));
    c.module_events(
        "messages",
        vec![proto::Event::new("telegram_abc123", "main", "messaging", "command").data(data)],
    );
    let mut on = false;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        on = lock(&c.model)
            .values
            .get(&(lamp.clone(), "main".into(), "onoff".into(), "on".into()))
            .is_some_and(|v| v.data == Data::Bool(true));
        if on {
            break;
        }
    }
    assert!(on, "the routine ran");
    // Bo's same word in the same chat would be Amy's: refused.
    let bo = person(c, "bo", Rights::administrator()).await;
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{bo}/channels"),
        Some(json!({ "channels": [{ "device": chat, "part": "main" }] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{bo}/commands"),
        Some(json!({ "commands": [{ "device": chat, "command": "lights_off", "routine": "lights_out" }] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
}
