//! The live topic `energy`: a reading reaches a holder at once and ten in a
//! second send once more with the last; a role part silent for 60 s is stale
//! with its last value, and that is sent; the home from the balance, from a
//! home part, or not at all; `unknown_w` below zero; an estimated lamp as
//! `GET /energy` counts it, and `invert`; who sees what; a home with no grid
//! part and the parts found, not used; the roles as `GET /energy` counts them;
//! `today` every 5 minutes only while held, from `GET /energy`'s own
//! figures; water's runs, flows and minutes, and gas's flow; the topic
//! through the event connection; and the grid's low-carbon share with the
//! grid, sent when a reading moves it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{HOUR, format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};
use tokio::sync::broadcast;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::*;
use crate::api::tests::{As, call, events, home, next_json, person, session, settle};
use crate::events::Event;
use crate::model::{Place, Right, Rights};

const MODULE: &str = "zigbee";
const HOME: &str = "p_home";

fn caps(list: &[&str]) -> Vec<PartCapability> {
    list.iter().map(|c| PartCapability::new(c)).collect()
}

fn device(id: &str, kind: &str, parts: Vec<(&str, Vec<PartCapability>)>) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts.into_iter().map(|(p, c)| Part::new(p, c)).collect(),
    )
    .kind(kind)
    .model("Test")
}

/// A smart meter as the P1 module gives it: the grid part and its phases.
fn meter(id: &str) -> proto::Device {
    device(
        id,
        "power_meter",
        vec![
            ("grid", caps(&["energy_meter", "power_measurement"])),
            ("l1", caps(&["power_measurement"])),
            ("l2", caps(&["power_measurement"])),
            ("l3", caps(&["power_measurement"])),
        ],
    )
}

fn plug(id: &str) -> proto::Device {
    device(
        id,
        "plug",
        vec![("main", caps(&["onoff", "power_measurement", "energy_meter"]))],
    )
}

fn one(id: &str, kind: &str, list: &[&str]) -> proto::Device {
    device(id, kind, vec![("main", caps(list))])
}

fn read(mdev: &str, part: &str, cap: &str, value: &str, data: Data) -> Reading {
    Reading::new(mdev, part, cap, value, data)
        .at(now_ms())
        .quality(Quality::Fresh)
}

/// A reading of a part's power now.
fn power(c: &Arc<Core>, mdev: &str, part: &str, w: f64) {
    c.module_readings(
        MODULE,
        vec![read(mdev, part, "power_measurement", "power", Data::Number(w))],
    );
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// A test's role for a device's part, and the home built again with it.
fn role(c: &Arc<Core>, mdev: &str, part: &str, role: Role, invert: bool) {
    let id = id_of(c, mdev);
    c.energy_live.test_role(
        &id,
        part,
        Counting {
            role: Some(role),
            asked: None,
            invert,
            top: true,
        },
    );
    devices_changed(c, Some(&id));
}

fn asker(person: &str, rights: Rights) -> Principal {
    Principal {
        person: person.into(),
        read_all: rights.is_admin(),
        rights,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: HOME.into(),
        installation: Right::None,
        building: false,
    }
}

fn admin() -> Principal {
    asker("u_admin", Rights::administrator())
}

/// Someone who may see the room `p_roof` alone.
fn roofer() -> Principal {
    asker(
        "u_roofer",
        Rights {
            places: [("p_roof".to_owned(), Right::See)].into(),
            ..Rights::default()
        },
    )
}

/// A person of the home as a connection of theirs has them.
fn principal(c: &Core, person: &str) -> Principal {
    let rights = lock(&c.model)
        .people
        .get(person)
        .map(|p| p.rights.clone())
        .unwrap_or_default();
    asker(person, rights)
}

/// A room of the test home, kept as `home.db` keeps it too, so that a
/// device in it is saved.
async fn place(c: &Arc<Core>, id: &str) {
    let room = id.to_owned();
    c.db.call(move |dbs| {
        dbs.home
            .execute(
                "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?1, 'room', ?2, 0)",
                rusqlite::params![room, HOME],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: "room".into(),
            parent: Some(HOME.into()),
            order: 0,
            icon: None,
            home: HOME.into(),
        },
    );
}

fn put(c: &Core, mdev: &str, place: &str) {
    let id = id_of(c, mdev);
    lock(&c.model).devices.get_mut(&id).unwrap().place = Some(place.into());
}

/// The topic as `p` gets it, as the contract has it (`EnergyLive`).
fn live(c: &Arc<Core>, p: &Principal) -> Json {
    let v = state(c, p);
    fits(&v);
    v
}

fn fits(v: &Json) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    crate::energy::tests::conforms(
        &root["components"]["schemas"]["EnergyLive"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// The home's changes sent on the bus since the last look.
fn sent(rx: &mut broadcast::Receiver<Arc<Event>>) -> usize {
    let mut n = 0;
    while let Ok(ev) = rx.try_recv() {
        n += usize::from(matches!(&ev.topic, Topic::Energy { home } if home == HOME));
    }
    n
}

fn devices_of(v: &Json) -> Vec<(String, f64)> {
    v["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["device"].as_str().unwrap().to_owned(), d["w"].as_f64().unwrap()))
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// A reading of the grid reaches a connection that holds the topic at once
/// when nothing went out in the second before; ten readings in the next
/// second send once in that second, at its first, and once more at its end
/// with the last value; nothing after.
#[tokio::test(start_paused = true)]
async fn a_grid_reading_goes_at_once_and_ten_in_a_second_once_more_with_the_last() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![meter("p1")], true);
    role(c, "p1", "grid", Role::Grid, false);
    c.energy_live.test_work(quick_today);
    settle().await;
    let a = admin();
    let mut rx = c.bus.subscribe();
    let mut conn = Conn::default();
    conn.sub(c, &a, &state(c, &a));
    // What a connection sends for each change it hears of.
    let frames = |rx: &mut broadcast::Receiver<Arc<Event>>, conn: &mut Conn| {
        let n = sent(rx);
        (0..n)
            .filter_map(|_| conn.changed(c, &a, HOME))
            .collect::<Vec<_>>()
    };
    // Its first `today`, then a quiet second.
    settle().await;
    tokio::time::advance(Duration::from_secs(2)).await;
    settle().await;
    frames(&mut rx, &mut conn);

    power(c, "p1", "grid", 400.0);
    let f = frames(&mut rx, &mut conn);
    assert_eq!(f.len(), 1, "at once");
    assert_eq!(
        f[0]["data"]["grid"],
        json!({ "w": 400.0, "low_carbon": null }),
        "{}",
        f[0]
    );
    fits(&f[0]["data"]);

    tokio::time::advance(Duration::from_secs(1)).await;
    let first = Instant::now();
    for i in 0..10 {
        power(c, "p1", "grid", 500.0 + f64::from(i));
        settle().await;
        let f = frames(&mut rx, &mut conn);
        assert_eq!(
            f.len(),
            usize::from(i == 0),
            "reading {i} at {:?}",
            first.elapsed()
        );
        tokio::time::advance(Duration::from_millis(90)).await;
    }
    settle().await;
    assert!(
        frames(&mut rx, &mut conn).is_empty(),
        "nothing more in that second"
    );
    // The end of the second since the first: once, with the last.
    tokio::time::advance(first + SEND_EVERY - Instant::now()).await;
    settle().await;
    let f = frames(&mut rx, &mut conn);
    assert_eq!(f.len(), 1, "once at the end of the second");
    assert_eq!(f[0]["data"]["grid"]["w"], 509.0, "{}", f[0]);
    tokio::time::advance(Duration::from_secs(5)).await;
    settle().await;
    assert!(frames(&mut rx, &mut conn).is_empty());
}

/// A role part and a measured device that no reading reached for 60 s turn
/// stale and keep their last values, and that change is sent: not at 59 s,
/// at 60 s, by the task's timer. A reading brings them back at once.
#[tokio::test(start_paused = true)]
async fn a_role_part_silent_for_60_s_is_stale_with_its_last_value_and_that_is_sent() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![meter("p1"), plug("fridge")], true);
    role(c, "p1", "grid", Role::Grid, false);
    settle().await;
    let a = admin();
    tokio::time::advance(Duration::from_secs(2)).await;
    let mut rx = c.bus.subscribe();
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(300.0)),
            read(
                "fridge",
                "main",
                "power_measurement",
                "power",
                Data::Number(120.0),
            ),
        ],
    );
    let t0 = Instant::now();
    assert_eq!(sent(&mut rx), 1);
    let v = live(c, &a);
    assert_eq!(v["grid"], json!({ "w": 300.0, "low_carbon": null }), "{v}");
    assert_eq!(v["devices"][0]["stale"], Json::Null, "{v}");

    tokio::time::advance(Duration::from_secs(59)).await;
    settle().await;
    assert_eq!(sent(&mut rx), 0, "not before 60 s");
    assert_eq!(live(c, &a)["grid"], json!({ "w": 300.0, "low_carbon": null }));
    tokio::time::advance(t0 + STALE_AFTER - Instant::now()).await;
    settle().await;
    assert_eq!(sent(&mut rx), 1, "sent as it turns stale");
    let v = live(c, &a);
    assert_eq!(
        v["grid"],
        json!({ "w": 300.0, "stale": true, "low_carbon": null }),
        "{v}"
    );
    assert_eq!(v["devices"][0]["w"], 120.0, "{v}");
    assert_eq!(v["devices"][0]["stale"], true, "{v}");
    assert_eq!(v["home"]["w"], 300.0, "{v}");

    tokio::time::advance(SEND_EVERY).await;
    power(c, "p1", "grid", 310.0);
    assert_eq!(sent(&mut rx), 1, "back at once");
    let v = live(c, &a);
    assert_eq!(v["grid"], json!({ "w": 310.0, "low_carbon": null }), "{v}");
    assert_eq!(v["devices"][0]["stale"], true, "the fridge is still silent");
}

/// The home's use: with a grid, the balance (drawn + produced + discharged
/// − returned − charged); with a home part and no grid, that meter's; with
/// neither, none, and no `unknown_w`. The home's streams are signed from the
/// home's side: the battery above zero while it discharges into the home.
#[tokio::test]
async fn the_home_from_the_balance_from_a_home_part_or_none() {
    let a = admin();
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![
                meter("p1"),
                one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
                one("store", "home_battery", &["energy_storage", "power_measurement"]),
            ],
            true,
        );
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "sun", "main", Role::Solar, false);
        role(c, "store", "main", Role::Battery, false);
        c.module_readings(
            MODULE,
            vec![
                read("p1", "grid", "power_measurement", "power", Data::Number(-1000.0)),
                read("sun", "main", "power_measurement", "power", Data::Number(-3000.0)),
                read("store", "main", "power_measurement", "power", Data::Number(500.0)),
                read("store", "main", "energy_storage", "level", Data::Number(64.0)),
            ],
        );
        let v = live(c, &a);
        assert_eq!(v["grid"], json!({ "w": -1000.0, "low_carbon": null }), "{v}");
        assert_eq!(v["solar"], json!({ "w": 3000.0 }), "{v}");
        assert_eq!(
            v["battery"],
            json!({ "w": -500.0, "level": 64.0 }),
            "charging: {v}"
        );
        // −1000 returned + 3000 produced − 500 charged, all of it the sun's.
        assert_eq!(v["home"]["w"], 1500.0, "{v}");
        assert_eq!(
            v["home"]["from"],
            json!({ "grid": 0.0, "sun": 1500.0, "battery": 0.0, "car": 0.0 }),
            "{v}"
        );
        assert_eq!(v["unknown_w"], 1500.0, "{v}");
        let s = snapshot(c, HOME);
        assert_eq!(s.home, Some(1500.0));
        assert_eq!(s.level, Some(64.0));
        // Discharging 800 W into the home: + 800.
        power(c, "store", "main", -800.0);
        let v = live(c, &a);
        assert_eq!(
            v["battery"],
            json!({ "w": 800.0, "level": 64.0 }),
            "discharging: {v}"
        );
        assert_eq!(v["home"]["w"], 2800.0, "{v}");
        assert_eq!(
            v["home"]["from"],
            json!({ "grid": 0.0, "sun": 2000.0, "battery": 800.0, "car": 0.0 }),
            "{v}"
        );
        assert_eq!(v["unknown_w"], 2800.0, "{v}");
        // With a grid part, the sun is the grid's to give: not to someone
        // who may see the inverter alone.
        place(c, "p_roof").await;
        put(c, "sun", "p_roof");
        let v = live(c, &roofer());
        for k in ["grid", "solar", "battery", "home", "unknown_w"] {
            assert_eq!(v[k], Json::Null, "{k}: {v}");
        }
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![
                one("house", "power_meter", &["power_measurement", "energy_meter"]),
                one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
                plug("fridge"),
            ],
            true,
        );
        role(c, "house", "main", Role::Home, false);
        role(c, "sun", "main", Role::Solar, false);
        power(c, "house", "main", 800.0);
        power(c, "sun", "main", -400.0);
        power(c, "fridge", "main", 100.0);
        let v = live(c, &a);
        assert_eq!(v["grid"], Json::Null, "{v}");
        assert_eq!(v["home"], json!({ "w": 800.0 }), "{v}");
        assert_eq!(v["unknown_w"], 700.0, "{v}");
        assert_eq!(v["solar"], json!({ "w": 400.0 }), "{v}");
        // With no grid part, the sun goes to whoever may see the inverter,
        // the home to whoever may see the home part.
        place(c, "p_roof").await;
        put(c, "sun", "p_roof");
        let v = live(c, &roofer());
        assert_eq!(v["solar"], json!({ "w": 400.0 }), "{v}");
        assert_eq!(v["home"], Json::Null, "{v}");
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![plug("fridge")], true);
        power(c, "fridge", "main", 100.0);
        let v = live(c, &a);
        assert_eq!(v["home"], Json::Null, "{v}");
        assert_eq!(v["unknown_w"], Json::Null, "{v}");
        assert_eq!(v["measured_w"], 100.0, "{v}");
        assert_eq!(devices_of(&v), vec![(id_of(c, "fridge"), 100.0)]);
    }
}

