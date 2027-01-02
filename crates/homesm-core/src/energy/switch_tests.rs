//! Energy as a switch of each home (switch.rs): off, every energy request
//! answers `409 energy_off` and no energy task runs; turned on by an
//! administrator, recorded and undone; the upgrade's rule; a home with
//! energy on works its Energy device's figures out only when something
//! changed, with the same values as every minute; a rule that reads the
//! Energy device of a home with energy off says so, and an AI assistant
//! gets the same answer.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_base::time::{HOUR, MINUTE, SECOND, now_ms};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::device;
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const HOME: &str = "p_home";
const ZIGBEE: &str = "zigbee";

fn meter(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![
                PartCapability::new("energy_meter"),
                PartCapability::new("power_measurement"),
            ],
        )],
    )
    .kind("power_meter")
    .model("Test")
}

fn sensor(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![PartCapability::new("temperature_measurement")],
        )],
    )
    .kind("sensor")
    .model("Test")
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(ZIGBEE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// Waits up to 2 s for `f` to hold.
async fn until(f: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f()
}

/// Every energy route answers one way while energy is off; an
/// administrator turns it on and off, recorded and undone; someone who is
/// no administrator may not.
#[tokio::test]
async fn off_every_energy_request_answers_energy_off_and_an_administrator_turns_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let ben = person(
        c,
        "ben",
        Rights {
            home: Right::Configure,
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &ben);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["energy_on"], json!(false));
    let r = call(c, As::Nobody, None, "GET", "/system", None, &[]).await;
    assert!(r.json.get("energy_on").is_none(), "not to a stranger: {}", r.json);
    for path in [
        "/energy",
        "/energy?period=month",
        "/energy/headline",
        "/energy/always-on",
        "/energy/roles",
        "/energy/tariffs",
        "/energy/budget",
        "/energy/alerts",
        "/energy/hunt",
        "/energy/power-down",
        "/energy/plan",
        "/energy/sessions",
        "/energy/digest?period=week",
        "/energy/bills",
        "/energy/fixes",
    ] {
        let r = call(c, As::Cookie(&sb), None, "GET", path, None, &[]).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::CONFLICT, "energy_off"),
            "{path}: {}",
            r.json
        );
    }
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/budget",
        Some(json!({ "cost": 40 })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "energy_off"),
        "a change too"
    );
    // Who may not sign in is refused as before.
    let r = call(c, As::Nobody, None, "GET", "/energy", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Someone who configures the home may not turn it.
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert!(!lock(&c.model).energy.on(HOME));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, &r.json["energy_on"]),
        (StatusCode::OK, &json!(true)),
        "{}",
        r.json
    );
    let r = call(c, As::Cookie(&sb), None, "GET", "/energy", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(c, As::Cookie(&sb), None, "GET", "/system", None, &[]).await;
    assert_eq!(r.json["energy_on"], json!(true), "to anyone signed in");
    // Recorded, and undone like any change.
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=5", None, &[]).await;
    let e = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["what"] == json!("energy.on"))
        .cloned()
        .unwrap_or_else(|| panic!("{}", r.json));
    assert_eq!(
        e["subject"],
        json!({ "kind": "energy", "id": HOME, "name": "Our home" })
    );
    let id = e["id"].as_str().unwrap();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/changes/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        (&r.json["before"], &r.json["after"]),
        (
            &json!({ "format": 1, "on": false }),
            &json!({ "format": 1, "on": true })
        ),
        "{}",
        r.json
    );
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    assert!(!lock(&c.model).energy.on(HOME), "undone: off again");
    let kept: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_home", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(kept, 0, "no row while off");
}

/// With no home on, none of energy's tasks runs: the Energy device's, the
/// live state's and the forecast's end, the rollup and the budget check
/// start nothing, and nothing falls due on the shared timer. Turned on,
/// they run again, the Energy device made from the first answer on.
#[tokio::test]
async fn with_no_home_on_no_energy_task_runs() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    device::start_task(c);
    assert!(device::running(c) && c.energy_live.running() && c.energy_forecast.running());
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        until(|| !device::running(c)).await,
        "the Energy device's task ended"
    );
    assert!(
        until(|| !c.energy_live.running()).await,
        "the live state's task ended"
    );
    assert!(
        until(|| !c.energy_forecast.running()).await,
        "the forecast's task ended"
    );
    let now = now_ms();
    assert_eq!(
        super::digest::next_at_for(c, now),
        None,
        "no digest, not even the first look"
    );
    assert_eq!(super::power_down::next_at_for(c, now), None);
    // The periodic loop's rollup and hourly budget check start nothing, and
    // the rollup itself does nothing.
    assert!(!super::days::after_flush(c), "no rollup started");
    assert!(!super::budget::hour_closed(c), "no budget check started");
    assert_eq!(super::days::roll_at(c, now).await, 0, "the rollup does nothing");
    // Nothing starts them while off.
    super::live::start(c);
    super::forecast::start(c);
    device::start_task(c);
    assert!(!device::running(c) && !c.energy_live.running() && !c.energy_forecast.running());
    let _ = super::live::snapshot(c, HOME);
    assert!(
        !c.energy_live.knows(HOME),
        "a home with energy off keeps no live state"
    );
    // On again: they run.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        device::of_home(&lock(&c.model), HOME).is_some(),
        "its Energy device"
    );
    assert!(device::running(c) && c.energy_live.running() && c.energy_forecast.running());
}

