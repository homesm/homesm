//! When the home's documents are checked again as devices change.

use homesm_protocol::{Availability, Identifier, Part, PartCapability};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

fn plug(id: &str, reach: Availability, parts: &[&str]) -> proto::Device {
    let parts = parts
        .iter()
        .map(|p| Part::new(*p, vec![PartCapability::new("onoff")]))
        .collect();
    proto::Device::new(id, vec![Identifier::new("mac", id)], reach, parts).kind("plug")
}

/// A device that goes away and comes back checks no document; one that is
/// new or whose parts changed checks them all.
#[tokio::test]
async fn documents_are_checked_when_a_device_changes_not_when_it_answers() {
    let h = home().await;
    let c = &h.core;
    let s = session(c, &person(c, "amy", Rights::administrator()).await);
    let both = ["left", "right"];
    c.module_devices(
        "sim",
        vec![
            plug("a", Availability::Online, &both),
            plug("b", Availability::Online, &both),
        ],
        false,
    );
    let a = lock(&c.model).device_id_for("sim", "a").cloned().unwrap();
    let rule = json!({
        "format": 1, "type": "rule", "id": "follows", "name": "Follows", "enabled": true,
        "when": [{ "id": "v", "kind": "value_changes",
            "value": { "device": a, "part": "right", "capability": "onoff", "value": "on" } }],
        "then": [{ "id": "s", "do": "command", "target": { "device": a, "part": "left" },
            "capability": "onoff", "command": "turn_on" }],
    });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let broken = || {
        crate::automation::list(c, "p_home", "rules")[0]["state"]
            .get("broken")
            .is_some()
    };
    assert!(!broken());

    // The part the rule names goes, untold: the next check finds it out.
    lock(&c.model).devices.get_mut(&a).unwrap().info.parts.pop();
    for reach in [Availability::Offline, Availability::Online] {
        c.module_devices("sim", vec![plug("b", reach, &both)], false);
        assert!(!broken(), "nothing a document names changed: none is checked");
    }
    c.module_devices("sim", vec![plug("b", Availability::Online, &["left"])], false);
    assert!(broken(), "a device's parts changed");
}

/// A reading that moves no timer of a rule does not wake the timer task;
/// one that starts a shorter wait does.
#[tokio::test]
async fn readings_wake_the_timers_only_for_an_earlier_one() {
    let h = home().await;
    let c = &h.core;
    let s = session(c, &person(c, "amy", Rights::administrator()).await);
    c.module_devices(
        "sim",
        vec![plug("a", Availability::Online, &["left", "right"])],
        false,
    );
    let a = lock(&c.model).device_id_for("sim", "a").cloned().unwrap();
    let trigger = |part: &str| json!({ "device": a, "part": part, "capability": "onoff", "value": "on" });
    let rule = json!({
        "format": 1, "type": "rule", "id": "follows", "name": "Follows", "enabled": true,
        "when": [
            { "id": "v", "kind": "value_changes", "value": trigger("right") },
            { "id": "w", "kind": "value_changes", "value": trigger("left"), "to": { "bool": true }, "for": "PT10M" },
        ],
        "if": { "bool": false },
        "then": [{ "id": "s", "do": "command", "target": { "device": a, "part": "left" },
            "capability": "onoff", "command": "turn_on" }],
    });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let woken = async || {
        let soon = std::time::Duration::from_millis(1);
        tokio::time::timeout(soon, c.wake.notified()).await.is_ok()
    };
    let reads = |part: &str, on: bool| {
        c.module_readings(
            "sim",
            vec![proto::Reading::new(
                "a",
                part,
                "onoff",
                "on",
                homesm_base::Data::Bool(on),
            )],
        );
    };
    reads("left", false);
    reads("right", false);
    crate::api::tests::settle().await;
    woken().await;
    for on in [true, false, true] {
        reads("right", on);
        assert!(!woken().await, "no timer moved");
    }
    reads("left", true);
    assert!(woken().await, "it runs in 10 minutes");
}