/// When the parts draw more than the home, what is not known is below
/// zero, never clamped.
#[tokio::test]
async fn unknown_is_below_zero_when_the_parts_draw_more_than_the_home() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![meter("p1"), plug("heater")], true);
    role(c, "p1", "grid", Role::Grid, false);
    power(c, "p1", "grid", 100.0);
    power(c, "heater", "main", 300.0);
    let v = live(c, &admin());
    assert_eq!(v["home"]["w"], 100.0, "{v}");
    assert_eq!(v["measured_w"], 300.0, "{v}");
    assert_eq!(v["unknown_w"], -200.0, "{v}");
}

/// A lamp with an estimate of 10 W on at half its level draws 5 W now, as
/// `GET /energy` counts its hour on (5 Wh); a television with power while
/// off draws that while off. An inverted part's power is turned around when
/// read, never in what is stored.
#[tokio::test]
async fn an_estimate_counts_as_get_energy_counts_it_and_invert_turns_a_part_around() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            one("lamp", "light", &["onoff", "level"]),
            one("tv", "tv", &["onoff"]),
            meter("p1"),
        ],
        true,
    );
    let (lamp, tv) = (id_of(c, "lamp"), id_of(c, "tv"));
    for (d, e) in [
        (&lamp, json!({ "watts": 10 })),
        (&tv, json!({ "watts": 80, "off_watts": 0.5 })),
    ] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/devices/{d}"),
            Some(json!({ "parts": { "main": { "estimate": e } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    settle().await;
    let on_at = now_ms() - HOUR;
    c.module_readings(
        MODULE,
        vec![
            Reading::new("lamp", "main", "onoff", "on", Data::Bool(true))
                .at(on_at)
                .quality(Quality::Fresh),
            Reading::new("lamp", "main", "level", "level", Data::Number(50.0))
                .at(on_at)
                .quality(Quality::Fresh),
            read("tv", "main", "onoff", "on", Data::Bool(false)),
        ],
    );
    let a = admin();
    let v = live(c, &a);
    let lamp_now = v["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == json!(lamp))
        .cloned()
        .unwrap();
    assert_eq!(
        lamp_now,
        json!({ "device": lamp, "part": "main", "w": 5.0, "estimated": true })
    );
    assert_eq!(
        devices_of(&v),
        vec![(lamp.clone(), 5.0), (tv.clone(), 0.5)],
        "{v}"
    );
    assert_eq!(v["estimated_w"], 5.5, "{v}");
    assert_eq!(v["measured_w"], 0.0, "{v}");
    // The hour it has been on, as `GET /energy` counts it.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/energy?device={lamp}&from={}&to={}",
            format_rfc3339(on_at),
            format_rfc3339(now_ms())
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let wh = r.json["parts"][0]["wh"].as_f64().unwrap();
    assert!((wh - 5.0).abs() < 0.05, "an hour at 5 W: {}", r.json);

    role(c, "p1", "grid", Role::Grid, true);
    power(c, "p1", "grid", 300.0);
    let v = live(c, &a);
    assert_eq!(v["grid"], json!({ "w": -300.0, "low_carbon": null }), "{v}");
    let p1 = id_of(c, "p1");
    let stored = lock(&c.model).values[&(p1, "grid".into(), "power_measurement".into(), "power".into())]
        .data
        .clone();
    assert_eq!(stored, Data::Number(300.0), "what is stored is as read");
}

/// `today` as a test works it out, so that who sees what shows without
/// `GET /energy`.
fn fixed_today(_: Arc<Core>, _: String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>> {
    Box::pin(async {
        Some(Today {
            drawn_wh: Some(1200.0),
            returned_wh: Some(0.0),
            home_wh: Some(1200.0),
            cost: Some(0.3),
            currency: Some("EUR".into()),
            at: now_ms(),
            ..Today::default()
        })
    })
}

/// Who sees what: someone who may not see the grid part gets no grid, home,
/// `unknown_w` or home figures of `today`, and only their own parts in the
/// totals; a device in a room given to one person who lives in the home is
/// counted for a sibling but not named, and named to that person and an
/// administrator; the questions go only to someone who may configure.
#[tokio::test]
async fn who_sees_what() {
    let h = home().await;
    let c = &h.core;
    for p in ["p_utility", "p_kitchen", "p_mia"] {
        place(c, p).await;
    }
    c.module_devices(
        MODULE,
        vec![
            meter("p1"),
            plug("kettle"),
            plug("console"),
            one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
        ],
        true,
    );
    put(c, "p1", "p_utility");
    put(c, "sun", "p_utility");
    put(c, "kettle", "p_kitchen");
    put(c, "console", "p_mia");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    let kim = person(
        c,
        "kim",
        Rights {
            places: [("p_kitchen".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    crate::groups::settle(c).await.unwrap();
    assert!(crate::presence::lives_here(&lock(&c.model), HOME, &mia));
    // Kim is a guest: the kitchen is shared with her, not her own room.
    {
        let mut m = lock(&c.model);
        let scope = crate::groups::scope(&m, HOME);
        let guests = m
            .groups
            .in_scope(&scope)
            .into_iter()
            .find(|g| g.preset == Some(crate::groups::Preset::Guests))
            .map(|g| g.id.clone())
            .unwrap();
        m.groups.set(&scope, &kim, &[guests]);
        crate::groups::apply(&mut m);
        assert!(!crate::presence::lives_here(&m, HOME, &kim));
    }
    // The grid part, through the API.
    let p1 = id_of(c, "p1");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{p1}"),
        Some(json!({ "parts": { "grid": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    settle().await;
    c.energy_live.test_work(fixed_today);
    let _held = hold(c, HOME);
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(2500.0)),
            read(
                "kettle",
                "main",
                "power_measurement",
                "power",
                Data::Number(2000.0),
            ),
            read(
                "console",
                "main",
                "power_measurement",
                "power",
                Data::Number(50.0),
            ),
            read("sun", "main", "power_measurement", "power", Data::Number(-10.0)),
        ],
    );
    for _ in 0..100 {
        if live(c, &admin()).get("today").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (kettle, console) = (id_of(c, "kettle"), id_of(c, "console"));

    let v = live(c, &principal(c, &amy));
    assert_eq!(v["grid"], json!({ "w": 2500.0, "low_carbon": null }), "{v}");
    // A grid and nothing produced, charged or discharged: all from the grid.
    assert_eq!(
        v["home"],
        json!({ "w": 2500.0, "from": { "grid": 2500.0, "sun": 0.0, "battery": 0.0, "car": 0.0 } }),
        "{v}"
    );
    assert_eq!(v["unknown_w"], 450.0, "{v}");
    assert_eq!(
        devices_of(&v),
        vec![(kettle.clone(), 2000.0), (console.clone(), 50.0)]
    );
    assert_eq!(v["questions"], 1, "the solar inverter waits: {v}");
    assert_eq!(v["today"]["drawn_wh"], 1200.0, "{v}");
    assert_eq!(v["today"]["cost"], 0.3, "{v}");

    // Leo may see the meter and Mia's console, which counts but is not named.
    let v = live(c, &principal(c, &leo));
    assert_eq!(v["grid"], json!({ "w": 2500.0, "low_carbon": null }), "{v}");
    assert_eq!(devices_of(&v), vec![(kettle.clone(), 2000.0)], "{v}");
    assert_eq!(v["measured_w"], 2050.0, "{v}");
    assert_eq!(v["unknown_w"], 450.0, "{v}");
    assert_eq!(
        v["questions"],
        Json::Null,
        "not for someone who may not configure: {v}"
    );
    assert_eq!(v["today"]["home_wh"], 1200.0, "{v}");

    let v = live(c, &principal(c, &mia));
    assert_eq!(
        devices_of(&v),
        vec![(kettle.clone(), 2000.0), (console.clone(), 50.0)]
    );

    // Kim sees the kitchen alone: not the grid part.
    let v = live(c, &principal(c, &kim));
    for k in ["grid", "home", "unknown_w", "solar", "phases", "questions"] {
        assert_eq!(v[k], Json::Null, "{k}: {v}");
    }
    assert_eq!(devices_of(&v), vec![(kettle.clone(), 2000.0)]);
    assert_eq!(v["measured_w"], 2000.0, "{v}");
    let today = v["today"].as_object().unwrap();
    assert_eq!(today.keys().collect::<Vec<_>>(), vec!["at"], "{v}");
}

/// A home with no grid part has no grid node, nor a home; a part found and
/// not used (a meter waiting for its question, a solar inverter) counts
/// nowhere, and a meter's phases never count apart.
#[tokio::test]
async fn no_grid_node_without_a_grid_part_and_a_part_found_not_used_counts_nowhere() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            meter("p1"),
            one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
            plug("fridge"),
        ],
        true,
    );
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(500.0)),
            read("p1", "l1", "power_measurement", "power", Data::Number(200.0)),
            read("sun", "main", "power_measurement", "power", Data::Number(-2000.0)),
            read("fridge", "main", "power_measurement", "power", Data::Number(90.0)),
        ],
    );
    let v = live(c, &admin());
    for k in ["grid", "solar", "home", "unknown_w", "phases"] {
        assert_eq!(v[k], Json::Null, "{k}: {v}");
    }
    assert_eq!(devices_of(&v), vec![(id_of(c, "fridge"), 90.0)]);
    assert_eq!(v["measured_w"], 90.0, "{v}");
    assert_eq!(v["questions"], 2, "the meter's grid part and the inverter: {v}");
    let s = snapshot(c, HOME);
    let waiting: Vec<_> = s
        .parts
        .iter()
        .filter(|p| p.asked.is_some())
        .map(|p| p.part.as_str())
        .collect();
    assert_eq!(waiting.len(), 2, "{s:?}");
    assert!(s.parts.iter().all(|p| !p.part.starts_with('l')), "{s:?}");
}

/// The roles as `GET /energy` counts them (energy/roles.rs): the grid role
/// set through the API, and each part's default: a plug, a lamp with an
/// estimate and a meter in a home with a grid part are consumers; a meter
/// while the home has none, a solar inverter, a battery and a charger wait;
/// a part that counts no electricity counts nowhere. With the grid part, its
/// meter's phases are the grid's.
#[tokio::test]
async fn the_roles_until_the_roles_are_in() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let charger = device(
        "car",
        "ev_charger",
        vec![(
            "main",
            vec![PartCapability::new("ev_charger").with_values(&["power", "energy"])],
        )],
    );
    c.module_devices(
        MODULE,
        vec![
            meter("p1"),
            meter("sub"),
            plug("fridge"),
            one("lamp", "light", &["onoff", "level"]),
            one("dark", "light", &["onoff"]),
            one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
            one("store", "home_battery", &["energy_storage", "power_measurement"]),
            one("air", "sensor", &["temperature_measurement"]),
            charger,
        ],
        true,
    );
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{}", id_of(c, "lamp")),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 9 } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    settle().await;
    let of = |c: &Arc<Core>| {
        snapshot(c, HOME)
            .parts
            .into_iter()
            .map(|p| {
                let how = (p.role, waiting(&p));
                (
                    (lock(&c.model).devices[&p.device].module_device.clone(), p.part),
                    how,
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let key = |d: &str, p: &str| (d.to_owned(), p.to_owned());
    let consumer = (Some(Role::Consumer), false);
    let waits = (None, true);
    let before = of(c);
    assert_eq!(before.get(&key("p1", "grid")), Some(&waits), "{before:?}");
    assert_eq!(before.get(&key("sub", "grid")), Some(&waits));
    assert_eq!(before.get(&key("fridge", "main")), Some(&consumer));
    assert_eq!(before.get(&key("lamp", "main")), Some(&consumer));
    assert_eq!(before.get(&key("sun", "main")), Some(&waits));
    assert_eq!(before.get(&key("store", "main")), Some(&waits));
    assert_eq!(
        before.get(&key("car", "main")),
        Some(&waits),
        "a charger waits for its question, as GET /energy asks it"
    );
    for (d, p) in [("dark", "main"), ("air", "main"), ("p1", "l1"), ("sub", "l2")] {
        assert_eq!(before.get(&key(d, p)), None, "{d} {p} counts nowhere");
    }

    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{}", id_of(c, "p1")),
        Some(json!({ "parts": { "grid": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    settle().await;
    let after = of(c);
    assert_eq!(
        after.get(&key("p1", "grid")),
        Some(&(Some(Role::Grid), false)),
        "{after:?}"
    );
    assert_eq!(
        after.get(&key("sub", "grid")),
        Some(&consumer),
        "a meter beside the grid"
    );
    assert_eq!(after.get(&key("p1", "l1")), Some(&(None, false)), "a phase");
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(900.0)),
            read("p1", "l1", "power_measurement", "power", Data::Number(600.0)),
            read("p1", "l1", "power_measurement", "voltage", Data::Number(231.0)),
            read("p1", "l1", "power_measurement", "current", Data::Number(2.6)),
            read("p1", "l2", "power_measurement", "power", Data::Number(300.0)),
            read("sub", "grid", "power_measurement", "power", Data::Number(40.0)),
            read("sub", "l1", "power_measurement", "power", Data::Number(40.0)),
        ],
    );
    let v = live(c, &admin());
    assert_eq!(v["grid"], json!({ "w": 900.0, "low_carbon": null }), "{v}");
    assert_eq!(
        v["phases"],
        json!([{ "phase": 1, "w": 600.0, "a": 2.6, "v": 231.0 }, { "phase": 2, "w": 300.0 }]),
        "{v}"
    );
    assert_eq!(v["measured_w"], 40.0, "the sub-meter once, not its phase: {v}");
    assert_eq!(
        v["questions"], 3,
        "the inverter, the battery and the charger: {v}"
    );
}

/// The questions are one per device and role asked, however many of its
/// parts each covers; a part that measures power only beside its device's
/// meter is that meter's phase, never asked and counted nowhere.
#[tokio::test]
async fn questions_are_one_per_device_and_role_and_a_meters_phase_counts_nowhere() {
    let h = home().await;
    let c = &h.core;
    // A hybrid inverter: two strings and a battery, one question each role.
    let hybrid = device(
        "hyb",
        "solar_inverter",
        vec![
            ("pv1", caps(&["power_measurement", "energy_meter"])),
            ("pv2", caps(&["power_measurement", "energy_meter"])),
            (
                "bat",
                caps(&["energy_storage", "power_measurement", "energy_meter"]),
            ),
        ],
    );
    // A relay that measures power beside its device's own meter.
    let duo = device(
        "duo",
        "plug",
        vec![
            ("total", caps(&["energy_meter"])),
            ("relay", caps(&["onoff", "power_measurement"])),
        ],
    );
    c.module_devices(MODULE, vec![meter("p1"), hybrid, duo], true);
    power(c, "duo", "relay", 25.0);
    let v = live(c, &admin());
    assert_eq!(
        v["questions"], 3,
        "the meter's grid, the hybrid's solar and its battery: {v}"
    );
    assert_eq!(snapshot(c, HOME).questions, 3);
    assert_eq!(v["measured_w"], 0.0, "{v}");
    assert_eq!(devices_of(&v), Vec::<(String, f64)>::new(), "{v}");
    let duo = id_of(c, "duo");
    let parts: Vec<String> = snapshot(c, HOME)
        .parts
        .into_iter()
        .filter(|p| p.device == duo)
        .map(|p| p.part)
        .collect();
    assert_eq!(parts, ["total"], "the relay counts nowhere");
}

/// Whether a part waits for its role's question.
fn waiting(p: &PartNow) -> bool {
    p.asked.is_some()
}

/// `today` with every figure of the balance.
fn balance_today(_: Arc<Core>, _: String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>> {
    Box::pin(async {
        Some(Today {
            drawn_wh: Some(1200.0),
            returned_wh: Some(300.0),
            produced_wh: Some(2500.0),
            charged_wh: Some(400.0),
            discharged_wh: Some(200.0),
            home_wh: Some(3000.0),
            cost: Some(0.5),
            currency: Some("EUR".into()),
            at: now_ms(),
        })
    })
}

/// Waits until `today` is worked out for the home.
async fn today_held(c: &Arc<Core>) {
    for _ in 0..500 {
        if state(c, &admin()).get("today").is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no today");
}

/// With a grid part, every one of today's figures goes to whoever may see a
/// grid part, and none to someone who sees only a solar or a battery part.
#[tokio::test]
async fn with_a_grid_part_all_of_today_goes_to_whoever_may_see_a_grid_part() {
    let h = home().await;
    let c = &h.core;
    for p in ["p_utility", "p_roof", "p_cellar"] {
        place(c, p).await;
    }
    c.module_devices(
        MODULE,
        vec![
            meter("p1"),
            one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
            one("store", "home_battery", &["energy_storage", "power_measurement"]),
        ],
        true,
    );
    put(c, "p1", "p_utility");
    put(c, "sun", "p_roof");
    put(c, "store", "p_cellar");
    role(c, "p1", "grid", Role::Grid, false);
    role(c, "sun", "main", Role::Solar, false);
    role(c, "store", "main", Role::Battery, false);
    c.energy_live.test_work(balance_today);
    let _held = hold(c, HOME);
    today_held(c).await;
    let keys = |p: &Principal| {
        let v = live(c, p);
        let mut k: Vec<String> = v["today"].as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    let sees = |room: &str| {
        asker(
            "u_x",
            Rights {
                places: [(room.to_owned(), Right::See)].into(),
                ..Rights::default()
            },
        )
    };
    assert_eq!(keys(&sees("p_roof")), ["at"]);
    assert_eq!(keys(&sees("p_cellar")), ["at"]);
    let all = [
        "at",
        "charged_wh",
        "cost",
        "currency",
        "discharged_wh",
        "drawn_wh",
        "home_wh",
        "produced_wh",
        "returned_wh",
    ];
    assert_eq!(keys(&sees("p_utility")), all);
    assert_eq!(keys(&admin()), all);
}

/// In a home with no grid part, the sun, the battery with its level and the
/// home are each the sum of the parts the person may see; of `today`
/// (worked out with every part), `produced_wh` goes only to someone who may
/// see every solar part, `charged_wh` and `discharged_wh` every battery
/// part, and `home_wh` and `cost` every part the topic holds of the home's
/// electricity, a home part among them.
#[tokio::test]
async fn without_a_grid_part_each_sees_the_sum_of_their_parts_and_today_only_whole() {
    let h = home().await;
    let c = &h.core;
    for p in ["p_roof", "p_garage", "p_cellar", "p_kitchen"] {
        place(c, p).await;
    }
    let inverter = |id: &str| one(id, "solar_inverter", &["power_measurement", "energy_meter"]);
    let battery = |id: &str| one(id, "home_battery", &["energy_storage", "power_measurement"]);
    c.module_devices(
        MODULE,
        vec![
            inverter("sun_a"),
            inverter("sun_b"),
            battery("bat_a"),
            battery("bat_b"),
            plug("main_a"),
            plug("main_b"),
            plug("fridge"),
        ],
        true,
    );
    for (d, room) in [
        ("sun_a", "p_roof"),
        ("bat_a", "p_roof"),
        ("main_a", "p_roof"),
        ("sun_b", "p_garage"),
        ("bat_b", "p_cellar"),
        ("main_b", "p_cellar"),
        ("fridge", "p_kitchen"),
    ] {
        put(c, d, room);
    }
    role(c, "sun_a", "main", Role::Solar, false);
    role(c, "sun_b", "main", Role::Solar, false);
    role(c, "bat_a", "main", Role::Battery, false);
    role(c, "bat_b", "main", Role::Battery, false);
    role(c, "main_a", "main", Role::Home, false);
    role(c, "main_b", "main", Role::Home, false);
    let level = |mdev: &str, l: f64| read(mdev, "main", "energy_storage", "level", Data::Number(l));
    let capacity = |mdev: &str, wh: f64| read(mdev, "main", "energy_storage", "capacity", Data::Number(wh));
    c.module_readings(
        MODULE,
        vec![
            read(
                "sun_a",
                "main",
                "power_measurement",
                "power",
                Data::Number(-1000.0),
            ),
            read(
                "sun_b",
                "main",
                "power_measurement",
                "power",
                Data::Number(-2000.0),
            ),
            read("bat_a", "main", "power_measurement", "power", Data::Number(500.0)),
            read(
                "bat_b",
                "main",
                "power_measurement",
                "power",
                Data::Number(-200.0),
            ),
            level("bat_a", 80.0),
            level("bat_b", 20.0),
            capacity("bat_a", 10000.0),
            capacity("bat_b", 5000.0),
            read(
                "main_a",
                "main",
                "power_measurement",
                "power",
                Data::Number(300.0),
            ),
            read(
                "main_b",
                "main",
                "power_measurement",
                "power",
                Data::Number(700.0),
            ),
            read("fridge", "main", "power_measurement", "power", Data::Number(90.0)),
        ],
    );
    c.energy_live.test_work(balance_today);
    let _held = hold(c, HOME);
    today_held(c).await;
    let sees = |rooms: &[&str]| {
        asker(
            "u_x",
            Rights {
                places: rooms.iter().map(|r| ((*r).to_owned(), Right::See)).collect(),
                ..Rights::default()
            },
        )
    };
    let today_keys = |v: &Json| {
        let mut k: Vec<String> = v["today"].as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };

    // Every part: the home's own sums and today's figures but the grid's.
    let v = live(c, &admin());
    assert_eq!(v["solar"], json!({ "w": 3000.0 }), "{v}");
    assert_eq!(v["battery"], json!({ "w": -300.0, "level": 60.0 }), "{v}");
    assert_eq!(v["home"], json!({ "w": 1000.0 }), "{v}");
    assert_eq!(v["measured_w"], 90.0, "the fridge: {v}");
    assert_eq!(
        today_keys(&v),
        [
            "at",
            "charged_wh",
            "cost",
            "currency",
            "discharged_wh",
            "home_wh",
            "produced_wh"
        ],
        "{v}"
    );

    // The roof alone: its inverter, its battery, its home part; none of
    // today's figures, each being of parts not seen too.
    let v = live(c, &sees(&["p_roof"]));
    assert_eq!(v["solar"], json!({ "w": 1000.0 }), "{v}");
    assert_eq!(v["battery"], json!({ "w": -500.0, "level": 80.0 }), "{v}");
    assert_eq!(v["home"], json!({ "w": 300.0 }), "{v}");
    assert_eq!(today_keys(&v), ["at"], "{v}");

    // Both inverters: what the sun produced today.
    let v = live(c, &sees(&["p_roof", "p_garage"]));
    assert_eq!(v["solar"], json!({ "w": 3000.0 }), "{v}");
    assert_eq!(today_keys(&v), ["at", "produced_wh"], "{v}");

    // Every solar, battery and home part, not the fridge: no home use or
    // cost, which count it too.
    let v = live(c, &sees(&["p_roof", "p_garage", "p_cellar"]));
    assert_eq!(v["battery"], json!({ "w": -300.0, "level": 60.0 }), "{v}");
    assert_eq!(v["home"], json!({ "w": 1000.0 }), "{v}");
    assert_eq!(
        today_keys(&v),
        ["at", "charged_wh", "discharged_wh", "produced_wh"],
        "{v}"
    );
    let v = live(c, &sees(&["p_roof", "p_garage", "p_cellar", "p_kitchen"]));
    assert_eq!(today_keys(&v).len(), 7, "{v}");
}

/// An EV charger's part, its question answered, is a charger, as `GET
/// /energy` counts it: a car charging is in `chargers`, `devices` and
/// `measured_w`, not in `unknown_w`. A charger in a room given to one
/// person who lives in the home is named only to that person and an
/// administrator, and counted for everyone who may see it.
#[tokio::test]
async fn a_charging_car_is_a_charger_named_as_devices_are() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_mia").await;
    let car = device(
        "car",
        "ev_charger",
        vec![(
            "main",
            vec![PartCapability::new("ev_charger").with_values(&["power", "energy"])],
        )],
    );
    c.module_devices(MODULE, vec![meter("p1"), car], true);
    put(c, "car", "p_mia");
    role(c, "p1", "grid", Role::Grid, false);
    // Its question answered: a charger.
    role(c, "car", "main", Role::Charger, false);
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    crate::groups::settle(c).await.unwrap();
    assert!(crate::presence::lives_here(&lock(&c.model), HOME, &mia));
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(7500.0)),
            read("car", "main", "ev_charger", "power", Data::Number(7000.0)),
        ],
    );
    let car = id_of(c, "car");
    let charging = json!([{ "device": car, "part": "main", "w": 7000.0 }]);
    for p in [admin(), principal(c, &mia)] {
        let v = live(c, &p);
        assert_eq!(v["chargers"], charging, "{v}");
        assert_eq!(devices_of(&v), vec![(car.clone(), 7000.0)], "{v}");
        assert_eq!(v["measured_w"], 7000.0, "{v}");
        assert_eq!(v["unknown_w"], 500.0, "{v}");
    }
    let v = live(c, &principal(c, &leo));
    assert_eq!(v["chargers"], Json::Null, "not named to a sibling: {v}");
    assert_eq!(devices_of(&v), Vec::<(String, f64)>::new(), "{v}");
    assert_eq!(v["measured_w"], 7000.0, "counted all the same: {v}");
    assert_eq!(v["unknown_w"], 500.0, "{v}");
}

/// A home removed from the installation leaves the live state.
#[tokio::test]
async fn a_removed_home_leaves_the_live_state() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Garden flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    snapshot(c, &flat);
    assert!(!c.energy_live.knows(&flat), "energy off in it: no state kept");
    crate::api::tests::energy_on(c, &flat).await;
    snapshot(c, &flat);
    assert!(c.energy_live.knows(&flat));
    let r = call(
        c,
        As::Cookie(&sa),
        Some("127.0.0.1"),
        "DELETE",
        &format!("/installation/homes/{flat}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    for _ in 0..100 {
        if !c.energy_live.knows(&flat) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!c.energy_live.knows(&flat), "the removed home's state is gone");
}

/// `today` as a test works it out, counted.
fn quick_today(_: Arc<Core>, _: String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>> {
    Box::pin(async {
        Some(Today {
            home_wh: Some(1.0),
            at: now_ms(),
            ..Today::default()
        })
    })
}

/// `today` is worked out when the topic is first held, again 5 minutes
/// later and not before, and not while no one holds it; it goes when the
/// last holder lets go.
#[tokio::test(start_paused = true)]
async fn today_is_worked_out_every_5_minutes_only_while_someone_holds_the_topic() {
    let h = home().await;
    let c = &h.core;
    c.energy_live.test_work(quick_today);
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 0);
    let held = hold(c, HOME);
    let t0 = Instant::now();
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 1, "at once");
    assert!(live(c, &admin())["today"]["at"].is_string());
    tokio::time::advance(TODAY_EVERY - Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 1, "not before 5 minutes");
    tokio::time::advance(t0 + TODAY_EVERY - Instant::now()).await;
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 2, "after 5 minutes");
    let second = hold(c, HOME);
    drop(held);
    tokio::time::advance(TODAY_EVERY).await;
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 3, "while one holder is left");
    drop(second);
    assert_eq!(
        live(c, &admin())["today"],
        Json::Null,
        "gone with the last holder"
    );
    for _ in 0..3 {
        tokio::time::advance(TODAY_EVERY).await;
        settle().await;
    }
    assert_eq!(c.energy_live.today_runs(HOME), 3, "not while no one holds it");
    let _again = hold(c, HOME);
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 4, "held again: at once");
}

/// `today` as a test works it out, taking 10 s.
fn slow_today(c: Arc<Core>, h: String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>> {
    Box::pin(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        quick_today(c, h).await
    })
}

/// At the home's local midnight `today` is worked out again, whatever the
/// 5 minutes say, and yesterday's is left out of the topic, and that change
/// sent, until the new day's is worked out.
#[tokio::test(start_paused = true)]
async fn today_is_worked_out_again_at_the_homes_midnight_and_yesterdays_left_out() {
    let h = home().await;
    let c = &h.core;
    c.energy_live.test_work(slow_today);
    let tz = c.home_time_zone(HOME);
    let midnight = crate::energy::periods::midnight(&tz, tz.local_day(now_ms()) + 1);
    c.energy_live.test_wall(midnight - 60_000);
    let mut rx = c.bus.subscribe();
    let _held = hold(c, HOME);
    settle().await;
    tokio::time::advance(Duration::from_secs(10)).await;
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 1);
    assert!(live(c, &admin())["today"].is_object());
    tokio::time::advance(Duration::from_secs(49)).await;
    settle().await;
    assert!(live(c, &admin())["today"].is_object(), "before midnight");
    sent(&mut rx);
    // Midnight: yesterday's goes, and the new day's is being worked out.
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    let v = live(c, &admin());
    assert_eq!(v["today"], Json::Null, "yesterday's left out: {v}");
    assert!(sent(&mut rx) > 0, "that change is sent");
    tokio::time::advance(Duration::from_secs(10)).await;
    settle().await;
    assert_eq!(c.energy_live.today_runs(HOME), 2, "worked out at midnight");
    assert!(live(c, &admin())["today"].is_object(), "the new day's");
}

/// `today` holds `GET /energy`'s own figures of the home's day: drawn,
/// returned, the home and the cost, as an administrator reads them; someone
/// who may not see the grid part gets none of them.
#[tokio::test]
async fn today_is_get_energys_day() {
    let h = home().await;
    let c = &h.core;
    lock(&c.model).tariffs.set(
        crate::model::FIRST_HOME,
        Some(crate::energy::tariffs::fixed(0.25, "EUR", None)),
    );
    place(c, "p_utility").await;
    place(c, "p_kitchen").await;
    c.module_devices(MODULE, vec![meter("p1"), plug("kettle")], true);
    put(c, "p1", "p_utility");
    put(c, "kettle", "p_kitchen");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let kim = person(
        c,
        "kim",
        Rights {
            places: [("p_kitchen".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let p1 = id_of(c, "p1");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{p1}"),
        Some(json!({ "parts": { "grid": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let total = |wh: f64, ago: i64| {
        Reading::new("p1", "grid", "energy_meter", "imported", Data::Number(wh))
            .at(now_ms() - ago)
            .quality(Quality::Fresh)
    };
    c.module_readings(MODULE, vec![total(10_000.0, 20_000), total(10_100.0, 10_000)]);
    let _held = hold(c, HOME);
    let mut v = Json::Null;
    for _ in 0..500 {
        v = live(c, &principal(c, &amy));
        if v.get("today").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let r = call(c, As::Cookie(&sa), None, "GET", "/energy?period=day", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let day = &r.json;
    let t = &v["today"];
    assert!(close(day["grid"]["drawn_wh"].as_f64().unwrap(), 100.0), "{day}");
    assert_eq!(t["drawn_wh"], day["grid"]["drawn_wh"], "{v}");
    assert_eq!(t["returned_wh"], day["grid"]["returned_wh"], "{v}");
    assert_eq!(t["home_wh"], day["home"]["wh"], "{v}");
    assert_eq!(t["cost"], day["cost"], "{v}");
    assert_eq!(t["currency"], "EUR", "{v}");
    let v = live(c, &principal(c, &kim));
    let today = v["today"].as_object().unwrap();
    assert_eq!(today.keys().collect::<Vec<_>>(), vec!["at"], "{v}");
}

/// What the next frame of a connection is, if one comes within `d`.
async fn frame_within(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    d: Duration,
) -> Option<Json> {
    let end = Instant::now() + d;
    loop {
        let m = tokio::time::timeout_at(end, ws.next()).await.ok()??.ok()?;
        if let WsMessage::Text(t) = m {
            return serde_json::from_str(t.as_str()).ok();
        }
    }
}

/// Through the event connection: `energy`'s state at `sub` with what the
/// person may see; a reading's change within a second; two readings close
/// together as one frame with the last; nothing after `unsub`.
#[tokio::test]
async fn the_topic_through_the_event_connection() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_utility").await;
    place(c, "p_kitchen").await;
    c.module_devices(MODULE, vec![meter("p1"), plug("kettle")], true);
    put(c, "p1", "p_utility");
    put(c, "kettle", "p_kitchen");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let kim = person(
        c,
        "kim",
        Rights {
            places: [("p_kitchen".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let p1 = id_of(c, "p1");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{p1}"),
        Some(json!({ "parts": { "grid": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    c.energy_live.test_work(fixed_today);
    power(c, "p1", "grid", 700.0);
    power(c, "kettle", "main", 1800.0);
    let sub = WsMessage::Text(json!({ "op": "sub", "topics": ["energy"] }).to_string().into());

    let mut ws = events(c, &sa).await;
    ws.send(sub.clone()).await.unwrap();
    let s = next_json(&mut ws).await;
    assert_eq!(
        (s["type"].as_str(), s["topic"].as_str()),
        (Some("state"), Some("energy")),
        "{s}"
    );
    fits(&s["data"]);
    assert_eq!(
        s["data"]["grid"],
        json!({ "w": 700.0, "low_carbon": null }),
        "{s}"
    );
    // Held: its first `today` comes as a change.
    let f = next_json(&mut ws).await;
    assert_eq!(f["data"]["today"]["drawn_wh"], 1200.0, "{f}");

    let mut kw = events(c, &session(c, &kim)).await;
    kw.send(sub).await.unwrap();
    let k = next_json(&mut kw).await;
    assert_eq!(k["data"]["grid"], Json::Null, "{k}");
    assert_eq!(k["data"]["measured_w"], 1800.0, "{k}");
    assert!(k["data"]["today"]["at"].is_string(), "{k}");

    // A quiet second: the next reading's change goes at once.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let t = std::time::Instant::now();
    power(c, "p1", "grid", 800.0);
    let f = frame_within(&mut ws, Duration::from_secs(2))
        .await
        .expect("a change");
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert_eq!(
        (f["type"].as_str(), f["topic"].as_str()),
        (Some("changed"), Some("energy")),
        "{f}"
    );
    fits(&f["data"]);
    assert_eq!(f["data"]["grid"]["w"], 800.0, "{f}");
    // The grid is not Kim's: her object did not change, and nothing came.
    assert_eq!(frame_within(&mut kw, Duration::from_millis(300)).await, None);

    // Two close together: they wait for the end of the second since the
    // last, then one frame with the last.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = std::time::Instant::now();
    power(c, "p1", "grid", 900.0);
    power(c, "p1", "grid", 950.0);
    let f = frame_within(&mut ws, Duration::from_secs(2))
        .await
        .expect("a change");
    // At the end of the second since the last (paused time tests it to the
    // instant); here with room for a busy machine.
    assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
    assert_eq!(f["data"]["grid"]["w"], 950.0, "{f}");
    assert_eq!(
        frame_within(&mut ws, Duration::from_millis(1500)).await,
        None,
        "one frame"
    );

    ws.send(WsMessage::Text(
        json!({ "op": "unsub", "topics": ["energy"] }).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    power(c, "p1", "grid", 1000.0);
    assert_eq!(
        frame_within(&mut ws, Duration::from_millis(1500)).await,
        None,
        "let go"
    );
}

/// The flows of the moment (`flows`, and `home.from`, those ending at the
/// home; `split_now`), split by the balance's rule: what is returned and
/// what charges the battery comes from the sun first, the rest of every
/// source goes to the home, a car charging is inside the home's use and one
/// giving back flows to it. While it draws nothing, or returns what no
/// source counted gives, nothing flows into the home. Both are left out
/// without a grid part and for someone who may not see the grid part. The
/// home's streams are signed from its side: the grid + drawn, the battery +
/// discharging.
#[tokio::test]
async fn flows_now_by_the_balances_rule() {
    let a = admin();
    let from = |grid: f64, sun: f64, battery: f64, car: f64| json!({ "grid": grid, "sun": sun, "battery": battery, "car": car });
    let all_from = |grid: f64| from(grid, 0.0, 0.0, 0.0);
    let flows = |list: &[(&str, &str, f64)]| -> Json {
        list.iter()
            .map(|(from, to, w)| json!({ "from": from, "to": to, "w": w }))
            .collect()
    };
    {
        let h = home().await;
        let c = &h.core;
        place(c, "p_utility").await;
        let car = device(
            "car",
            "ev_charger",
            vec![(
                "main",
                vec![PartCapability::new("ev_charger").with_values(&["power", "energy"])],
            )],
        );
        c.module_devices(MODULE, vec![meter("p1"), plug("kettle"), car], true);
        put(c, "p1", "p_utility");
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "car", "main", Role::Charger, false);
        c.module_readings(
            MODULE,
            vec![
                read("p1", "grid", "power_measurement", "power", Data::Number(9200.0)),
                read(
                    "kettle",
                    "main",
                    "power_measurement",
                    "power",
                    Data::Number(2000.0),
                ),
                read("car", "main", "ev_charger", "power", Data::Number(7000.0)),
            ],
        );
        let v = live(c, &a);
        assert_eq!(v["grid"], json!({ "w": 9200.0, "low_carbon": null }), "{v}");
        assert_eq!(v["home"], json!({ "w": 9200.0, "from": all_from(9200.0) }), "{v}");
        assert_eq!(
            v["flows"],
            json!([{ "from": "grid", "to": "home", "w": 9200.0 }]),
            "{v}"
        );
        assert_eq!(v["measured_w"], 9000.0, "the car is the home's use: {v}");
        assert_eq!(
            snapshot(c, HOME).split.map(|x| x.flows()),
            Some(vec![Flow {
                from: Source::Grid,
                to: Sink::Home,
                w: 9200.0
            }])
        );
        // Drawing nothing: nothing flows.
        power(c, "p1", "grid", 0.0);
        let v = live(c, &a);
        assert_eq!(v["home"], json!({ "w": 0.0, "from": all_from(0.0) }), "{v}");
        assert_eq!(v["flows"], json!([]), "{v}");
        // Returned with no source counted (an inverter waiting for its
        // question): the home below zero, nothing flows.
        power(c, "p1", "grid", -400.0);
        let v = live(c, &a);
        assert_eq!(v["home"], json!({ "w": -400.0, "from": all_from(0.0) }), "{v}");
        assert_eq!(v["flows"], json!([]), "{v}");
        // A car giving back flows to the home.
        c.module_readings(
            MODULE,
            vec![
                read("p1", "grid", "power_measurement", "power", Data::Number(500.0)),
                read("car", "main", "ev_charger", "power", Data::Number(-3000.0)),
            ],
        );
        let v = live(c, &a);
        assert_eq!(
            v["home"],
            json!({ "w": 3500.0, "from": from(500.0, 0.0, 0.0, 3000.0) }),
            "{v}"
        );
        assert_eq!(
            v["flows"],
            flows(&[("grid", "home", 500.0), ("car", "home", 3000.0)]),
            "{v}"
        );
        c.module_readings(
            MODULE,
            vec![read("car", "main", "ev_charger", "power", Data::Number(0.0))],
        );
        let v = live(c, &a);
        assert_eq!(
            v["flows"],
            json!([{ "from": "grid", "to": "home", "w": 500.0 }]),
            "{v}"
        );
        // Someone who may not see the grid part gets neither.
        let v = live(c, &roofer());
        assert_eq!(v["home"], Json::Null, "{v}");
        assert_eq!(v["flows"], Json::Null, "{v}");
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![
                meter("p1"),
                one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
            ],
            true,
        );
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "sun", "main", Role::Solar, false);
        power(c, "p1", "grid", 300.0);
        power(c, "sun", "main", 0.0);
        // At night the sun gives nothing.
        let v = live(c, &a);
        assert_eq!(v["home"], json!({ "w": 300.0, "from": all_from(300.0) }), "{v}");
        assert_eq!(
            v["flows"],
            json!([{ "from": "grid", "to": "home", "w": 300.0 }]),
            "{v}"
        );
        power(c, "p1", "grid", -1000.0);
        power(c, "sun", "main", -3000.0);
        let v = live(c, &a);
        assert_eq!(v["solar"], json!({ "w": 3000.0 }), "{v}");
        assert_eq!(
            v["home"],
            json!({ "w": 2000.0, "from": from(0.0, 2000.0, 0.0, 0.0) }),
            "{v}"
        );
        assert_eq!(
            v["flows"],
            flows(&[("sun", "home", 2000.0), ("sun", "grid", 1000.0)]),
            "{v}"
        );
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![
                meter("p1"),
                one("store", "home_battery", &["energy_storage", "power_measurement"]),
            ],
            true,
        );
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "store", "main", Role::Battery, false);
        power(c, "p1", "grid", 200.0);
        power(c, "store", "main", 0.0);
        // A battery standing still.
        let v = live(c, &a);
        assert_eq!(v["home"], json!({ "w": 200.0, "from": all_from(200.0) }), "{v}");
        // The battery's own power below zero: discharging, + from the home's
        // side.
        power(c, "store", "main", -800.0);
        let v = live(c, &a);
        assert_eq!(v["battery"], json!({ "w": 800.0 }), "{v}");
        assert_eq!(
            v["home"],
            json!({ "w": 1000.0, "from": from(200.0, 0.0, 800.0, 0.0) }),
            "{v}"
        );
        assert_eq!(
            v["flows"],
            flows(&[("grid", "home", 200.0), ("battery", "home", 800.0)]),
            "{v}"
        );
        // Charging: − from the home's side. More than what is drawn (the
        // meters are a moment apart): the home below zero, and only what a
        // source covers flows.
        power(c, "store", "main", 500.0);
        let v = live(c, &a);
        assert_eq!(v["battery"], json!({ "w": -500.0 }), "{v}");
        assert_eq!(v["home"], json!({ "w": -300.0, "from": all_from(0.0) }), "{v}");
        assert_eq!(v["flows"], flows(&[("grid", "battery", 200.0)]), "{v}");
    }
    {
        // A sunny noon: the sun to the home, the battery and the grid.
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![
                meter("p1"),
                one("sun", "solar_inverter", &["power_measurement", "energy_meter"]),
                one("store", "home_battery", &["energy_storage", "power_measurement"]),
            ],
            true,
        );
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "sun", "main", Role::Solar, false);
        role(c, "store", "main", Role::Battery, false);
        power(c, "p1", "grid", -1000.0);
        power(c, "sun", "main", -5000.0);
        power(c, "store", "main", 1500.0);
        let v = live(c, &a);
        assert_eq!(
            v["home"],
            json!({ "w": 2500.0, "from": from(0.0, 2500.0, 0.0, 0.0) }),
            "{v}"
        );
        assert_eq!(
            v["flows"],
            flows(&[
                ("sun", "home", 2500.0),
                ("sun", "battery", 1500.0),
                ("sun", "grid", 1000.0)
            ]),
            "{v}"
        );
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(
            MODULE,
            vec![one(
                "house",
                "power_meter",
                &["power_measurement", "energy_meter"],
            )],
            true,
        );
        role(c, "house", "main", Role::Home, false);
        power(c, "house", "main", 800.0);
        let v = live(c, &a);
        assert_eq!(v["home"], json!({ "w": 800.0 }), "no grid part: {v}");
        assert_eq!(v["flows"], Json::Null, "{v}");
    }
}

/// The batteries' level is weighted by their capacities when each battery
/// with a level has one, typed or its device's (10 kWh at 80 % and 5 kWh at
/// 20 %: 60 %), else their mean (50 %); a change of a capacity alone is sent.
#[tokio::test]
async fn the_batteries_level_is_weighted_by_their_capacities() {
    let a = admin();
    let battery = |id: &str| one(id, "home_battery", &["energy_storage", "power_measurement"]);
    let level = |mdev: &str, l: f64| read(mdev, "main", "energy_storage", "level", Data::Number(l));
    let capacity = |mdev: &str, wh: f64| read(mdev, "main", "energy_storage", "capacity", Data::Number(wh));
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![meter("p1"), battery("big"), battery("small")], true);
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "big", "main", Role::Battery, false);
        role(c, "small", "main", Role::Battery, false);
        c.module_readings(
            MODULE,
            vec![
                read("p1", "grid", "power_measurement", "power", Data::Number(100.0)),
                read("big", "main", "power_measurement", "power", Data::Number(0.0)),
                read("small", "main", "power_measurement", "power", Data::Number(0.0)),
                level("big", 80.0),
                level("small", 20.0),
                capacity("big", 10000.0),
                capacity("small", 5000.0),
            ],
        );
        let v = live(c, &a);
        assert_eq!(v["battery"]["level"], 60.0, "{v}");
        assert_eq!(snapshot(c, HOME).level, Some(60.0));
        // After a quiet second, a capacity changed alone goes at once.
        let mut rx = c.bus.subscribe();
        tokio::time::sleep(SEND_EVERY + Duration::from_millis(100)).await;
        sent(&mut rx);
        c.module_readings(MODULE, vec![capacity("small", 10000.0)]);
        assert_eq!(sent(&mut rx), 1, "the capacity's change is sent");
        assert_eq!(live(c, &a)["battery"]["level"], 50.0);
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![meter("p1"), battery("big"), battery("small")], true);
        role(c, "p1", "grid", Role::Grid, false);
        role(c, "big", "main", Role::Battery, false);
        role(c, "small", "main", Role::Battery, false);
        c.module_readings(
            MODULE,
            vec![
                read("p1", "grid", "power_measurement", "power", Data::Number(100.0)),
                read("big", "main", "power_measurement", "power", Data::Number(0.0)),
                read("small", "main", "power_measurement", "power", Data::Number(0.0)),
                level("big", 80.0),
                level("small", 20.0),
                capacity("big", 10000.0),
            ],
        );
        let v = live(c, &a);
        assert_eq!(v["battery"]["level"], 50.0, "one with no capacity: the mean: {v}");
        // One a person typed counts where the device gives none, and before
        // the one the device gives.
        let typed = |mdev: &str, wh: f64| {
            let id = id_of(c, mdev);
            let mut m = lock(&c.model);
            let d = m.devices.get_mut(&id).unwrap();
            d.parts.entry("main".into()).or_default().energy = Some(roles::PartEnergy {
                capacity_wh: Some(wh),
                ..roles::PartEnergy::default()
            });
            drop(m);
            devices_changed(c, Some(&id));
        };
        typed("small", 5000.0);
        assert_eq!(live(c, &a)["battery"]["level"], 60.0);
        typed("big", 5000.0);
        assert_eq!(live(c, &a)["battery"]["level"], 50.0);
    }
}

/// The live topic counts by the roles `GET /energy` counts by
/// (energy/roles.rs): a Fronius GEN24 (a solar inverter whose `grid` part,
/// kind `grid_meter`, counts energy, and whose `solar` and `battery` parts
/// measure power alone with kinds declared) has each part asked its kind's
/// role and none of them a phase; answered, they are the grid, the sun and
/// the battery, and the grid has no phases from them.
#[tokio::test]
async fn a_gen24_counts_by_its_roles_and_has_no_phase() {
    let h = home().await;
    let c = &h.core;
    let part = |p: &str, list: &[&str], kind: &str| Part::new(p, caps(list)).kind(kind.to_owned());
    let gen24 = proto::Device::new(
        "gen24",
        vec![Identifier::new("zigbee_ieee", "gen24")],
        Availability::Online,
        vec![
            part("solar", &["power_measurement"], "solar_inverter"),
            part("battery", &["power_measurement"], "home_battery"),
            part("grid", &["energy_meter", "power_measurement"], "grid_meter"),
        ],
    )
    .kind("solar_inverter")
    .model("Test");
    c.module_devices(MODULE, vec![gen24], true);
    let id = id_of(c, "gen24");
    for (p, w) in [("solar", 3000.0), ("battery", -500.0), ("grid", 200.0)] {
        power(c, "gen24", p, w);
    }
    let parts = |c: &Arc<Core>| -> Vec<(String, Option<Role>, Option<Role>)> {
        let mut l: Vec<_> = snapshot(c, HOME)
            .parts
            .into_iter()
            .filter(|p| p.device == id)
            .map(|p| (p.part, p.role, p.asked))
            .collect();
        l.sort();
        l
    };
    assert_eq!(
        parts(c),
        vec![
            ("battery".to_owned(), None, Some(Role::Battery)),
            ("grid".to_owned(), None, Some(Role::Grid)),
            ("solar".to_owned(), None, Some(Role::Solar)),
        ],
        "each asked its kind's role, none a phase"
    );
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    for ask in ["grid", "solar", "battery"] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/energy/roles/answer",
            Some(json!({ "device": id, "ask": ask, "yes": true })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{ask}: {}", r.json);
    }
    devices_changed(c, Some(&id));
    assert_eq!(
        parts(c),
        vec![
            ("battery".to_owned(), Some(Role::Battery), None),
            ("grid".to_owned(), Some(Role::Grid), None),
            ("solar".to_owned(), Some(Role::Solar), None),
        ]
    );
    let s = snapshot(c, HOME);
    assert!(
        s.phases.is_empty(),
        "no phases from the solar or battery part: {:?}",
        s.phases
    );
}

/// A water or gas meter (`cap`), with `flow` or with its volume alone.
fn medium_meter(id: &str, cap: &str, flow: bool) -> proto::Device {
    let c = PartCapability::new(cap);
    let c = if flow { c.with_values(&["flow"]) } else { c };
    device(id, cap, vec![("main", vec![c])])
}

/// A water meter, with `flow` or with its volume alone.
fn water_meter(id: &str, flow: bool) -> proto::Device {
    medium_meter(id, "water_meter", flow)
}

fn gas_meter(id: &str) -> proto::Device {
    medium_meter(id, "gas_meter", true)
}

/// A reading of a water or gas meter's `value` at the test's wall clock.
fn metered(c: &Arc<Core>, mdev: &str, cap: &str, value: &str, x: f64) {
    metered_at(c, mdev, cap, value, x, c.energy_live.wall());
}

/// A reading of a water or gas meter's `value`, read at `at`.
fn metered_at(c: &Arc<Core>, mdev: &str, cap: &str, value: &str, x: f64, at: i64) {
    c.module_readings(
        MODULE,
        vec![
            Reading::new(mdev, "main", cap, value, Data::Number(x))
                .at(at)
                .quality(Quality::Fresh),
        ],
    );
}

/// The test's wall clock, half an hour back, so that no reading comes
/// after the core's own clock. Set after the last wait on the database: a
/// paused runtime's clock moves on to its next timer while it waits.
fn wall_back(c: &Arc<Core>) -> i64 {
    let t0 = now_ms() - 30 * 60_000;
    c.energy_live.test_wall(t0);
    t0
}

/// Water runs from a moment of flow while the next comes within 2 minutes:
/// a 90 s pause between moments of flow (a flow of 0 meanwhile) keeps the
/// run, its flow now 0, its minutes counted from its start; a pause of 3
/// minutes ends it, and the next flow starts a new run.
#[tokio::test(start_paused = true)]
async fn a_water_run_goes_on_through_a_90_s_pause_and_ends_after_3_minutes() {
    let h = home().await;
    let c = &h.core;
    let t0 = wall_back(c);
    c.module_devices(MODULE, vec![water_meter("tap", true)], true);
    settle().await;
    let a = admin();
    let flow = |l: f64| metered(c, "tap", "water_meter", "flow", l);
    flow(6.0);
    let since = json!(format_rfc3339(t0));
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 6.0, "minutes": 0, "since": since })
    );
    for _ in 0..2 {
        tokio::time::advance(Duration::from_secs(30)).await;
        flow(6.0);
    }
    tokio::time::advance(Duration::from_secs(30)).await;
    flow(0.0);
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 0.0, "minutes": 2, "since": since }),
        "90 s since the last flow: still running"
    );
    flow(5.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 5.0, "minutes": 2, "since": since })
    );
    tokio::time::advance(Duration::from_secs(180)).await;
    settle().await;
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 0.0, "minutes": 0 }),
        "3 minutes of nothing: the run ended"
    );
    flow(4.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 4.0, "minutes": 0, "since": format_rfc3339(t0 + 330_000) }),
        "a new run"
    );
}