/// Turned off, the Energy device's values become unknown, so that a rule
/// that reads them neither fires nor holds, and says so; its history and
/// the home's energy data stay. An AI assistant is answered as the API
/// answers.
#[tokio::test]
async fn off_the_energy_devices_values_are_unknown_and_a_rule_that_reads_them_says_so() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    device::ensure(c);
    let energy = device::of_home(&lock(&c.model), HOME).unwrap();
    c.module_readings(
        device::MODULE,
        vec![
            proto::Reading::new(
                HOME,
                device::PART,
                device::CAP,
                "energy_today",
                Data::Number(5000.0),
            )
            .at(now_ms()),
        ],
    );
    let rule = json!({
        "format": 1, "type": "rule", "id": "spend", "name": "Spending", "enabled": true,
        "when": [{
            "id": "t", "kind": "value_changes",
            "value": { "device": energy, "part": "main", "capability": "home_energy", "value": "energy_today" }
        }],
        "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "Spending" }] }]
    });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert!(r.json["state"].get("energy_off").is_none(), "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let st = |m: &crate::model::Model| {
        m.values
            .get(&(
                energy.clone(),
                device::PART.into(),
                device::CAP.into(),
                "energy_today".into(),
            ))
            .cloned()
            .unwrap()
    };
    assert!(st(&lock(&c.model)).data.is_null(), "unknown while off");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        "/automation/rules/spend",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["state"]["energy_off"], json!(true), "{}", r.json);
    // The device is kept, with its history.
    assert!(lock(&c.model).devices.contains_key(&energy));
    // An AI assistant's tools: left out of the list, and named, refused.
    let caller = crate::mcp::Caller {
        conn: "t_ai".into(),
        conn_name: "Assistant".into(),
        person: amy.clone(),
        person_name: "Amy".into(),
        level: Right::See,
        rights: Rights::administrator(),
        read_all: true,
        peer: None,
        building: false,
        home: HOME.into(),
        away: false,
    };
    let tool = async |name: &str, args: Json| -> Json {
        match crate::mcp::tools::call(c, &caller, name, &args, crate::mcp::tools::Confirmation::None).await {
            crate::mcp::tools::Step::Done(v) => v,
            crate::mcp::tools::Step::Confirm(_) => Json::Null,
        }
    };
    let r = tool("describe_device", json!({ "device": energy })).await;
    assert!(r.to_string().contains("energy_off"), "{r}");
    let r = tool("list_devices", json!({})).await;
    assert!(!r.to_string().contains(&energy), "{r}");
    // On again: the rule no longer says so.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        "/automation/rules/spend",
        None,
        &[],
    )
    .await;
    assert!(r.json["state"].get("energy_off").is_none(), "{}", r.json);
}

/// The upgrade's rule: on for a home with a device in an energy role or
/// energy data of its own, off for the others; decided once, at the first
/// load after the upgrade, with the mark's removal.
#[tokio::test]
async fn the_upgrade_turns_energy_on_where_it_was_in_use() {
    let h = home().await;
    let c = &h.core;
    for (id, name) in [
        ("p_metered", "Metered"),
        ("p_days", "Days"),
        ("p_budget", "Budget"),
        ("p_bare", "Bare"),
    ] {
        lock(&c.model).places.insert(
            id.into(),
            crate::model::Place {
                id: id.into(),
                name: name.into(),
                kind: "home".into(),
                parent: None,
                order: 1,
                icon: None,
                home: id.into(),
            },
        );
    }
    c.module_devices(ZIGBEE, vec![meter("m1"), sensor("s1"), sensor("s2")], true);
    let (m1, s1) = (id_of(c, "m1"), id_of(c, "s1"));
    {
        let mut m = lock(&c.model);
        m.devices.get_mut(&m1).unwrap().home = "p_metered".into();
        m.devices.get_mut(&s1).unwrap().home = "p_bare".into();
    }
    let c2 = c.clone();
    let on =
        c.db.call(move |dbs| {
            let m = lock(&c2.model);
            let e = |e: rusqlite::Error| e.to_string();
            dbs.stats
                .execute(
                    "INSERT INTO energy_day (day, home, doc) VALUES (20000, 'p_days', x'00')",
                    [],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO energy_budget (home, doc) VALUES ('p_budget', '{}')",
                    [],
                )
                .map_err(e)?;
            // As the upgrade to format 12 leaves it.
            dbs.home.execute("DELETE FROM energy_home", []).map_err(e)?;
            dbs.home
                .execute(
                    "INSERT INTO meta (key, value) VALUES (?1, '1')",
                    params![super::switch::DECIDE],
                )
                .map_err(e)?;
            let s = super::switch::load(dbs, &m)?;
            let again = super::switch::load(dbs, &m)?;
            let mark: i64 = dbs
                .home
                .query_row(
                    "SELECT count(*) FROM meta WHERE key = ?1",
                    [super::switch::DECIDE],
                    |r| r.get(0),
                )
                .map_err(e)?;
            Ok((s, again, mark))
        })
        .await
        .unwrap();
    let (s, again, mark) = on;
    for (home, want) in [
        (HOME, false),
        ("p_metered", true),
        ("p_days", true),
        ("p_budget", true),
        ("p_bare", false),
    ] {
        assert_eq!(s.on(home), want, "{home}");
    }
    assert_eq!(again, s, "read back as written");
    assert_eq!(mark, 0, "decided once");
}

