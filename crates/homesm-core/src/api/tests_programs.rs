//! Programs on this machine (the commands module, docs/modules/commands.md):
//! only an administrator turns the module on and starts its conversations;
//! no right for the home or a place covers its devices, a right for the
//! device does; a rule that commands one is saved only by a person who may
//! use it, and its command fails once its owner may no longer.

use homesm_base::{Cause, CauseBy};
use homesm_protocol as proto;
use serde_json::json;

use super::tests::{As, call, home, person, session};
use super::*;

fn add_command(c: &Arc<Core>) -> String {
    lock(&c.adding).hint("commands", "cmd_abc123", FIRST_HOME);
    c.module_devices(
        "commands",
        vec![
            proto::Device::new(
                "cmd_abc123".to_owned(),
                vec![proto::Identifier::new("vendor", "commands:cmd_abc123")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("command_line").with_features(&["run"])],
                )],
            )
            .kind("command")
            .suggested_name(Some("Backup".to_owned())),
        ],
        false,
    );
    lock(&c.model)
        .device_id_for("commands", "cmd_abc123")
        .cloned()
        .unwrap()
}

fn rule(device: &str) -> serde_json::Value {
    json!({ "format": 1, "type": "rule", "id": "backup_at_night", "name": "Backup at night", "enabled": true,
        "when": [{ "id": "night", "kind": "time", "at": "03:00" }],
        "then": [{ "id": "run", "do": "command", "target": { "device": device, "part": "main" }, "capability": "command_line", "command": "run" }] })
}

#[tokio::test]
async fn programs_are_an_administrators_and_given_one_by_one() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let configure = Rights {
        home: Right::Configure,
        ..Default::default()
    };
    let bo = person(c, "bo", configure.clone()).await;
    let (sa, sb) = (session(c, &amy), session(c, &bo));
    // Turning the module on and starting its conversations: an administrator's.
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PATCH",
        "/modules/commands",
        Some(json!({ "enabled": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/modules/commands/setup",
        Some(json!({ "flow": "command" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let _ = sa;

    let d = add_command(c);
    // The home's right does not give it; the device's does.
    {
        let m = lock(&c.model);
        assert_eq!(m.right_for_device(&configure, &d), Right::None);
        assert_eq!(
            m.right_for_device(&Rights::administrator(), &d),
            Right::Administer
        );
        let mut given = configure.clone();
        given.devices.insert(d.clone(), Right::Control);
        assert_eq!(m.right_for_device(&given, &d), Right::Control);
    }
    // Bo does not even see it, nor may save a rule that runs it.
    let run = json!({ "part": "main", "capability": "command_line", "command": "run" });
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        &format!("/devices/{d}/command"),
        Some(run.clone()),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/rules",
        Some(rule(&d)),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    // Given the device, Bo saves the rule: it is Bo's.
    {
        let mut m = lock(&c.model);
        let p = m.people.get_mut(&bo).unwrap();
        p.rights.devices.insert(d.clone(), Right::Control);
    }
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/rules",
        Some(rule(&d)),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let cause = Cause {
        by: CauseBy::Rule,
        id: Some("backup_at_night".into()),
        parent: Some("op_run_1".into()),
    };
    assert!(crate::automation::owner_may(c, FIRST_HOME, &cause, &d).is_ok());
    // Taken away: the rule's command fails, and says why.
    lock(&c.model)
        .people
        .get_mut(&bo)
        .unwrap()
        .rights
        .devices
        .remove(&d);
    let why = crate::automation::owner_may(c, FIRST_HOME, &cause, &d).unwrap_err();
    assert!(why.starts_with("not_allowed: bo"), "{why}");
}