/// The top-level water parts' flows add up, a sub-meter (the hot water
/// below the home's meter) inside its parent's; `since` is the earliest
/// start of the runs going on and `minutes` count from it; a meter with its
/// volume alone runs by its volume's rise; the snapshot carries the same.
#[tokio::test(start_paused = true)]
async fn water_flows_add_over_the_top_level_parts_from_the_earliest_run() {
    let h = home().await;
    let c = &h.core;
    let t0 = wall_back(c);
    c.module_devices(
        MODULE,
        vec![
            water_meter("house", true),
            water_meter("hot", true),
            water_meter("garden", false),
        ],
        true,
    );
    let hot = id_of(c, "hot");
    c.energy_live.test_role(
        &hot,
        "main",
        Counting {
            role: Some(Role::Water),
            asked: None,
            invert: false,
            top: false,
        },
    );
    devices_changed(c, Some(&hot));
    settle().await;
    let a = admin();
    // The garden's meter counts its volume alone: 4 L in 30 s is 8 L/min.
    metered(c, "garden", "water_meter", "volume", 1000.0);
    tokio::time::advance(Duration::from_secs(30)).await;
    metered(c, "garden", "water_meter", "volume", 1004.0);
    tokio::time::advance(Duration::from_secs(60)).await;
    metered(c, "house", "water_meter", "flow", 6.0);
    metered(c, "hot", "water_meter", "flow", 3.0);
    metered(c, "garden", "water_meter", "volume", 1012.0);
    tokio::time::advance(Duration::from_secs(45)).await;
    let v = live(c, &a);
    let since = format_rfc3339(t0 + 30_000);
    // 6 + 8, the hot water inside the house's; 1 min 45 s since the garden's
    // first rise.
    assert_eq!(
        v["water"],
        json!({ "flow_l_min": 14.0, "minutes": 1, "since": since }),
        "{v}"
    );
    let w = snapshot(c, HOME).water.unwrap();
    assert_eq!(
        w,
        WaterNow {
            flow_l_min: 14.0,
            minutes: 1,
            since: Some(t0 + 30_000)
        }
    );
    // The garden's volume holds: its flow now 0, still running for 2
    // minutes after its last rise.
    metered(c, "garden", "water_meter", "volume", 1012.0);
    assert_eq!(live(c, &a)["water"]["flow_l_min"], 6.0);
    assert_eq!(live(c, &a)["water"]["since"], json!(since));
}

