//! An AI model's question with tools of MCP servers (crate::ai_tools): the
//! asker must be allowed to control each server, the module is given its
//! own ids for them, a rule that names one is saved only by a person who
//! may use it, and its question fails once its owner may no longer.

use std::collections::BTreeMap;

use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol as proto;
use serde_json::json;

use super::tests::{As, call, home, person, session};
use super::*;
use crate::commands::Who;

fn add(c: &Arc<Core>, id: &str, capability: &str, kind: &str, name: &str) -> String {
    lock(&c.adding).hint("online", id, FIRST_HOME);
    c.module_devices(
        "online",
        vec![
            proto::Device::new(
                id.to_owned(),
                vec![proto::Identifier::new("vendor", format!("online:{id}"))],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new(capability)],
                )],
            )
            .kind(kind)
            .suggested_name(Some(name.to_owned())),
        ],
        false,
    );
    lock(&c.model).device_id_for("online", id).cloned().unwrap()
}

fn rule(ai: &str, tools: &[&str]) -> serde_json::Value {
    json!({ "format": 1, "type": "rule", "id": "shopping_reminder", "name": "Shopping reminder", "enabled": true,
        "when": [{ "id": "evening", "kind": "time", "at": "18:00" }],
        "then": [{ "id": "ask", "do": "ask_ai", "ai": { "device": ai, "part": "main" },
                   "prompt": [{ "text": "What is on my shopping list?" }], "tools": tools, "into": "list" }] })
}

#[tokio::test]
async fn a_question_uses_only_the_servers_its_asker_may_control() {
    let h = home().await;
    let c = &h.core;
    let ai = add(c, "ai_abc123", "language_model", "ai_model", "Claude");
    let notes = add(c, "mcp_abc123", "mcp_tools", "mcp_server", "Notes");
    let mut rights = Rights::default();
    rights.devices.insert(ai.clone(), Right::Control);
    rights.home = Right::Configure;
    rights.places.clear();
    let bo = person(c, "bo", rights.clone()).await;
    // Bo's home right covers the server too: an MCP server is a device like any other.
    let mut only_ai = Rights::default();
    only_ai.devices.insert(ai.clone(), Right::Control);
    let who = |r: &Rights| Who {
        person: Some(bo.clone()),
        rights: r.clone(),
        home: Some(FIRST_HOME.to_owned()),
        ignores_quiet_hours: false,
        by_hand: false,
        words: Vec::new(),
    };
    let args = |t: &str| {
        BTreeMap::from([
            ("prompt".to_owned(), Data::Text("Hi".into())),
            ("tools".to_owned(), Data::Text(t.into())),
        ])
    };
    {
        let m = lock(&c.model);
        let e = crate::ai_tools::for_module(&m, &who(&only_ai), &ai, "language_model", "ask", args(&notes))
            .unwrap_err();
        assert_eq!(e.status, StatusCode::FORBIDDEN, "{e:?}");
        let given =
            crate::ai_tools::for_module(&m, &who(&rights), &ai, "language_model", "ask", args(&notes))
                .unwrap();
        assert_eq!(given.get("tools"), Some(&Data::Text("mcp_abc123".into())));
        // A device that is no server, and too many, are refused.
        assert!(
            crate::ai_tools::for_module(&m, &who(&rights), &ai, "language_model", "ask", args(&ai)).is_err()
        );
        let five = [notes.as_str(); 5].join(",");
        assert!(
            crate::ai_tools::for_module(&m, &who(&rights), &ai, "language_model", "ask", args(&five))
                .is_err()
        );
        // Any other command is left as it is.
        let other =
            crate::ai_tools::for_module(&m, &who(&only_ai), &ai, "onoff", "turn_on", args(&notes)).unwrap();
        assert_eq!(other.get("tools"), Some(&Data::Text(notes.clone())));
    }

    // A rule that names a device that is no server is not saved.
    let sb = session(c, &bo);
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/rules",
        Some(rule(&ai, &[&ai])),
        &[],
    )
    .await;
    assert!(r.status.is_client_error(), "{}", r.json);
    assert!(r.json.to_string().contains("is not an MCP server"), "{}", r.json);
    // Without the server's right Bo may not save one that names it.
    lock(&c.model).people.get_mut(&bo).unwrap().rights = only_ai.clone();
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/rules",
        Some(rule(&ai, &[&notes])),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    lock(&c.model).people.get_mut(&bo).unwrap().rights = rights.clone();
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/rules",
        Some(rule(&ai, &[&notes])),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let cause = Cause {
        by: CauseBy::Rule,
        id: Some("shopping_reminder".into()),
        parent: Some("op_run_1".into()),
    };
    assert!(
        crate::ai_tools::owner_may(c, FIRST_HOME, &cause, "language_model", "ask", &args(&notes)).is_ok()
    );
    // Taken away: the rule's question fails, and says why.
    lock(&c.model).people.get_mut(&bo).unwrap().rights = only_ai;
    let why = crate::ai_tools::owner_may(c, FIRST_HOME, &cause, "language_model", "ask", &args(&notes))
        .unwrap_err();
    assert!(
        why.starts_with("not_allowed: bo") && why.contains("Notes"),
        "{why}"
    );
}