/// A home with energy on and no device in an energy role does no periodic
/// work: worked out once, then not until something changes.
#[tokio::test]
async fn a_home_with_no_energy_device_does_no_periodic_work() {
    let h = home().await;
    let c = &h.core;
    device::ensure(c);
    device::test_running(c);
    c.module_devices(ZIGBEE, vec![sensor("s1")], true);
    // The device's change reached the task.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t0 = now_ms() / HOUR * HOUR;
    let (_, due) = device::tick_with(c, t0, false).await;
    assert_eq!(device::worked_at(c, HOME), Some(t0));
    assert_eq!(due, None, "nothing due by time");
    for k in 1..=180 {
        let (_, due) = device::tick_with(c, t0 + k * MINUTE, false).await;
        assert_eq!(due, None);
    }
    assert_eq!(device::worked_at(c, HOME), Some(t0), "not worked out again");
    // A sensor's reading is no input of the figures.
    c.module_readings(
        ZIGBEE,
        vec![proto::Reading::new(
            "s1",
            "main",
            "temperature_measurement",
            "temperature",
            Data::Number(21.0),
        )],
    );
    device::tick_with(c, t0 + 181 * MINUTE, false).await;
    assert_eq!(device::worked_at(c, HOME), Some(t0));
    // A device changed is.
    device::touch_device(c, &id_of(c, "s1"));
    device::tick_with(c, t0 + 182 * MINUTE, false).await;
    assert_eq!(device::worked_at(c, HOME), Some(t0 + 182 * MINUTE));
}

// ------------------------------------------------------------------ when due = every minute

/// A meter of the whole home (`home`), whose silence the Energy device says.
fn home_meter(c: &Core, id: &str) {
    lock(&c.model)
        .devices
        .get_mut(id)
        .unwrap()
        .parts
        .entry("main".into())
        .or_default()
        .energy = Some(super::roles::PartEnergy {
        role: Some(super::roles::Role::Home),
        ..Default::default()
    });
}

/// A meter's reading at `t`: its total and its power.
fn meter_reading(c: &Arc<Core>, mdev: &str, total: f64, watts: f64, t: i64) {
    c.module_readings(
        ZIGBEE,
        vec![
            proto::Reading::new(mdev, "main", "energy_meter", "imported", Data::Number(total)).at(t),
            proto::Reading::new(mdev, "main", "power_measurement", "power", Data::Number(watts)).at(t),
        ],
    );
}

/// The home's tariffs set through the API, as an administrator sets them.
async fn tariffs(c: &Arc<Core>, electricity: Json) {
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [electricity] } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// A request as the home's first administrator.
async fn as_amy(c: &Arc<Core>, method: &str, path: &str, body: Json) -> crate::api::tests::Answer {
    let amy = lock(&c.model)
        .people
        .values()
        .find(|p| p.user.as_deref() == Some("amy"))
        .map(|p| p.id.clone());
    let amy = match amy {
        Some(a) => a,
        None => person(c, "amy", Rights::administrator()).await,
    };
    let s = session(c, &amy);
    call(c, As::Cookie(&s), None, method, path, Some(body), &[]).await
}

/// The Energy device's values of the home, by name.
fn values(c: &Core) -> Vec<(String, Data)> {
    let m = lock(&c.model);
    let id = device::of_home(&m, HOME).unwrap();
    let mut v: Vec<(String, Data)> = m
        .values
        .iter()
        .filter(|(k, _)| k.0 == id)
        .map(|(k, s)| (k.3.clone(), s.data.clone()))
        .collect();
    v.sort_by(|x, y| x.0.cmp(&y.0));
    v
}