/// Gas's flow now, the top-level gas parts' added, 0 once its last reading
/// is more than 2 minutes old; each medium to whoever may see a part of its
/// role; neither in a home with no such part.
#[tokio::test(start_paused = true)]
async fn gas_flow_and_who_sees_each() {
    let h = home().await;
    let c = &h.core;
    for p in ["p_bath", "p_utility"] {
        place(c, p).await;
    }
    c.module_devices(MODULE, vec![water_meter("tap", true), gas_meter("boiler")], true);
    put(c, "tap", "p_bath");
    put(c, "boiler", "p_utility");
    settle().await;
    // After the database's answers, while which the paused clock may jump.
    wall_back(c);
    metered(c, "boiler", "gas_meter", "flow", 2.5);
    let v = live(c, &admin());
    assert_eq!(v["gas"], json!({ "flow_l_min": 2.5 }), "{v}");
    assert_eq!(v["water"], json!({ "flow_l_min": 0.0, "minutes": 0 }), "{v}");
    let only = |place: &str| {
        asker(
            "u_one",
            Rights {
                places: [(place.to_owned(), Right::See)].into(),
                ..Rights::default()
            },
        )
    };
    let v = live(c, &only("p_bath"));
    assert!(v["water"].is_object() && v["gas"].is_null(), "{v}");
    let v = live(c, &only("p_utility"));
    assert!(v["gas"].is_object() && v["water"].is_null(), "{v}");
    let v = live(c, &only("p_hall"));
    assert!(v["gas"].is_null() && v["water"].is_null(), "{v}");
    tokio::time::advance(Duration::from_secs(121)).await;
    assert_eq!(live(c, &admin())["gas"], json!({ "flow_l_min": 0.0 }));
    // A home with neither.
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![plug("fridge")], true);
    power(c, "fridge", "main", 90.0);
    let v = live(c, &admin());
    assert!(v["gas"].is_null() && v["water"].is_null(), "{v}");
}

