//! Firmware updates in the core, without a module process: what modules
//! report is held to the protocol's limits and shown as `Device.firmware`;
//! the refusals of an update, in their order; an update the core takes up
//! after a restart, followed to its end with one activity entry; a firmware
//! changed outside HomeSM; a snapshot without the update ends it. A device too
//! old for its module: kept and shown, its values unavailable, its commands
//! refused, left out of a place's command, listed in the summary, used
//! again once reported without it; a rule's step to it fails with the
//! reason; set-up steps keep the field.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::{Data, Quality};
use homesm_protocol::{
    Availability, Firmware, FirmwareRequired, FirmwareUpdate, FirmwareUpdating, Identifier, OpState,
    Operation, Part, PartCapability, Reading, Versions,
};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::events::Event;
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn lamp(id: &str, kind: &str, fw: Option<Firmware>, software: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("onoff")])],
    )
    .kind(kind)
    .model("Lamp")
    .versions(Versions::new().software(software))
    .firmware(fw)
}

fn offer(version: &str) -> Firmware {
    Firmware::new()
        .installed("0x01")
        .update(FirmwareUpdate::new(version).duration_s(900).keep_powered(true))
        .checked_at(5)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn device_json(core: &Core, id: &str) -> Json {
    lock(&core.model)
        .devices
        .get(id)
        .map(DeviceRec::json)
        .unwrap_or(Json::Null)
}

/// Every activity entry of `firmware` sent since `rx` was taken.
fn firmware_entries(rx: &mut tokio::sync::broadcast::Receiver<Arc<Event>>) -> Vec<Json> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev.topic, Topic::Activity { .. }) && ev.data["what"] == "firmware" {
            out.push(ev.data.clone());
        }
    }
    out
}

#[test]
fn what_a_module_reports_is_held_to_the_limits() {
    let long = "x".repeat(700);
    let mut d = lamp(
        "a",
        "light",
        Some(
            Firmware::new()
                .installed("v".repeat(80))
                .update(
                    FirmwareUpdate::new("2".repeat(70))
                        .notes(long.as_str())
                        .notes_url("http://example.org/notes")
                        .duration_s(0),
                )
                .updating(FirmwareUpdating::new("Not An Id!", "2")),
        ),
        "1",
    );
    bound(&mut d);
    let fw = d.firmware.as_deref().unwrap();
    assert_eq!(fw.installed.as_ref().map(|s| s.chars().count()), Some(64));
    let u = fw.update.as_ref().unwrap();
    assert_eq!(u.version.chars().count(), 64);
    assert_eq!(u.notes.as_ref().map(|s| s.chars().count()), Some(500));
    assert_eq!((u.notes_url.as_deref(), u.duration_s), (None, None));
    assert!(
        fw.updating.is_none(),
        "an operation id the API cannot name is left out"
    );
    let mut d = lamp(
        "b",
        "light",
        Some(Firmware::new().update(FirmwareUpdate::new("  ").notes_url("https://example.org/notes"))),
        "1",
    );
    bound(&mut d);
    assert!(
        d.firmware.as_deref().unwrap().update.is_none(),
        "an update without a version is none"
    );
}