fn value(v: &[(String, Data)], name: &str) -> Data {
    v.iter()
        .find(|(n, _)| n == name)
        .map_or(Data::Null, |(_, d)| d.clone())
}

/// Two cores alike, `setup` given to each, then `minutes` minutes from
/// `t0`, `step` given to each before the minute's work: one works the home's
/// figures out every minute, as before the switch, the other when they are
/// due. Their Energy devices' values are the same at every minute, byte for
/// byte. Answers each minute's values and how many times the second worked
/// its figures out.
async fn alike(
    t0: i64,
    minutes: i64,
    setup: impl AsyncFn(&Arc<Core>),
    step: impl AsyncFn(&Arc<Core>, i64, i64),
) -> (Vec<Vec<(String, Data)>>, usize) {
    let a = home().await;
    let b = home().await;
    for c in [&a.core, &b.core] {
        device::ensure(c);
        device::test_running(c);
        setup(c).await;
    }
    // What the setup's changes touched is settled before the first minute.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut out = Vec::new();
    let (mut worked, mut last) = (0, None);
    for k in 0..minutes {
        let t = t0 + k * MINUTE;
        for c in [&a.core, &b.core] {
            step(c, k, t).await;
        }
        device::tick_with(&a.core, t, true).await;
        device::tick_with(&b.core, t, false).await;
        let w = device::worked_at(&b.core, HOME);
        if w != last {
            worked += 1;
            last = w;
        }
        let (va, vb) = (values(&a.core), values(&b.core));
        assert_eq!(va, vb, "minute {k}");
        out.push(va);
    }
    (out, worked)
}

/// The start of the hour four hours ago, less `before`.
fn start_before(before: i64) -> i64 {
    (now_ms() / HOUR - 4) * HOUR - before
}

/// A meter of the whole home priced by time of use, a band every two hours
/// at another price, its silent alert on and kept quiet for a while: its
/// readings for 40 minutes, then silence past two hours' turns and until
/// it is not heard for an hour (the alert fires once its quiet ends), then a
/// reading again. Every minute alike, the meter silent and heard again, the
/// price moving at the band's turn, the alert active once.
#[tokio::test]
async fn when_due_alike_a_silent_meter_a_band_s_turn_and_an_alert_s_quiet() {
    let t0 = start_before(35 * MINUTE);
    let bands: Vec<Json> = ["weekdays", "weekend"]
        .iter()
        .flat_map(|days| {
            (0..12).map(move |i| {
                json!({ "days": days, "from": format!("{:02}:00", 2 * i), "to": format!("{:02}:00", 2 * i + 2),
                        "per_unit": 0.1 + 0.05 * (i % 2) as f64 })
            })
        })
        .collect();
    let (out, worked) = alike(
        t0,
        180,
        async |c| {
            c.module_devices(ZIGBEE, vec![meter("m1")], true);
            home_meter(c, &id_of(c, "m1"));
            tariffs(c, json!({ "valid_from": null, "price": { "kind": "time_of_use", "holidays_as_weekend": false, "bands": bands } })).await;
            let r = as_amy(c, "PUT", "/energy/alerts/meter_silent", json!({ "on": true, "limits": { "minutes": 10 } })).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            let cause = format!("{}/main", id_of(c, "m1"));
            super::alerts::test_quiet(c, HOME, "meter_silent", &cause, t0 + 130 * MINUTE);
        },
        async |c, k, t| {
            if (k < 40 && k % 7 == 3) || k == 170 {
                meter_reading(c, "m1", 1000.0 + 25.0 * k as f64, 300.0, t - 10 * SECOND);
            }
        },
    )
    .await;
    let silent: Vec<Data> = out.iter().map(|v| value(v, "meters_silent")).collect();
    assert!(silent.contains(&Data::Number(1.0)), "the meter turned silent");
    assert_eq!(silent.last(), Some(&Data::Number(0.0)), "and was heard again");
    let prices: std::collections::BTreeSet<String> = out
        .iter()
        .map(|v| format!("{:?}", value(v, "price_now")))
        .collect();
    assert!(prices.len() >= 2, "the price moved at a band's turn: {prices:?}");
    let active: Vec<Data> = out.iter().map(|v| value(v, "active_alerts")).collect();
    let fired = active.iter().position(|d| *d == Data::Number(1.0));
    assert!(
        fired.is_some_and(|k| k >= 130),
        "the alert fired once its quiet ended: {fired:?}"
    );
    assert!(worked < 90, "worked out {worked} times in 180 minutes");
}