/// While water runs, its minutes move once a minute and the topic changes
/// then, once: readings of the same flow every 20 s send nothing; its end,
/// 2 minutes and 1 ms after the last flow, is sent then, once.
#[tokio::test(start_paused = true)]
async fn water_running_changes_the_topic_once_a_minute_and_no_more() {
    let h = home().await;
    let c = &h.core;
    wall_back(c);
    c.module_devices(MODULE, vec![water_meter("tap", true)], true);
    settle().await;
    let a = admin();
    let mut rx = c.bus.subscribe();
    metered(c, "tap", "water_meter", "flow", 6.0);
    settle().await;
    assert_eq!(sent(&mut rx), 1, "the run's start, at once");
    let mut minutes = Vec::new();
    for _ in 0..12 {
        tokio::time::advance(Duration::from_secs(20)).await;
        settle().await;
        let n = sent(&mut rx);
        if n > 0 {
            minutes.push((n, live(c, &a)["water"]["minutes"].clone()));
        }
        metered(c, "tap", "water_meter", "flow", 6.0);
        settle().await;
        assert_eq!(sent(&mut rx), 0, "the same flow again sends nothing");
    }
    tokio::time::advance(Duration::from_secs(10)).await;
    settle().await;
    let n = sent(&mut rx);
    if n > 0 {
        minutes.push((n, live(c, &a)["water"]["minutes"].clone()));
    }
    assert_eq!(
        minutes,
        vec![(1, json!(1)), (1, json!(2)), (1, json!(3)), (1, json!(4))],
        "once at each whole minute"
    );
    // The last flow, at 250 s: the minutes go on to 6 at 360 s, and the run
    // and its flow end at 370.001 s, sent then, once.
    metered(c, "tap", "water_meter", "flow", 6.0);
    settle().await;
    assert_eq!(sent(&mut rx), 0);
    for (secs, m) in [(50, 5), (60, 6)] {
        tokio::time::advance(Duration::from_secs(secs)).await;
        settle().await;
        assert_eq!(
            (sent(&mut rx), live(c, &a)["water"]["minutes"].clone()),
            (1, json!(m))
        );
    }
    tokio::time::advance(Duration::from_secs(10)).await;
    settle().await;
    assert_eq!(sent(&mut rx), 0, "2 minutes after the last flow: running");
    assert_eq!(live(c, &a)["water"]["flow_l_min"], 6.0);
    tokio::time::advance(Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(sent(&mut rx), 1, "its end");
    assert_eq!(live(c, &a)["water"], json!({ "flow_l_min": 0.0, "minutes": 0 }));
    tokio::time::advance(Duration::from_secs(300)).await;
    settle().await;
    assert_eq!(sent(&mut rx), 0, "nothing after it");
}

/// A volume rise is a moment of flow, and its flow, only when the reading
/// before it is at most 2 minutes older: a meter that reports its volume
/// alone every 5 minutes (the P1 module's water and gas on a DSMR 5 meter)
/// never runs and shows no flow; one read every 30 s runs from its first
/// rise; a rise over exactly 2 minutes counts, one over 2 minutes and 1 ms
/// does not.
#[tokio::test(start_paused = true)]
async fn a_volume_alone_runs_only_when_read_at_most_2_minutes_apart() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            water_meter("p1water", false),
            medium_meter("p1gas", "gas_meter", false),
        ],
        true,
    );
    settle().await;
    wall_back(c);
    let a = admin();
    let idle = json!({ "flow_l_min": 0.0, "minutes": 0 });
    for n in 0..4 {
        let n = f64::from(n);
        metered(c, "p1water", "water_meter", "volume", 1000.0 + 20.0 * n);
        metered(c, "p1gas", "gas_meter", "volume", 5000.0 + 300.0 * n);
        let v = live(c, &a);
        assert_eq!(v["water"], idle, "every 5 minutes, {n}: {v}");
        assert_eq!(
            v["gas"],
            json!({ "flow_l_min": 0.0 }),
            "every 5 minutes, {n}: {v}"
        );
        tokio::time::advance(Duration::from_secs(300)).await;
    }
    // Every 30 s: the first reading's reading before is 5 minutes older.
    let t1 = c.energy_live.wall();
    metered(c, "p1water", "water_meter", "volume", 1100.0);
    metered(c, "p1gas", "gas_meter", "volume", 6000.0);
    assert_eq!(live(c, &a)["water"], idle);
    tokio::time::advance(Duration::from_secs(30)).await;
    metered(c, "p1water", "water_meter", "volume", 1104.0);
    metered(c, "p1gas", "gas_meter", "volume", 6015.0);
    let since = json!(format_rfc3339(t1 + 30_000));
    let v = live(c, &a);
    assert_eq!(
        v["water"],
        json!({ "flow_l_min": 8.0, "minutes": 0, "since": since }),
        "4 L in 30 s: {v}"
    );
    assert_eq!(v["gas"], json!({ "flow_l_min": 30.0 }), "15 L in 30 s: {v}");
    // 6 L over exactly 2 minutes: a moment of flow, 3 L/min.
    tokio::time::advance(Duration::from_secs(120)).await;
    metered(c, "p1water", "water_meter", "volume", 1110.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 3.0, "minutes": 2, "since": since })
    );
    // 10 L over 2 minutes and 1 ms: none, and the run has ended.
    tokio::time::advance(Duration::from_millis(120_001)).await;
    settle().await;
    metered(c, "p1water", "water_meter", "volume", 1120.0);
    assert_eq!(live(c, &a)["water"], idle);
}

