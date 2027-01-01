//! A module that says its devices are offline just after it starts, and
//! online again a moment later: nothing is recorded; one that stays offline
//! is recorded once the hold is over.

use axum::http::StatusCode;
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use serde_json::Value as Json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

const MODULE: &str = "sim";

fn button(availability: Availability) -> proto::Device {
    proto::Device::new(
        "button",
        vec![Identifier::new("zigbee_ieee", "00:11")],
        availability,
        vec![Part::new("main", vec![PartCapability::new("button")])],
    )
    .model("Test button")
}

fn started(core: &Core, at: Option<i64>) {
    if let Some(m) = lock(&core.host.mods).get_mut(MODULE) {
        m.started = at;
    }
}

async fn availability_entries(core: &Arc<Core>, s: &str, id: &str) -> Vec<Json> {
    let a = call(
        core,
        As::Cookie(s),
        None,
        "GET",
        &format!("/history/activity?device={id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.json);
    a.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["what"] == "availability")
        .cloned()
        .collect()
}

#[tokio::test]
async fn offline_for_a_moment_at_a_module_start_is_not_recorded() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    assert!(
        lock(&c.host.mods).contains_key(MODULE),
        "the test home knows the simulated module"
    );
    // Long running: it joins, online.
    started(c, Some(now_ms() - 10 * 60_000));
    c.module_devices(MODULE, vec![button(Availability::Online)], true);
    let id = lock(&c.model).device_id_for(MODULE, "button").cloned().unwrap();

    // The module starts again: offline, then online at once.
    started(c, Some(now_ms()));
    c.module_devices(MODULE, vec![button(Availability::Offline)], false);
    assert_eq!(
        lock(&c.model).devices[&id].info.availability,
        Availability::Offline
    );
    c.module_devices(MODULE, vec![button(Availability::Online)], false);
    assert!(lock(&c.held_offline).is_empty());
    assert!(
        availability_entries(c, &sa, &id).await.is_empty(),
        "nothing to tell"
    );

    // Again, and it stays offline: once the hold is over it is recorded.
    c.module_devices(MODULE, vec![button(Availability::Offline)], false);
    let at = *lock(&c.held_offline).get(&id).expect("held");
    assert!(availability_entries(c, &sa, &id).await.is_empty(), "not yet");
    c.held_offline_due(MODULE, std::slice::from_ref(&id), at);
    let e = availability_entries(c, &sa, &id).await;
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0]["data"], "offline");
    assert!(lock(&c.held_offline).is_empty());

    // Long after its start, offline counts at once, and so does online.
    started(c, Some(now_ms() - 10 * 60_000));
    c.module_devices(MODULE, vec![button(Availability::Online)], false);
    c.module_devices(MODULE, vec![button(Availability::Offline)], false);
    assert_eq!(availability_entries(c, &sa, &id).await.len(), 3);
}

#[tokio::test]
async fn unknown_in_between_is_not_news() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    // Long running: it joins, then cannot be reached.
    started(c, Some(now_ms() - 10 * 60_000));
    c.module_devices(MODULE, vec![button(Availability::Online)], true);
    let id = lock(&c.model).device_id_for(MODULE, "button").cloned().unwrap();
    c.module_devices(MODULE, vec![button(Availability::Offline)], false);
    assert_eq!(availability_entries(c, &sa, &id).await.len(), 1);

    // The module starts again and does not know yet: not "can be reached
    // again"; still offline after the hold: not a second "cannot be reached".
    started(c, Some(now_ms() - 10 * 60_000));
    c.module_devices(MODULE, vec![button(Availability::Unknown)], false);
    c.module_devices(MODULE, vec![button(Availability::Offline)], false);
    assert_eq!(availability_entries(c, &sa, &id).await.len(), 1, "nothing new");

    // Unknown again, then it answers: that is news.
    c.module_devices(MODULE, vec![button(Availability::Unknown)], false);
    c.module_devices(MODULE, vec![button(Availability::Online)], false);
    let e = availability_entries(c, &sa, &id).await;
    assert_eq!(e.len(), 2, "{e:?}");
    assert!(e.iter().any(|x| x["data"] == "online"));
    assert!(lock(&c.last_reach).is_empty(), "known again: nothing kept");
}

#[test]
fn reach_changes() {
    use Availability::{Offline, Online, Unknown};
    let mut last = HashMap::new();
    assert_eq!(reach_change(&mut last, "d", Online, Offline), Some(false));
    assert_eq!(reach_change(&mut last, "d", Offline, Online), Some(true));
    assert_eq!(reach_change(&mut last, "d", Online, Unknown), None);
    assert_eq!(reach_change(&mut last, "d", Unknown, Online), None, "as it was");
    assert_eq!(reach_change(&mut last, "d", Online, Unknown), None);
    assert_eq!(reach_change(&mut last, "d", Unknown, Offline), Some(false));
    assert_eq!(
        reach_change(&mut last, "n", Unknown, Online),
        None,
        "a new one that answers"
    );
    assert_eq!(
        reach_change(&mut last, "m", Unknown, Offline),
        Some(false),
        "a new one that does not"
    );
    assert!(last.is_empty());
}