/// A home with a usual (its same weekdays of the six weeks before hold
/// hourly rows) and a budget: above usual and the budget are worked out at
/// their 5-minute steps, and every minute alike.
#[tokio::test]
async fn when_due_alike_a_usual_and_a_budget_at_their_steps() {
    let t0 = start_before(20 * MINUTE);
    let (out, worked) = alike(
        t0,
        60,
        async |c| {
            c.module_devices(ZIGBEE, vec![meter("m1")], true);
            let id = id_of(c, "m1");
            home_meter(c, &id);
            tariffs(c, json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } })).await;
            let r = as_amy(c, "PUT", "/energy/budget", json!({ "cost": 30 })).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            let value = lock(&c.model)
                .value_id(&(id, "main".into(), "energy_meter".into(), "imported".into()))
                .0;
            let tz = lock(&c.model).tz_of(HOME).clone();
            let day = tz.local_day(t0);
            let rows: Vec<(i64, f64)> = (1..=6)
                .flat_map(|w| {
                    let midnight = tz.at_day_time(day - 7 * w, 0);
                    (0..24).map(move |h| (midnight + h * HOUR, 400.0 + 10.0 * h as f64))
                })
                .collect();
            c.db.call(move |dbs| {
                for (start, sum) in rows {
                    dbs.stats
                        .execute(
                            "INSERT OR REPLACE INTO stat_hour (d, value_id, start, sum, last, n) VALUES (?2 / 86400000, ?1, ?2, ?3, ?3, 1)",
                            params![value, start, sum],
                        )
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            })
            .await
            .unwrap();
        },
        async |c, k, t| {
            if k % 20 == 2 {
                meter_reading(c, "m1", 5000.0 + 300.0 * k as f64, 900.0, t - 10 * SECOND);
            }
        },
    )
    .await;
    assert!(
        out.iter().any(|v| value(v, "above_usual") != Data::Null),
        "a usual known"
    );
    assert!(
        out.iter().any(|v| value(v, "budget_left") != Data::Null),
        "a budget"
    );
    // Three readings, and the 5-minute steps of the usual and the budget.
    assert!(
        (12..60).contains(&worked),
        "worked out {worked} times in 60 minutes"
    );
}

/// A lamp with an estimate as the home's one energy device: no meter, no
/// capacity fee, so its values come from the estimate alone. On from minute
/// 10 to 40, it counts every minute; off, nothing moves but at the hour.
#[tokio::test]
async fn when_due_alike_an_estimate_alone() {
    let t0 = start_before(25 * MINUTE);
    let (out, worked) = alike(
        t0,
        70,
        async |c| {
            let lamp = proto::Device::new(
                "lamp",
                vec![Identifier::new("zigbee_ieee", "lamp")],
                Availability::Online,
                vec![Part::new("main", vec![PartCapability::new("onoff")])],
            )
            .kind("light")
            .model("Test");
            c.module_devices(ZIGBEE, vec![lamp], true);
            let lamp = id_of(c, "lamp");
            lock(&c.model)
                .devices
                .get_mut(&lamp)
                .unwrap()
                .parts
                .entry("main".into())
                .or_default()
                .estimate = Some(crate::model::Estimate {
                watts: 600.0,
                off_watts: None,
                constant: false,
            });
            tariffs(
                c,
                json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } }),
            )
            .await;
            c.module_readings(
                ZIGBEE,
                vec![proto::Reading::new("lamp", "main", "onoff", "on", Data::Bool(false)).at(t0 - MINUTE)],
            );
        },
        async |c, k, t| {
            if k == 10 || k == 40 {
                c.module_readings(
                    ZIGBEE,
                    vec![
                        proto::Reading::new("lamp", "main", "onoff", "on", Data::Bool(k == 10))
                            .at(t - 5 * SECOND),
                    ],
                );
            }
        },
    )
    .await;
    let today: Vec<Data> = out.iter().map(|v| value(v, "energy_today")).collect();
    let wh = |k: usize| match today[k] {
        Data::Number(x) => x,
        _ => 0.0,
    };
    assert!(
        wh(39) > wh(12),
        "the estimate counted while on: {} then {}",
        wh(12),
        wh(39)
    );
    assert_eq!(today[45], today[69], "off, it stays");
    // The minutes it was on, the hour's turn, the switches: no more.
    assert!(
        (25..45).contains(&worked),
        "worked out {worked} times in 70 minutes"
    );
}