/// A reading stamped before the one held for its part is not taken: a late
/// flow neither replaces the newer one nor starts a run, and a late volume
/// makes no rise of the next reading.
#[tokio::test(start_paused = true)]
async fn a_late_flow_or_volume_reading_is_not_taken() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![water_meter("tap", true), water_meter("garden", false)],
        true,
    );
    settle().await;
    let t0 = wall_back(c);
    let a = admin();
    let idle = json!({ "flow_l_min": 0.0, "minutes": 0 });
    // The tap: no flow now, then a flow read a minute ago comes late.
    metered(c, "tap", "water_meter", "flow", 0.0);
    metered_at(c, "tap", "water_meter", "flow", 6.0, t0 - 60_000);
    assert_eq!(live(c, &a)["water"], idle, "a late flow");
    // The garden: 4 L in 30 s, a late 1,000 L read 20 s before the second,
    // then the volume holds.
    metered(c, "garden", "water_meter", "volume", 1000.0);
    tokio::time::advance(Duration::from_secs(30)).await;
    metered(c, "garden", "water_meter", "volume", 1004.0);
    metered_at(c, "garden", "water_meter", "volume", 1000.0, t0 + 10_000);
    tokio::time::advance(Duration::from_secs(30)).await;
    metered(c, "garden", "water_meter", "volume", 1004.0);
    let since = json!(format_rfc3339(t0 + 30_000));
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 0.0, "minutes": 0, "since": since }),
        "the volume held"
    );
    // The run ends 2 minutes after its last rise.
    tokio::time::advance(Duration::from_millis(90_001)).await;
    settle().await;
    assert_eq!(live(c, &a)["water"], idle);
}