#[tokio::test]
async fn an_update_is_refused_for_what_it_lacks_in_order() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let configure = Rights {
        home: Right::Configure,
        ..Default::default()
    };
    let bo = person(c, "bo", configure).await;
    let sb = session(c, &bo);
    c.module_devices(
        MODULE,
        vec![
            lamp("lock_1", "lock", Some(offer("0x02")), "1.0"),
            lamp("lamp_1", "light", Some(offer("0x02")), "1.0"),
            lamp("plug_1", "plug", None, "1.0"),
        ],
        true,
    );
    let (lock_1, lamp_1, plug_1) = (id_of(c, "lock_1"), id_of(c, "lamp_1"), id_of(c, "plug_1"));
    let fw = device_json(c, &lamp_1)["firmware"].clone();
    assert_eq!(
        fw,
        json!({"installed": "0x01", "checked_at": "1970-01-01T00:00:00.005Z",
            "update": {"version": "0x02", "duration": "PT15M", "keep_powered": true}})
    );
    assert!(device_json(c, &plug_1).get("firmware").is_none());
    let update = |s: String, d: String, v: &str| {
        let body = json!({ "version": v });
        let c = c.clone();
        async move {
            call(
                &c,
                As::Cookie(&s),
                None,
                "POST",
                &format!("/devices/{d}/firmware/update"),
                Some(body),
                &[],
            )
            .await
        }
    };
    // A lock needs the right for protected kinds.
    let r = update(sb.clone(), lock_1.clone(), "0x02").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.json
    );
    // A device its module does not update.
    let r = update(sa.clone(), plug_1.clone(), "0x02").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_command")
    );
    // A version that is not offered.
    let r = update(sa.clone(), lamp_1.clone(), "0x03").await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    // The module does not run.
    let r = update(sa.clone(), lamp_1.clone(), "0x02").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "module_unavailable")
    );
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/devices/{lamp_1}/firmware/check"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "module_unavailable")
    );
    let r = call(c, As::Cookie(&sa), None, "POST", "/firmware/check", None, &[]).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "module_unavailable")
    );
    // Someone who may only control the home looks for nothing.
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sc = session(c, &cy);
    let r = call(c, As::Cookie(&sc), None, "POST", "/firmware/check", None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = update(sc.clone(), lamp_1.clone(), "0x02").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The summary lists the devices with an update the asker may see.
    let r = call(c, As::Cookie(&sc), None, "GET", "/firmware", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    let mut updates: Vec<String> = serde_json::from_value(r.json["updates"].clone()).unwrap();
    updates.sort();
    let mut want = vec![lamp_1.clone(), lock_1.clone()];
    want.sort();
    assert_eq!(updates, want);
    assert!(r.json["next_check"].is_string(), "{}", r.json);
    assert_eq!(r.json["modules"], json!([]));
}

#[tokio::test]
async fn an_update_the_core_did_not_start_is_followed_to_its_end() {
    let h = home().await;
    let c = &h.core;
    let mut rx = c.bus.subscribe();
    let running = Firmware::new()
        .installed("0x01")
        .update(FirmwareUpdate::new("0x02"))
        .updating(FirmwareUpdating::new("op_fw_1", "0x02"));
    c.module_devices(MODULE, vec![lamp("lamp_1", "light", Some(running), "1.0")], true);
    let lamp_1 = id_of(c, "lamp_1");
    // The core restarted while the module ran it: it takes it up.
    assert_eq!(
        device_json(c, &lamp_1)["firmware"]["updating"]["operation"],
        "op_fw_1"
    );
    assert_eq!(
        lock(&c.ops).get("op_fw_1").map(|o| o.kind.clone()).as_deref(),
        Some("firmware_update")
    );
    // Progress is passed on when its whole per cent changes.
    assert!(operation(
        c,
        MODULE,
        &Operation::new("op_fw_1", OpState::Running).progress(40.4)
    ));
    assert_eq!(device_json(c, &lamp_1)["firmware"]["updating"]["progress"], 40.4);
    // Another module's operation of that id is not this update.
    assert!(!operation(c, "wled", &Operation::new("op_fw_1", OpState::Done)));
    // The device reports its new firmware, then the module the end.
    let done = Firmware::new().installed("0x02");
    c.module_devices(MODULE, vec![lamp("lamp_1", "light", Some(done), "1.1")], false);
    assert!(operation(
        c,
        MODULE,
        &Operation::new("op_fw_1", OpState::Done).evidence("restarted with 0x02")
    ));
    let fw = device_json(c, &lamp_1)["firmware"].clone();
    assert!(fw.get("updating").is_none(), "{fw}");
    assert_eq!(
        (
            fw["last"]["state"].as_str(),
            fw["last"]["version"].as_str(),
            fw["last"]["from"].as_str()
        ),
        (Some("done"), Some("0x02"), Some("0x01"))
    );
    assert_eq!(
        lock(&c.ops).get("op_fw_1").map(|o| o.state.clone()).as_deref(),
        Some("done")
    );
    // One entry for the update, none for the version it brought.
    let entries = firmware_entries(&mut rx);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        (
            entries[0]["data"]["state"].as_str(),
            entries[0]["outcome"].as_str(),
            entries[0]["value"].as_str()
        ),
        (Some("done"), Some("confirmed"), Some("0x02"))
    );
    // A firmware changed outside HomeSM (the maker's app) has an entry of its own.
    let later = Firmware::new().installed("0x03");
    c.module_devices(MODULE, vec![lamp("lamp_1", "light", Some(later), "1.2")], false);
    let entries = firmware_entries(&mut rx);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        (
            entries[0]["data"]["state"].as_str(),
            entries[0]["data"]["from"].as_str(),
            entries[0]["cause"]["by"].as_str()
        ),
        (Some("changed"), Some("0x02"), Some("module"))
    );
}