/// A capacity fee's running hour: projected to its end every minute, alike.
#[tokio::test]
async fn when_due_alike_a_capacity_fee() {
    let t0 = start_before(25 * MINUTE);
    let (out, _) = alike(
        t0,
        70,
        async |c| {
            c.module_devices(ZIGBEE, vec![meter("m1")], true);
            let m1 = id_of(c, "m1");
            lock(&c.model)
                .devices
                .get_mut(&m1)
                .unwrap()
                .parts
                .entry("main".into())
                .or_default()
                .energy = Some(super::roles::PartEnergy {
                role: Some(super::roles::Role::Grid),
                ..Default::default()
            });
            tariffs(
                c,
                json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 },
                        "capacity_fee": { "per_kw": 3, "basis": "top3_hours_month" } }),
            )
            .await;
        },
        async |c, k, t| {
            if k % 9 == 1 {
                meter_reading(c, "m1", 2000.0 + 40.0 * k as f64, 2400.0, t - 10 * SECOND);
            }
        },
    )
    .await;
    assert!(
        out.iter().any(|v| value(v, "capacity_projected") != Data::Null),
        "a capacity hour running"
    );
}

/// An alert's quiet ending is a moment of its own: with nothing else due
/// (no energy device, no condition holding), the home is worked out on that
/// moment's minute and at no other.
#[tokio::test]
async fn an_alert_s_quiet_ending_alone_is_due() {
    let h = home().await;
    let c = &h.core;
    device::ensure(c);
    device::test_running(c);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t0 = now_ms() / MINUTE * MINUTE;
    let end = t0 + 30 * MINUTE + 20 * SECOND;
    super::alerts::test_quiet(c, HOME, "meter_silent", "d_gone/main", end);
    let (_, due) = device::tick_with(c, t0, false).await;
    assert_eq!(device::worked_at(c, HOME), Some(t0));
    assert_eq!(due, Some(end), "the quiet's end, nothing else");
    for k in 1..=40 {
        device::tick_with(c, t0 + k * MINUTE, false).await;
        let want = if k < 31 { t0 } else { t0 + 31 * MINUTE };
        assert_eq!(device::worked_at(c, HOME), Some(want), "minute {k}");
    }
}