/// A volume rising faster than the history's limit for litres (12,000 L an
/// hour, 200 L/min) is no moment of flow and no flow: two readings 5 ms
/// apart, a meter replaced by one that counted more.
#[tokio::test(start_paused = true)]
async fn a_volume_rising_too_fast_is_no_flow() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("garden", false)], true);
    settle().await;
    let t0 = wall_back(c);
    let a = admin();
    let idle = json!({ "flow_l_min": 0.0, "minutes": 0 });
    let volume = |l: f64| metered(c, "garden", "water_meter", "volume", l);
    volume(1000.0);
    tokio::time::advance(Duration::from_millis(5)).await;
    volume(1001.0);
    assert_eq!(live(c, &a)["water"], idle, "1 L in 5 ms");
    tokio::time::advance(Duration::from_secs(30)).await;
    volume(1005.0);
    let since = json!(format_rfc3339(t0 + 30_005));
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 8.0, "minutes": 0, "since": since })
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    volume(90_000.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 0.0, "minutes": 0, "since": since }),
        "a meter replaced: no flow"
    );
    // Nor a moment of flow: the run ends 2 minutes after the last rise.
    tokio::time::advance(Duration::from_millis(90_001)).await;
    settle().await;
    assert_eq!(live(c, &a)["water"], idle);
}

/// The topic's water moves by time alone only where what it gives does:
/// with the home's meter running and a hot water sub-meter started 20 s
/// later, both read every 20 s with the same flows, the topic changes once
/// a minute, at the home's meter's whole minutes; the sub-meter's start,
/// its own minutes and its end send nothing.
#[tokio::test(start_paused = true)]
async fn water_running_with_a_sub_meter_changes_the_topic_once_a_minute() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![water_meter("house", true), water_meter("hot", true)],
        true,
    );
    let hot = id_of(c, "hot");
    c.energy_live.test_role(
        &hot,
        "main",
        Counting {
            role: Some(Role::Water),
            asked: None,
            invert: false,
            top: false,
        },
    );
    devices_changed(c, Some(&hot));
    settle().await;
    wall_back(c);
    let a = admin();
    let mut rx = c.bus.subscribe();
    metered(c, "house", "water_meter", "flow", 6.0);
    settle().await;
    assert_eq!(sent(&mut rx), 1, "the run's start");
    tokio::time::advance(Duration::from_secs(20)).await;
    metered(c, "hot", "water_meter", "flow", 3.0);
    settle().await;
    assert_eq!(sent(&mut rx), 0, "the sub-meter's start");
    // The hot water stops after 200 s: its run ends at 320 s.
    let mut changes = Vec::new();
    for n in 2..=20i32 {
        tokio::time::advance(Duration::from_secs(20)).await;
        settle().await;
        let k = sent(&mut rx);
        if k > 0 {
            changes.push((n * 20, k, live(c, &a)["water"]["minutes"].clone()));
        }
        metered(c, "house", "water_meter", "flow", 6.0);
        if n * 20 <= 200 {
            metered(c, "hot", "water_meter", "flow", 3.0);
        }
        settle().await;
        assert_eq!(sent(&mut rx), 0, "the same flows again send nothing");
    }
    assert_eq!(
        changes,
        (1..=6i32).map(|m| (m * 60, 1usize, json!(m))).collect::<Vec<_>>(),
        "once a minute, at the home's meter's"
    );
}

/// A gas flow reading above 0 turning 2 minutes old is sent then, not
/// before; a gas run's end, its flow already 0, sends nothing.
#[tokio::test(start_paused = true)]
async fn a_gas_flow_turning_2_minutes_old_is_sent_and_its_run_end_is_not() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![gas_meter("boiler")], true);
    settle().await;
    wall_back(c);
    let a = admin();
    let mut rx = c.bus.subscribe();
    let flow = |l: f64| metered(c, "boiler", "gas_meter", "flow", l);
    flow(2.5);
    settle().await;
    assert_eq!(sent(&mut rx), 1);
    tokio::time::advance(Duration::from_secs(120)).await;
    settle().await;
    assert_eq!(
        (sent(&mut rx), live(c, &a)["gas"].clone()),
        (0, json!({ "flow_l_min": 2.5 })),
        "2 minutes old"
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(
        (sent(&mut rx), live(c, &a)["gas"].clone()),
        (1, json!({ "flow_l_min": 0.0 })),
        "2 minutes and 1 ms old"
    );
    // A flow, then a flow of 0 30 s later: the run's end, 2 minutes after
    // the flow, sends nothing.
    tokio::time::advance(Duration::from_secs(10)).await;
    flow(1.5);
    settle().await;
    assert_eq!(sent(&mut rx), 1);
    tokio::time::advance(Duration::from_secs(30)).await;
    flow(0.0);
    settle().await;
    assert_eq!(sent(&mut rx), 1);
    tokio::time::advance(Duration::from_secs(120)).await;
    settle().await;
    assert_eq!(sent(&mut rx), 0, "the run's end");
    assert_eq!(live(c, &a)["gas"], json!({ "flow_l_min": 0.0 }));
}

/// A top-level water run that began later moves the topic at its own whole
/// minutes too: whoever may see only that part gets its minutes then.
#[tokio::test(start_paused = true)]
async fn a_later_top_level_run_moves_the_topic_at_its_own_minutes() {
    let h = home().await;
    let c = &h.core;
    place(c, "p_garden").await;
    c.module_devices(
        MODULE,
        vec![water_meter("house", true), water_meter("garden", true)],
        true,
    );
    put(c, "garden", "p_garden");
    settle().await;
    wall_back(c);
    let gardener = asker(
        "u_one",
        Rights {
            places: [("p_garden".to_owned(), Right::See)].into(),
            ..Rights::default()
        },
    );
    let mut rx = c.bus.subscribe();
    metered(c, "house", "water_meter", "flow", 6.0);
    tokio::time::advance(Duration::from_secs(20)).await;
    metered(c, "garden", "water_meter", "flow", 3.0);
    settle().await;
    assert_eq!(sent(&mut rx), 2, "both runs' starts");
    tokio::time::advance(Duration::from_secs(40)).await;
    settle().await;
    assert_eq!(
        (sent(&mut rx), live(c, &gardener)["water"]["minutes"].clone()),
        (1, json!(0)),
        "the house's minute"
    );
    tokio::time::advance(Duration::from_secs(20)).await;
    settle().await;
    assert_eq!(
        (sent(&mut rx), live(c, &gardener)["water"]["minutes"].clone()),
        (1, json!(1)),
        "the garden's own minute"
    );
}

/// A pause of exactly 2 minutes between moments of flow keeps the run, and
/// it runs until exactly 2 minutes after its last; 1 ms more ends it, and
/// the next flow starts another.
#[tokio::test(start_paused = true)]
async fn a_pause_of_exactly_2_minutes_keeps_the_run_and_1_ms_more_ends_it() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("tap", true)], true);
    settle().await;
    let t0 = wall_back(c);
    let a = admin();
    let flow = |l: f64| metered(c, "tap", "water_meter", "flow", l);
    let since = json!(format_rfc3339(t0));
    flow(6.0);
    tokio::time::advance(Duration::from_secs(120)).await;
    settle().await;
    flow(5.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 5.0, "minutes": 2, "since": since }),
        "a pause of exactly 2 minutes"
    );
    tokio::time::advance(Duration::from_secs(120)).await;
    settle().await;
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 5.0, "minutes": 4, "since": since }),
        "exactly 2 minutes after the last"
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 0.0, "minutes": 0 }),
        "2 minutes and 1 ms after it"
    );
    flow(4.0);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 4.0, "minutes": 0, "since": format_rfc3339(t0 + 240_001) }),
        "a new run"
    );
}

/// The wall clock stepping back behind a run's start: its minutes are 0,
/// never below.
#[tokio::test(start_paused = true)]
async fn water_minutes_never_go_below_0_when_the_clock_steps_back() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("tap", true)], true);
    settle().await;
    let t0 = wall_back(c);
    let a = admin();
    metered(c, "tap", "water_meter", "flow", 6.0);
    c.energy_live.test_wall(t0 - 30_000);
    assert_eq!(
        live(c, &a)["water"],
        json!({ "flow_l_min": 6.0, "minutes": 0, "since": format_rfc3339(t0) })
    );
    assert_eq!(snapshot(c, HOME).water.map(|w| w.minutes), Some(0));
}

// ------------------------------------------------------------------ the grid's low-carbon share

/// A device that gives the grid's shares, as the online module's
/// Electricity Maps device does.
fn mix(id: &str) -> proto::Device {
    device(
        id,
        "power_grid",
        vec![(
            "main",
            vec![PartCapability::new("grid_mix").with_values(&["fossil_free", "renewable"])],
        )],
    )
}

/// A reading of one of its shares.
fn share(c: &Arc<Core>, mdev: &str, kind: &str, x: f64, q: Quality) {
    c.module_readings(
        MODULE,
        vec![
            Reading::new(mdev, "main", "grid_mix", kind, Data::Number(x))
                .at(now_ms())
                .quality(q),
        ],
    );
}