#[tokio::test]
async fn a_snapshot_without_the_update_ends_it() {
    let h = home().await;
    let c = &h.core;
    let mut rx = c.bus.subscribe();
    let running = |op: &str| {
        Firmware::new()
            .installed("0x01")
            .update(FirmwareUpdate::new("0x02"))
            .updating(FirmwareUpdating::new(op, "0x02"))
    };
    c.module_devices(
        MODULE,
        vec![
            lamp("a", "light", Some(running("op_a")), "1.0"),
            lamp("b", "light", Some(running("op_b")), "1.0"),
        ],
        true,
    );
    let (a, b) = (id_of(c, "a"), id_of(c, "b"));
    // Just started: a snapshot that does not show it yet leaves it.
    c.module_devices(
        MODULE,
        vec![
            lamp("a", "light", Some(Firmware::new().installed("0x02")), "1.1"),
            lamp("b", "light", Some(Firmware::new().installed("0x01")), "1.0"),
        ],
        true,
    );
    assert!(device_json(c, &a)["firmware"]["updating"].is_object());
    for id in [&a, &b] {
        if let Some(r) = lock(&c.model)
            .devices
            .get_mut(id)
            .and_then(|d| d.firmware_run.as_deref_mut())
        {
            r.started -= 60 * SECOND;
        }
    }
    // The module restarted and runs neither any more: one has the new
    // version, the other not.
    let snapshot = vec![
        lamp("a", "light", Some(Firmware::new().installed("0x02")), "1.1"),
        lamp(
            "b",
            "light",
            Some(Firmware::new().installed("0x01").checked_at(9)),
            "1.0",
        ),
    ];
    c.module_devices(MODULE, snapshot, true);
    assert_eq!(device_json(c, &a)["firmware"]["last"]["state"], "done");
    assert_eq!(device_json(c, &b)["firmware"]["last"]["state"], "unknown");
    let states: BTreeMap<String, String> = firmware_entries(&mut rx)
        .iter()
        .map(|e| {
            (
                e["device"].as_str().unwrap_or_default().to_owned(),
                e["data"]["state"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(states.get(&a).map(String::as_str), Some("done"));
    assert_eq!(states.get(&b).map(String::as_str), Some("unknown"));
    // The deadline's end of an update that is over already changes nothing.
    assert!(!finish(c, "op_a", "unknown", None, None));
}

// ------------------------------------------------------------------ firmware too old

/// What the module needs of the lamp: v3.4.5, where it runs v2.7.6.
fn needs() -> FirmwareRequired {
    FirmwareRequired::new("v3.4.5")
        .installed("v2.7.6")
        .help_url("https://example.org/updating")
}

fn on(id: &str, v: bool) -> Reading {
    Reading::new(id, "main", "onoff", "on", Data::Bool(v))
}

#[test]
fn what_a_module_says_of_a_device_too_old_is_held_to_the_limits() {
    let mut d = lamp("a", "light", None, "1").firmware_required(
        FirmwareRequired::new("v".repeat(80))
            .installed("  ")
            .name("n".repeat(70))
            .model("m".repeat(120))
            .help_url("http://example.org/updating"),
    );
    bound(&mut d);
    let r = d.firmware_required.as_deref().unwrap();
    assert_eq!(r.version.chars().count(), 64);
    assert_eq!(r.installed, None, "an empty version is none");
    assert_eq!(r.name.as_ref().map(|s| s.chars().count()), Some(60));
    assert_eq!(r.model.as_ref().map(|s| s.chars().count()), Some(100));
    assert_eq!(r.help_url, None, "only an https:// address");
}

#[tokio::test]
async fn a_device_too_old_is_kept_shown_and_not_used_until_it_is_updated() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            lamp("old", "light", None, "2.7.6"),
            lamp("lamp_1", "light", None, "1.0"),
        ],
        true,
    );
    let (old, lamp_1) = (id_of(c, "old"), id_of(c, "lamp_1"));
    for id in [&old, &lamp_1] {
        if let Some(d) = lock(&c.model).devices.get_mut(id) {
            d.place = Some("p_hall".into());
            d.name = format!("Lamp {id}");
        }
    }
    c.module_readings(MODULE, vec![on("old", true)]);
    let key = (
        old.clone(),
        "main".to_owned(),
        "onoff".to_owned(),
        "on".to_owned(),
    );
    let value = || {
        lock(&c.model)
            .values
            .get(&key)
            .map(|v| (v.quality, v.data.clone()))
    };
    assert_eq!(value(), Some((Quality::Fresh, Data::Bool(true))));

    // A person put an older firmware on it: the module reports it too old.
    let mut rx = c.bus.subscribe_shown();
    c.module_devices(
        MODULE,
        vec![lamp("old", "light", None, "2.7.6").firmware_required(needs())],
        false,
    );
    let d = device_json(c, &old);
    assert_eq!(
        d["firmware_required"],
        json!({"version": "v3.4.5", "installed": "v2.7.6", "help_url": "https://example.org/updating"})
    );
    let name = format!("Lamp {old}");
    assert_eq!(
        (d["id"].as_str(), d["name"].as_str(), d["place"].as_str()),
        (Some(old.as_str()), Some(name.as_str()), Some("p_hall")),
        "it keeps its id, name and room"
    );
    assert!(device_json(c, &lamp_1).get("firmware_required").is_none());
    // Its values are unavailable at once, what it last said kept, and
    // screens are told; nothing it sends meanwhile is used.
    assert_eq!(value(), Some((Quality::Unavailable, Data::Bool(true))));
    let mut told = false;
    while let Ok(ev) = rx.try_recv() {
        if let Topic::Values { device, readings, .. } = &ev.topic
            && *device == old
        {
            told |= readings.text().contains(r#""quality":"unavailable""#);
        }
    }
    assert!(told, "screens see it unavailable");
    c.module_readings(MODULE, vec![on("old", false)]);
    assert_eq!(value(), Some((Quality::Unavailable, Data::Bool(true))));

    // Its commands are refused, and nothing is sent.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/devices/{old}/command"),
        Some(json!({"part": "main", "capability": "onoff", "command": "turn_off"})),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "firmware_too_old"),
        "{}",
        r.json
    );
    assert!(
        lock(&c.ops)
            .iter()
            .all(|o| o.device.as_deref() != Some(old.as_str())),
        "nothing was sent"
    );
    // A command to every light in the hall leaves it out.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/places/p_hall/command",
        Some(json!({"kind": "light", "capability": "onoff", "command": "turn_off"})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let parts: Vec<&str> = r.json["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["device"].as_str())
        .collect();
    assert_eq!(parts, vec![lamp_1.as_str()], "{}", r.json);

    // The summary lists it for those who may see it.
    let r = call(c, As::Cookie(&sa), None, "GET", "/firmware", None, &[]).await;
    assert_eq!(r.json["too_old"], json!([old]), "{}", r.json);
    assert_eq!(r.json["updates"], json!([]), "{}", r.json);
    let bo = person(
        c,
        "bo",
        Rights {
            devices: BTreeMap::from([(lamp_1.clone(), Right::Control)]),
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let r = call(c, As::Cookie(&sb), None, "GET", "/firmware", None, &[]).await;
    assert_eq!(r.json["too_old"], json!([]), "{}", r.json);

    // Updated: reported without it, it is used again.
    c.module_devices(MODULE, vec![lamp("old", "light", None, "3.4.5")], false);
    assert!(device_json(c, &old).get("firmware_required").is_none());
    c.module_readings(MODULE, vec![on("old", false)]);
    assert_eq!(value(), Some((Quality::Fresh, Data::Bool(false))));
    let r = call(c, As::Cookie(&sa), None, "GET", "/firmware", None, &[]).await;
    assert_eq!(r.json["too_old"], json!([]), "{}", r.json);
}

#[tokio::test]
async fn a_rule_step_to_a_device_too_old_fails_with_the_reason() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![lamp("old", "light", None, "2.7.6").firmware_required(needs())],
        true,
    );
    let old = id_of(c, "old");
    if let Some(d) = lock(&c.model).devices.get_mut(&old) {
        d.place = Some("p_hall".into());
    }
    let routine = json!({
        "format": 1, "type": "routine", "id": "hall_off", "name": "Hall off",
        "steps": [
            { "id": "one", "do": "command", "target": { "device": old, "part": "main" },
              "capability": "onoff", "command": "turn_off" },
            { "id": "all", "do": "command", "target": { "place": "p_hall", "kind": "light" },
              "capability": "onoff", "command": "turn_off" }
        ]
    });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/routines",
        Some(routine),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/routines/hall_off/run",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let mut trace = Json::Null;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let t = call(
            c,
            As::Cookie(&sa),
            None,
            "GET",
            "/automation/routines/hall_off/traces",
            None,
            &[],
        )
        .await;
        trace = t.json[0].clone();
        if trace["result"].is_string() && trace["result"] != "running" {
            break;
        }
    }
    assert_eq!(trace["steps"][0]["result"], "failed", "{trace}");
    assert!(
        trace["steps"][0].to_string().contains("firmware_too_old"),
        "{trace}"
    );
    assert_eq!(trace["steps"][1]["result"], "no_parts", "{trace}");
    assert!(
        lock(&c.ops)
            .iter()
            .all(|o| o.device.as_deref() != Some(old.as_str())),
        "nothing was sent"
    );
}

/// A choice's entry and an error step keep what the module says of a device
/// too old, on their way to the UI.
#[test]
fn set_up_steps_keep_firmware_required() {
    let needs = json!({"version": "v3.4.5.dev1", "installed": "v2.7.6",
        "help_url": "https://example.org/updating"});
    let choice = json!({"flow_id": "f1", "step": {"kind": "choice", "title": "Which device?", "choices": [
        {"id": "slzb_1", "title": "slzb-kitchen", "text": "192.0.2.40", "firmware_required": needs},
        {"id": "address", "title": "Enter an address"}]}});
    let step = crate::host::known_step(choice).unwrap();
    assert_eq!(step["step"]["choices"][0]["firmware_required"], needs);
    assert!(step["step"]["choices"][1].get("firmware_required").is_none());
    let named = json!({"version": "v3.4.5.dev1", "name": "slzb-kitchen", "model": "SLZB-06M"});
    let error = json!({"flow_id": "f1", "step": {"kind": "error",
        "title": "This device's firmware is too old", "firmware_required": named}});
    let step = crate::host::known_step(error).unwrap();
    assert_eq!(step["step"]["firmware_required"], named);
}