/// Energy turned off between a home's figures and the rest of its work: no
/// value of them is written over the unknown ones, no alert fires, and
/// nothing of the home is kept.
#[tokio::test]
async fn turned_off_while_its_figures_are_worked_out_nothing_of_them_is_written() {
    let h = home().await;
    let c = &h.core;
    device::ensure(c);
    device::test_running(c);
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    home_meter(c, &id_of(c, "m1"));
    let r = as_amy(
        c,
        "PUT",
        "/energy/alerts/meter_silent",
        json!({ "on": true, "limits": { "minutes": 5 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = now_ms();
    // Heard two hours ago: silent for an hour, past the alert's minutes.
    meter_reading(c, "m1", 1000.0, 300.0, t - 2 * HOUR);
    fn off(core: &Arc<Core>, home: &str) {
        lock(&core.model).energy.set(home, false, 0);
        device::off(core, home);
        super::alerts::off(core, home);
    }
    *lock(&c.energy_device.test_between) = Some(off);
    device::tick_with(c, t, true).await;
    assert!(
        values(c).iter().all(|(_, d)| d.is_null()),
        "unknown: {:?}",
        values(c)
    );
    assert_eq!(device::worked_at(c, HOME), None, "nothing of it kept");
    let fired = lock(&c.notifications)
        .iter()
        .filter(|n| n.body["cause"]["id"] == json!(super::alerts::CAUSE_ID))
        .count();
    assert_eq!(fired, 0, "no alert");
    // On again, the alert fires as it would have.
    lock(&c.model).energy.set(HOME, true, 0);
    device::tick_with(c, t + MINUTE, true).await;
    assert_eq!(value(&values(c), "active_alerts"), Data::Number(1.0));
}

/// A home removed leaves no task sleeping: the tasks end with the last home
/// with energy on. (A calibration stopped by energy turned off:
/// calibrate_tests.rs.)
#[tokio::test]
async fn a_home_removed_ends_the_tasks() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    crate::api::tests::energy_on(c, &flat).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    device::start_task(c);
    assert!(
        device::running(c) && c.energy_live.running(),
        "the flat keeps them running"
    );
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        &format!("/installation/homes/{flat}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(
        until(|| !device::running(c)).await,
        "the Energy device's task ended"
    );
    assert!(
        until(|| !c.energy_live.running()).await,
        "the live state's task ended"
    );
    assert!(
        until(|| !c.energy_forecast.running()).await,
        "the forecast's task ended"
    );
}

/// A device moved to another home touches both homes' figures; a reading in
/// a building that shares its solar touches every home of it.
#[tokio::test]
async fn a_device_moved_touches_both_homes_and_shared_solar_every_flat() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    crate::api::tests::energy_on(c, &flat).await;
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    let m1 = id_of(c, "m1");
    device::ensure(c);
    device::start_task(c);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = now_ms();
    device::tick_with(c, t, true).await;
    let touched = |h: &str| lock(&c.energy_device.homes).get(h).is_some_and(|k| k.touched);
    assert!(!touched(HOME) && !touched(&flat));
    lock(&c.model).devices.get_mut(&m1).unwrap().home = flat.clone();
    device::touch_device(c, &m1);
    assert!(
        touched(HOME) && touched(&flat),
        "the home it left and the one it came into"
    );
    device::tick_with(c, t + MINUTE, true).await;
    assert!(!touched(HOME) && !touched(&flat));
    // Shared solar: a reading of the flat's meter touches every home of the
    // building.
    lock(&c.model).building.on = true;
    for id in [HOME, flat.as_str()] {
        lock(&c.model).building.homes.insert(
            id.to_owned(),
            crate::building::HomeInfo {
                kind: if id == HOME {
                    crate::building::Kind::Common
                } else {
                    crate::building::Kind::Residence
                },
                paused: None,
            },
        );
    }
    device::sharing_changed(c, true);
    device::tick_with(c, t + 2 * MINUTE, true).await;
    meter_reading(c, "m1", 1000.0, 300.0, t + 2 * MINUTE);
    assert!(touched(HOME) && touched(&flat), "every home of the building");
}

/// A value that waits for its 10 s is answered apart from the moments due
/// by time, to the millisecond, for the loop to write it then rather than on
/// the next minute.
#[tokio::test]
async fn a_value_that_waits_is_due_at_its_moment_not_on_the_minute() {
    let h = home().await;
    let c = &h.core;
    device::ensure(c);
    device::test_running(c);
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    home_meter(c, &id_of(c, "m1"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = now_ms() / MINUTE * MINUTE;
    meter_reading(c, "m1", 1000.0, 300.0, t - 50 * MINUTE);
    meter_reading(c, "m1", 1100.0, 300.0, t - 10 * SECOND);
    device::tick_with(c, t, true).await;
    // Today's energy moves by 15 % within 10 s of its write.
    meter_reading(c, "m1", 1115.0, 3000.0, t + 4 * SECOND);
    let (held, _) = device::tick_with(c, t + 5 * SECOND, true).await;
    assert_eq!(held, Some(t + 10 * SECOND), "it waits");
    // Not due otherwise: the home is skipped, and its moment comes apart.
    let (held, due) = device::tick_with(c, t + 6 * SECOND, false).await;
    assert_eq!(held, Some(t + 10 * SECOND), "at its moment, not rounded");
    assert!(due.is_none_or(|d| d > t + 10 * SECOND), "{due:?}");
}

/// In a building that shares its solar, a reading of the common areas'
/// meter touches every flat with energy on, though the common areas have
/// energy off.
#[tokio::test]
async fn a_reading_in_a_sharing_building_touches_its_flats_whatever_its_home_s_switch() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    crate::api::tests::energy_on(c, &flat).await;
    c.module_devices(ZIGBEE, vec![meter("roof")], true);
    device::ensure(c);
    device::test_running(c);
    lock(&c.model).building.on = true;
    for (id, kind) in [
        (HOME, crate::building::Kind::Common),
        (flat.as_str(), crate::building::Kind::Residence),
    ] {
        lock(&c.model)
            .building
            .homes
            .insert(id.to_owned(), crate::building::HomeInfo { kind, paused: None });
    }
    // The common areas with energy off.
    lock(&c.model).energy.set(HOME, false, 0);
    device::sharing_changed(c, true);
    // The changes above reach the task first.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = now_ms();
    device::tick_with(c, t, true).await;
    let touched = |h: &str| lock(&c.energy_device.homes).get(h).is_some_and(|k| k.touched);
    assert!(!touched(&flat));
    meter_reading(c, "roof", 1000.0, 300.0, t);
    assert!(
        touched(&flat),
        "the flat, whose cost reads the common areas' meter"
    );
    assert!(!touched(HOME), "not the common areas, with energy off");
}

/// A price device removed touches every home: every home's price may have
/// named it, and once it is gone nothing says it gave one but what the task
/// kept.
#[tokio::test]
async fn a_price_device_removed_touches_every_home() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    crate::api::tests::energy_on(c, &flat).await;
    let prices = proto::Device::new(
        "prices",
        vec![Identifier::new("zigbee_ieee", "prices")],
        Availability::Online,
        vec![Part::new(
            "now",
            vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
        )],
    )
    .kind("power_grid")
    .model("Test");
    c.module_devices(ZIGBEE, vec![prices], true);
    let id = id_of(c, "prices");
    device::ensure(c);
    device::start_task(c);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = now_ms();
    device::tick_with(c, t, true).await;
    let touched = |h: &str| lock(&c.energy_device.homes).get(h).is_some_and(|k| k.touched);
    assert!(!touched(HOME) && !touched(&flat));
    // Gone from the model, as a removal leaves it, then its change heard.
    lock(&c.model).devices.remove(&id);
    device::touch_device(c, &id);
    assert!(touched(HOME) && touched(&flat), "every home");
}

/// The task itself, on tokio's paused clock with a wall clock that follows
/// it (`device::test_wall`): it works at once when it starts, then nothing
/// while nothing changes; a touch is worked out on the next minute; a home
/// that moves by time alone is worked out on each minute; after the clock is
/// set back past its last work it is worked out within a minute, not frozen
/// until the clock catches up; after the clock is set forward past the hour
/// it is worked out within a minute. Time moves only by `advance`: the test
/// spins (a yield and a millisecond of real time) while the task waits for
/// the database, so tokio never moves the clock by itself.
#[tokio::test(start_paused = true)]
async fn the_task_works_at_once_on_the_minute_and_within_a_minute_of_a_clock_set_anew() {
    let h = home().await;
    let c = &h.core;
    let lamp = proto::Device::new(
        "lamp",
        vec![Identifier::new("zigbee_ieee", "lamp")],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("onoff")])],
    )
    .kind("light")
    .model("Test");
    c.module_devices(ZIGBEE, vec![lamp], true);
    let lamp = id_of(c, "lamp");
    device::ensure(c);
    let w0 = (now_ms() / HOUR - 3) * HOUR + 20 * SECOND;
    device::test_wall(c, w0);
    let worked = || device::worked_at(c, HOME);
    let spin = async |f: &dyn Fn() -> bool| {
        for _ in 0..5000 {
            if f() {
                return true;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        f()
    };
    // Lets the task reach its sleep.
    let settle = async || {
        for _ in 0..50 {
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let advance = async |d: Duration| {
        tokio::time::advance(d).await;
        settle().await;
    };
    device::start_task(c);
    // At once.
    assert!(spin(&|| worked() == Some(w0)).await, "{:?}", worked());
    settle().await;
    // Nothing changes: no work, the lamp being no energy device yet.
    for _ in 0..10 {
        advance(Duration::from_secs(60)).await;
    }
    assert_eq!(worked(), Some(w0), "no periodic work");
    // A touch: on the next minute, not before.
    let w = w0 + 10 * MINUTE;
    device::touch_home(c, HOME);
    settle().await;
    assert_eq!(worked(), Some(w0), "not at once");
    let at = (w / MINUTE + 1) * MINUTE;
    advance(Duration::from_millis((at - w) as u64)).await;
    assert!(spin(&|| worked() == Some(at)).await, "{:?} for {at}", worked());
    // A constant estimate: the lamp counts by time alone, each minute.
    lock(&c.model)
        .devices
        .get_mut(&lamp)
        .unwrap()
        .parts
        .entry("main".into())
        .or_default()
        .estimate = Some(crate::model::Estimate {
        watts: 600.0,
        off_watts: None,
        constant: true,
    });
    device::touch_home(c, HOME);
    settle().await;
    advance(Duration::from_secs(60)).await;
    assert!(spin(&|| worked() == Some(at + MINUTE)).await, "{:?}", worked());
    settle().await;
    advance(Duration::from_secs(60)).await;
    assert!(
        spin(&|| worked() == Some(at + 2 * MINUTE)).await,
        "{:?}",
        worked()
    );
    settle().await;
    // The clock set back an hour past its last work: within a minute.
    let back = at + 2 * MINUTE - HOUR;
    device::test_wall(c, back);
    advance(Duration::from_secs(60)).await;
    assert!(
        spin(&|| worked().is_some_and(|t| t < back + MINUTE + SECOND)).await,
        "{:?} after the clock went back to {back}",
        worked()
    );
    settle().await;
    // Off, and no longer by time alone, but an energy device, so the hour's
    // turn is due; the clock set forward three hours, past several turns:
    // worked out within a minute, not after the hour the old clock waited.
    lock(&c.model)
        .devices
        .get_mut(&lamp)
        .unwrap()
        .parts
        .get_mut("main")
        .unwrap()
        .estimate = Some(crate::model::Estimate {
        watts: 600.0,
        off_watts: None,
        constant: false,
    });
    c.module_readings(
        ZIGBEE,
        vec![proto::Reading::new("lamp", "main", "onoff", "on", Data::Bool(false)).at(back)],
    );
    device::touch_home(c, HOME);
    settle().await;
    advance(Duration::from_secs(60)).await;
    let quiet = worked().unwrap();
    settle().await;
    let ahead = quiet + 3 * HOUR;
    device::test_wall(c, ahead);
    advance(Duration::from_secs(60)).await;
    assert!(
        spin(&|| worked().is_some_and(|t| t >= ahead)).await,
        "{:?} after {ahead}",
        worked()
    );
}