/// The grid's low-carbon share now goes with `grid`, to whoever gets the
/// grid: null while no share is known, the fossil-free one while it is
/// fresh, else the renewable one, null again when neither is; nothing of it
/// to someone who may not see a grid part, nor in a home with none.
#[tokio::test]
async fn the_grids_low_carbon_share_goes_with_the_grid_and_is_null_when_unknown() {
    let a = admin();
    {
        let h = home().await;
        let c = &h.core;
        place(c, "p_roof").await;
        c.module_devices(MODULE, vec![meter("p1"), plug("fan"), mix("em")], true);
        role(c, "p1", "grid", Role::Grid, false);
        put(c, "fan", "p_roof");
        power(c, "p1", "grid", 800.0);
        power(c, "fan", "main", 40.0);
        assert_eq!(
            live(c, &a)["grid"],
            json!({ "w": 800.0, "low_carbon": null }),
            "no share yet"
        );
        let em = id_of(c, "em");
        share(c, "em", "fossil_free", 62.0, Quality::Fresh);
        share(c, "em", "renewable", 31.0, Quality::Fresh);
        let v = live(c, &a);
        assert_eq!(
            v["grid"]["low_carbon"],
            json!({ "share": 62.0, "kind": "fossil_free", "source": em }),
            "{v}"
        );
        share(c, "em", "fossil_free", 62.0, Quality::Stale);
        let v = live(c, &a);
        assert_eq!(
            v["grid"]["low_carbon"],
            json!({ "share": 31.0, "kind": "renewable", "source": em }),
            "a stale share is not known: {v}"
        );
        share(c, "em", "renewable", 31.0, Quality::Stale);
        let v = live(c, &a);
        assert_eq!(
            v["grid"],
            json!({ "w": 800.0, "low_carbon": null }),
            "neither known: null, never 0"
        );
        // Someone who may see the fan alone gets no grid, and no share.
        share(c, "em", "fossil_free", 64.0, Quality::Fresh);
        assert_eq!(live(c, &a)["grid"]["low_carbon"]["share"], 64.0);
        let v = live(c, &roofer());
        assert_eq!(devices_of(&v), vec![(id_of(c, "fan"), 40.0)], "{v}");
        assert_eq!(v["grid"], Json::Null, "{v}");
        assert!(!v.to_string().contains("low_carbon"), "{v}");
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![plug("fan"), mix("em")], true);
        power(c, "fan", "main", 40.0);
        share(c, "em", "fossil_free", 62.0, Quality::Fresh);
        let v = live(c, &a);
        assert_eq!(v["grid"], Json::Null, "no grid part: {v}");
        assert!(!v.to_string().contains("low_carbon"), "{v}");
    }
}

/// A reading of the share that moves the share now sends the topic at once,
/// by the readings' own way in (no timer); one that leaves it as it was (the
/// renewable share while the fossil-free one is fresh) sends nothing; the
/// share's device removed sends it with none; a home with no grid part is
/// sent nothing.
#[tokio::test(start_paused = true)]
async fn a_reading_that_moves_the_share_sends_the_topic() {
    let a = admin();
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![meter("p1"), mix("em")], true);
        role(c, "p1", "grid", Role::Grid, false);
        c.energy_live.test_work(quick_today);
        power(c, "p1", "grid", 500.0);
        // A quiet second after each change: the grid's first reading, then
        // `today`'s first run.
        tokio::time::advance(Duration::from_secs(2)).await;
        let mut conn = Conn::default();
        conn.sub(c, &a, &state(c, &a));
        settle().await;
        tokio::time::advance(Duration::from_secs(2)).await;
        settle().await;
        let mut rx = c.bus.subscribe();
        conn.changed(c, &a, HOME);

        share(c, "em", "fossil_free", 62.0, Quality::Fresh);
        assert_eq!(sent(&mut rx), 1, "at once");
        let f = conn.changed(c, &a, HOME).expect("a frame");
        assert_eq!(f["data"]["grid"]["low_carbon"]["share"], 62.0, "{f}");
        fits(&f["data"]);

        tokio::time::advance(Duration::from_secs(2)).await;
        settle().await;
        share(c, "em", "renewable", 31.0, Quality::Fresh);
        assert_eq!(sent(&mut rx), 0, "the fossil-free share is still the one now");
        share(c, "em", "fossil_free", 64.0, Quality::Fresh);
        assert_eq!(sent(&mut rx), 1, "moved");
        let f = conn.changed(c, &a, HOME).expect("a frame");
        assert_eq!(f["data"]["grid"]["low_carbon"]["share"], 64.0, "{f}");

        tokio::time::advance(Duration::from_secs(2)).await;
        settle().await;
        c.forget_device(&id_of(c, "em"));
        settle().await;
        assert_eq!(sent(&mut rx), 1, "its device gone");
        let f = conn.changed(c, &a, HOME).expect("a frame");
        assert_eq!(f["data"]["grid"]["low_carbon"], Json::Null, "{f}");
    }
    {
        let h = home().await;
        let c = &h.core;
        c.module_devices(MODULE, vec![plug("fan"), mix("em")], true);
        power(c, "fan", "main", 40.0);
        live(c, &a);
        tokio::time::advance(Duration::from_secs(2)).await;
        settle().await;
        let mut rx = c.bus.subscribe();
        share(c, "em", "fossil_free", 62.0, Quality::Fresh);
        assert_eq!(sent(&mut rx), 0, "no grid part");
    }
}

/// A phase's load is its current over the main fuse's: 15.5 A of
/// `l1` on a 25 A fuse is 0.62; none without a fuse. Two grid meters with no
/// phase parts are two phases.
#[tokio::test]
async fn a_phase_load_is_its_current_over_the_fuse_and_grid_meters_are_phases() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![meter("p1")], true);
    role(c, "p1", "grid", Role::Grid, false);
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(3600.0)),
            read("p1", "l1", "power_measurement", "power", Data::Number(3565.0)),
            read("p1", "l1", "power_measurement", "current", Data::Number(15.5)),
        ],
    );
    let v = live(c, &admin());
    assert!(v["phases"][0].get("load").is_none(), "no fuse: {v}");
    lock(&c.model).main_fuses.insert(
        HOME.into(),
        crate::energy::phases::MainFuse {
            amps: 25,
            phases: 3,
            volts: 230,
        },
    );
    settings_changed(c);
    let v = live(c, &admin());
    assert_eq!(v["phases"][0]["phase"], 1, "{v}");
    assert_eq!(v["phases"][0]["load"], 0.62, "{v}");
    assert_eq!(snapshot(c, HOME).phases[0].load, Some(15.5 / 25.0));

    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            one("m1", "energy_meter", &["energy_meter", "power_measurement"]),
            one("m2", "energy_meter", &["energy_meter", "power_measurement"]),
        ],
        true,
    );
    role(c, "m1", "main", Role::Grid, false);
    role(c, "m2", "main", Role::Grid, false);
    power(c, "m1", "main", 400.0);
    power(c, "m2", "main", 600.0);
    let v = live(c, &admin());
    let mut ws: Vec<(i64, f64)> = v["phases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| (p["phase"].as_i64().unwrap_or(0), p["w"].as_f64().unwrap_or(0.0)))
        .collect();
    ws.sort_by_key(|x| x.0);
    assert_eq!(ws.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2], "{v}");
    assert_eq!(ws.iter().map(|x| x.1).sum::<f64>(), 1000.0, "{v}");
}

/// The home's Energy device takes each phase's load from here,
/// in percent (`phase_load` the most loaded), and the alert of a phase
/// overloaded is listed only with a main fuse and phase currents.
#[tokio::test]
async fn the_energy_device_takes_the_phases_load_in_percent() {
    let h = home().await;
    let c = &h.core;
    crate::energy::device::ensure(c);
    c.module_devices(MODULE, vec![meter("p1")], true);
    role(c, "p1", "grid", Role::Grid, false);
    c.module_readings(
        MODULE,
        vec![
            read("p1", "grid", "power_measurement", "power", Data::Number(3600.0)),
            read("p1", "l1", "power_measurement", "power", Data::Number(3565.0)),
            read("p1", "l1", "power_measurement", "current", Data::Number(15.5)),
        ],
    );
    let now = homesm_base::time::now_ms();
    let f = crate::energy::device::figures(c, HOME, now).await.unwrap();
    assert!(f.phases.is_empty(), "no fuse: {:?}", f.phases);
    assert!(!crate::energy::alerts::Has::of(c, HOME).phases);
    lock(&c.model).main_fuses.insert(
        HOME.into(),
        crate::energy::phases::MainFuse {
            amps: 25,
            phases: 3,
            volts: 230,
        },
    );
    settings_changed(c);
    let f = crate::energy::device::figures(c, HOME, now).await.unwrap();
    assert_eq!(f.phases.len(), 1, "{:?}", f.phases);
    assert_eq!(f.phases[0].0, 1);
    assert!((f.phases[0].1 - 62.0).abs() < 1e-9, "{:?}", f.phases);
    let v = crate::energy::device::values_of(&f, 0);
    assert!(v.contains(&("phase_load", Data::Number(62.0))), "{v:?}");
    assert!(crate::energy::alerts::Has::of(c, HOME).phases);
}

/// (Review B.4) The live topic counts as `GET /energy` does: each role's top
/// level (a grid meter inside the grid meter once), and the consumers' top
/// level for the person (a plug under a circuit they may not see at the
/// top).
#[tokio::test]
async fn each_roles_top_level_and_the_persons_view() {
    let h = home().await;
    let c = &h.core;
    let em = || caps(&["energy_meter", "power_measurement"]);
    c.module_devices(
        MODULE,
        vec![
            device("main", "energy_meter", vec![("main", em())]),
            device("sub", "energy_meter", vec![("main", em())]),
            device("circ", "energy_meter", vec![("main", em())]),
            plug("lamp"),
        ],
        true,
    );
    let ids = ["main", "sub", "circ", "lamp"].map(|d| id_of(c, d));
    let set = |d: &str, e: crate::energy::roles::PartEnergy| {
        if let Some(x) = lock(&c.model).devices.get_mut(d) {
            x.parts.entry("main".into()).or_default().energy = Some(e);
        }
    };
    let up = |d: &str| Some(roles::PartRef::new(d, "main"));
    set(
        &ids[0],
        crate::energy::roles::PartEnergy {
            role: Some(roles::Role::Grid),
            ..Default::default()
        },
    );
    set(
        &ids[1],
        crate::energy::roles::PartEnergy {
            role: Some(roles::Role::Grid),
            parent: up(&ids[0]),
            ..Default::default()
        },
    );
    set(
        &ids[2],
        crate::energy::roles::PartEnergy {
            role: Some(roles::Role::Consumer),
            ..Default::default()
        },
    );
    set(
        &ids[3],
        crate::energy::roles::PartEnergy {
            parent: up(&ids[2]),
            ..Default::default()
        },
    );
    devices_changed(c, None);
    for (d, w) in [("main", 1000.0), ("sub", 400.0), ("circ", 300.0), ("lamp", 100.0)] {
        power(c, d, "main", w);
    }
    let v = live(c, &admin());
    assert_eq!(v["grid"]["w"], 1000.0, "the sub-meter inside the grid once: {v}");
    assert_eq!(v["measured_w"], 300.0, "the plug inside its circuit: {v}");
    let lamp_only = asker(
        "u_lamp",
        Rights {
            devices: [(ids[3].clone(), Right::See)].into(),
            ..Rights::default()
        },
    );
    let v = state(c, &lamp_only);
    assert_eq!(
        v["measured_w"], 100.0,
        "an unseen circuit leaves the plug at the top: {v}"
    );
}

/// (Review nit 6) The live `questions` counts every question waiting, a
/// meter's `replaced` one included, as `GET /energy/roles` lists them.
#[tokio::test]
async fn questions_count_a_replaced_meter_too() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![one("m", "energy_meter", &["energy_meter", "power_measurement"])],
        true,
    );
    let id = id_of(c, "m");
    if let Some(x) = lock(&c.model).devices.get_mut(&id) {
        x.parts.entry("main".into()).or_default().energy = Some(crate::energy::roles::PartEnergy {
            role: Some(roles::Role::Grid),
            new_serial: Some(now_ms()),
            ..Default::default()
        });
    }
    devices_changed(c, None);
    let asked = crate::energy::roles::questions(&lock(&c.model), HOME);
    assert!(asked.iter().any(|q| q.ask == "replaced"), "{asked:?}");
    let v = live(c, &admin());
    assert_eq!(v["questions"], asked.len(), "{v}");
}
