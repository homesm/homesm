//! The home's Energy device (device.rs): made for every home, once, never
//! counted in energy and never removed; its figures, today's and the
//! month's from the closed days and today, written on a 5 % move at most
//! every 10 s; above usual unknown while usual is not known; the meters of
//! the whole home not heard for an hour; water running, as the live topic
//! counts it.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, SECOND, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use rusqlite::params;
use serde_json::json;

use super::device::{self, CAP, Figures, Gate, MODULE, PART};
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Place, Rights};

const ZIGBEE: &str = "zigbee";

/// The parts given the role `consumer` (a lone meter is asked its role
/// until then, energy/roles.rs).
fn consumers(c: &Core, ids: &[&str]) {
    let mut m = lock(&c.model);
    for id in ids {
        m.devices
            .get_mut(*id)
            .unwrap()
            .parts
            .entry("main".into())
            .or_default()
            .energy = Some(crate::energy::roles::PartEnergy {
            role: Some(crate::energy::roles::Role::Consumer),
            ..Default::default()
        });
    }
}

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

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(ZIGBEE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// Hourly rows of a total: (start, energy in the hour).
async fn hourly(c: &Arc<Core>, value: i64, rows: Vec<(i64, f64)>) {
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
}

fn energy_devices(c: &Core) -> Vec<(String, String, Option<String>)> {
    let m = lock(&c.model);
    let mut v: Vec<_> = m
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .map(|d| (d.home.clone(), d.kind.clone(), d.place.clone()))
        .collect();
    v.sort();
    v
}

fn add_home(c: &Core, id: &str) {
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: "home".into(),
            parent: None,
            order: 1,
            icon: None,
            home: id.into(),
        },
    );
}

/// The first run's home and a home added have their Energy device in the
/// first answer after them, not only once the device task looks again; and
/// only one, made again by nothing.
#[tokio::test]
async fn a_home_has_its_energy_device_from_the_first_answer_on() {
    let dir = std::env::temp_dir().join(format!("homesm-energy-first-{}", homesm_base::ids::random(8)));
    let core = Core::open(crate::core::Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: true,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    let h = crate::api::tests::Home { core, dir };
    let c = h.core.clone();
    let body = json!({
        "home_name": "Our home",
        "time_zone": "Europe/London",
        "person": { "name": "Amy", "user": "amy", "password": crate::api::tests::PASSWORD },
    });
    let r = call(&c, As::Nobody, None, "POST", "/system/setup", Some(body), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // A new home starts with energy off: no Energy device (energy/switch.rs).
    assert!(device::of_home(&lock(&c.model), "p_home").is_none(), "off: none");
    let s = session(&c, "u_amy");
    let r = call(
        &c,
        As::Cookie(&s),
        None,
        "PATCH",
        "/system",
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["energy_on"], json!(true), "{}", r.json);
    assert!(
        device::of_home(&lock(&c.model), "p_home").is_some(),
        "made when energy is turned on"
    );
    let r = call(&c, As::Cookie(&s), None, "GET", "/devices", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let listed = |j: &serde_json::Value| {
        j.as_array()
            .unwrap()
            .iter()
            .filter(|d| d["kind"] == json!("home_energy"))
            .count()
    };
    assert_eq!(listed(&r.json), 1, "{}", r.json);
    let r = call(
        &c,
        As::Cookie(&s),
        None,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    assert!(
        device::of_home(&lock(&c.model), &flat).is_none(),
        "a home added starts off"
    );
    let r = call(
        &c,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/homes/{flat}/api/system"),
        Some(json!({ "energy_on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        device::of_home(&lock(&c.model), &flat).is_some(),
        "made when energy is turned on there"
    );
    assert_eq!(device::ensure(&c), 0, "nothing is made again");
    assert_eq!(energy_devices(&c).len(), 2);
}

#[tokio::test]
async fn the_energy_device_is_made_for_every_home_once_in_no_room_never_removed_nor_counted() {
    let h = home().await;
    let c = h.core.clone();
    assert_eq!(device::ensure(&c), 1);
    assert_eq!(device::ensure(&c), 0, "once");
    assert_eq!(
        energy_devices(&c),
        vec![("p_home".into(), "home_energy".into(), Some("p_home".into()))],
        "in the whole home, in no room"
    );
    // A home added gets its own once energy is on there, and the first
    // keeps its.
    add_home(&c, "p_flat");
    assert_eq!(device::ensure(&c), 0, "energy off in it: none");
    lock(&c.model).energy.set("p_flat", true, 0);
    assert_eq!(device::ensure(&c), 1);
    assert_eq!(energy_devices(&c).len(), 2);
    let a = person(&c, "amy", Rights::administrator()).await;
    let s = session(&c, &a);
    let id = device::of_home(&lock(&c.model), "p_home").unwrap();
    // It cannot be removed, only hidden.
    let r = call(
        &c,
        As::Cookie(&s),
        None,
        "DELETE",
        &format!("/devices/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // Never counted: not in `GET /energy`'s parts nor among what could be
    // estimated, with figures of its own written.
    c.module_readings(
        MODULE,
        vec![proto::Reading::new("p_home", PART, CAP, "energy_today", Data::Number(5000.0)).at(now_ms())],
    );
    let r = call(&c, As::Cookie(&s), None, "GET", "/energy", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let named = |k: &str| {
        r.json[k]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["device"] == json!(id))
    };
    assert!(!named("parts") && !named("unmetered"), "{}", r.json);
    assert_eq!(r.json["measured_wh"], json!(0.0));
    // The Homes summary does not count it among the devices to look after.
    let m = lock(&c.model);
    let d = m.devices.get(&id).unwrap();
    assert!(crate::moving::own_module(&d.module));
    assert!(crate::host::own_id(MODULE));
}

#[test]
fn written_at_most_every_10_s_and_only_on_a_5_percent_move() {
    let mut g = Gate::default();
    let t = 1_000_000;
    let v = |x: f64| vec![("energy_today", Data::Number(x))];
    // The first is written.
    assert_eq!(g.pass(v(1000.0), t).0.len(), 1);
    // 4.9 % is no move; 5 % is.
    assert!(g.pass(v(1049.0), t + 20 * SECOND).0.is_empty());
    assert_eq!(g.pass(v(1050.0), t + 20 * SECOND).0.len(), 1);
    // A move within 10 s of the last write waits, and says until when.
    let (w, due) = g.pass(v(2000.0), t + 25 * SECOND);
    assert!(w.is_empty());
    assert_eq!(due, Some(t + 30 * SECOND));
    assert_eq!(g.pass(v(2000.0), t + 30 * SECOND).0, v(2000.0));
    // Unknown and back, and crossing zero, are moves whatever their size.
    let n = |d: Data| vec![("cost_today", d)];
    assert_eq!(g.pass(n(Data::Number(0.01)), t).0.len(), 1);
    assert_eq!(g.pass(n(Data::Number(-0.01)), t + 11 * SECOND).0.len(), 1);
    assert_eq!(g.pass(n(Data::Null), t + 22 * SECOND).0.len(), 1);
    assert_eq!(g.pass(n(Data::Number(-0.01)), t + 33 * SECOND).0.len(), 1);
    // A count is written on any change.
    let k = |x: f64| vec![("active_alerts", Data::Number(x))];
    assert_eq!(g.pass(k(40.0), t).0.len(), 1);
    assert_eq!(g.pass(k(41.0), t + 11 * SECOND).0.len(), 1);
}

#[tokio::test]
async fn today_and_the_month_from_the_closed_days_and_today_kept_until_what_they_rest_on_changes() {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    let plug = id_of(&c, "m1");
    consumers(&c, &[&plug]);
    let value = lock(&c.model)
        .value_id(&(
            plug.clone(),
            "main".into(),
            "energy_meter".into(),
            "imported".into(),
        ))
        .0;
    let now = now_ms();
    let tz = lock(&c.model).tz_of("p_home").clone();
    let midnight = tz.at_day_time(tz.local_day(now), 0);
    let first = crate::helpers::period_start(&tz, "month", now);
    let mut rows = vec![
        (midnight - midnight.rem_euclid(HOUR), 300.0),
        (first - 3 * HOUR, 9000.0),
    ];
    let closed = midnight > first;
    if closed {
        rows.push((first + HOUR, 1200.0));
    }
    hourly(&c, value, rows).await;
    let f = device::figures(&c, "p_home", now).await.unwrap();
    assert_eq!(f.energy_today, Some(300.0));
    assert_eq!(
        f.energy_month,
        Some(if closed { 1500.0 } else { 300.0 }),
        "the month before it not counted"
    );
    assert_eq!(f.above_usual, None, "unknown while usual is not known");
    // The closed days are kept: a row written into one is not read again
    // until what they rest on changes.
    if closed {
        hourly(&c, value, vec![(first + 2 * HOUR, 500.0)]).await;
        let f = device::figures(&c, "p_home", now).await.unwrap();
        assert_eq!(f.energy_month, Some(1500.0));
        lock(&c.model)
            .tariffs
            .set("p_home", Some(super::tariffs::fixed(0.20, "EUR", None)));
        let f = device::figures(&c, "p_home", now).await.unwrap();
        assert_eq!(f.energy_month, Some(2000.0));
        assert_eq!(f.cost_month, Some(0.4));
        assert_eq!(f.currency.as_deref(), Some("EUR"));
        assert_eq!(f.price_now, Some(0.2));
    }
    // Its values: above usual unknown, the rest as worked out.
    device::tick(&c, now).await;
    let m = lock(&c.model);
    let v = |value: &str| {
        m.values
            .get(&(
                device::of_home(&m, "p_home").unwrap(),
                PART.into(),
                CAP.into(),
                value.into(),
            ))
            .cloned()
            .unwrap()
    };
    assert_eq!(v("above_usual").quality, Quality::Unknown);
    assert_eq!(v("energy_today").data, Data::Number(300.0));
    assert_eq!(v("meters_silent").data, Data::Number(0.0));
}

#[tokio::test]
async fn a_meter_of_the_whole_home_not_heard_for_60_minutes_or_unavailable_is_silent() {
    let h = home().await;
    let c = h.core.clone();
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    let id = id_of(&c, "m1");
    let now = now_ms();
    let heard = |at: i64| {
        c.module_readings(
            ZIGBEE,
            vec![proto::Reading::new("m1", "main", "energy_meter", "imported", Data::Number(1.0)).at(at)],
        );
    };
    heard(now - 61 * MINUTE);
    // Not a meter of the whole home: not counted.
    assert!(device::silent_meters(&lock(&c.model), "p_home", now).is_empty());
    lock(&c.model)
        .devices
        .get_mut(&id)
        .unwrap()
        .parts
        .entry("main".into())
        .or_default()
        .energy = Some(crate::energy::roles::PartEnergy {
        role: Some(crate::energy::roles::Role::Grid),
        ..Default::default()
    });
    let silent = device::silent_meters(&lock(&c.model), "p_home", now);
    assert_eq!(silent, vec![((id.clone(), "main".into()), Some(now - MINUTE))]);
    heard(now - 59 * MINUTE);
    assert!(device::silent_meters(&lock(&c.model), "p_home", now).is_empty());
    // Unavailable: silent at once, since when the task first sees it.
    let mut gone = meter("m1");
    gone.availability = Availability::Offline;
    c.module_devices(ZIGBEE, vec![gone], true);
    assert_eq!(
        device::silent_meters(&lock(&c.model), "p_home", now),
        vec![((id, "main".into()), None)]
    );
    let _ = Figures::default();
}

#[tokio::test]
async fn an_energy_part_on_the_energy_device_is_never_counted() {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    // The Energy device given an energy meter of its own, with rows: still
    // nothing of it is counted.
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "p_home",
                vec![Identifier::new("vendor", "energy:p_home")],
                Availability::Online,
                vec![
                    Part::new(PART, vec![PartCapability::new(CAP)]),
                    Part::new("meter", vec![PartCapability::new("energy_meter")]),
                ],
            )
            .kind("home_energy")
            .service(true),
        ],
        false,
    );
    let id = device::of_home(&lock(&c.model), "p_home").unwrap();
    let value = lock(&c.model)
        .value_id(&(
            id.clone(),
            "meter".into(),
            "energy_meter".into(),
            "imported".into(),
        ))
        .0;
    let now = now_ms();
    let tz = lock(&c.model).tz_of("p_home").clone();
    let midnight = tz.at_day_time(tz.local_day(now), 0);
    hourly(&c, value, vec![(midnight - midnight.rem_euclid(HOUR), 4000.0)]).await;
    let a = person(&c, "amy", Rights::administrator()).await;
    let s = session(&c, &a);
    let r = call(&c, As::Cookie(&s), None, "GET", "/energy", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["measured_wh"], json!(0.0), "{}", r.json);
    assert!(
        !r.json["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["device"] == json!(id))
    );
}

#[tokio::test]
async fn the_energy_device_is_seen_with_the_home_s_meter_else_with_every_part_it_counts() {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    c.module_devices(ZIGBEE, vec![meter("m1"), meter("m2")], true);
    let (m1, m2) = (id_of(&c, "m1"), id_of(&c, "m2"));
    consumers(&c, &[&m1, &m2]);
    let energy = device::of_home(&lock(&c.model), "p_home").unwrap();
    // Given the Energy device itself, and some of the parts.
    let given = |ds: &[&str]| Rights {
        home: crate::model::Right::None,
        devices: std::iter::once(energy.as_str())
            .chain(ds.iter().copied())
            .map(|d| (d.to_owned(), crate::model::Right::See))
            .collect(),
        ..Rights::default()
    };
    let sees = |r: &Rights| lock(&c.model).right_of(Some("u_bob"), r, &energy) >= crate::model::Right::See;
    // No meter of the home: only with every part it counts.
    assert!(!sees(&given(&[&m1])), "not every part");
    assert!(sees(&given(&[&m1, &m2])), "every part it counts");
    // With the home's meter: who sees that part.
    lock(&c.model)
        .devices
        .get_mut(&m2)
        .unwrap()
        .parts
        .entry("main".into())
        .or_default()
        .energy = Some(crate::energy::roles::PartEnergy {
        role: Some(crate::energy::roles::Role::Grid),
        ..Default::default()
    });
    assert!(sees(&given(&[&m2])), "the grid part");
    assert!(!sees(&given(&[&m1])), "another part");
    assert!(sees(&Rights::administrator()), "an administrator always");
}

#[tokio::test]
async fn the_energy_device_stays_in_its_home_and_in_no_room() {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    let a = person(&c, "amy", Rights::administrator()).await;
    let s = session(&c, &a);
    let id = device::of_home(&lock(&c.model), "p_home").unwrap();
    let patch = |body: serde_json::Value| {
        let (c, s, id) = (c.clone(), s.clone(), id.clone());
        async move {
            call(
                &c,
                As::Cookie(&s),
                None,
                "PATCH",
                &format!("/devices/{id}"),
                Some(body),
                &[],
            )
            .await
        }
    };
    let r = patch(json!({ "place": "p_hall" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    add_home(&c, "p_flat");
    let r = patch(json!({ "home": "p_flat" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = patch(json!({ "name": "Our energy", "hidden": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let m = lock(&c.model);
    let d = m.devices.get(&id).unwrap();
    assert_eq!(
        (d.home.as_str(), d.place.as_deref(), d.hidden),
        ("p_home", Some("p_home"), true)
    );
}

#[tokio::test]
async fn the_usual_s_days_are_read_once_and_kept() {
    let h = home().await;
    let c = h.core.clone();
    c.module_devices(ZIGBEE, vec![meter("m1")], true);
    let plug = id_of(&c, "m1");
    consumers(&c, &[&plug]);
    let value = lock(&c.model)
        .value_id(&(
            plug.clone(),
            "main".into(),
            "energy_meter".into(),
            "imported".into(),
        ))
        .0;
    let tz = lock(&c.model).tz_of("p_home").clone();
    let day = tz.local_day(now_ms());
    let hour = |d: i64, k: i64| {
        let m = tz.at_day_time(d, 0);
        m - m.rem_euclid(HOUR) + HOUR + k * HOUR
    };
    // The same weekday 1, 2 and 3 weeks before: 1, 2 and 3 kWh by 12:00.
    hourly(
        &c,
        value,
        vec![
            (hour(day - 7, 2), 1000.0),
            (hour(day - 14, 2), 2000.0),
            (hour(day - 21, 2), 3000.0),
        ],
    )
    .await;
    let p = device::as_home(&lock(&c.model), "p_home");
    let mut kept = crate::energy::usual::Kept::new();
    let u = crate::energy::usual::of_day_kept(&c, &p, &tz, (day, 12 * HOUR, now_ms()), &mut kept)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u.wh(), 2000.0, "the median of the three days");
    assert!(!kept.is_empty());
    // A closed day is not read again: a row written into one changes nothing.
    hourly(&c, value, vec![(hour(day - 7, 3), 5000.0)]).await;
    let again = crate::energy::usual::of_day_kept(&c, &p, &tz, (day, 12 * HOUR, now_ms()), &mut kept)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.wh(), 2000.0);
    let _ = MINUTE;
}

/// Water running is the live topic's (energy/live.rs): unknown in a home
/// with no water part, 0 minutes while a water meter's water does not run,
/// and written as a count is, at each change.
#[tokio::test]
async fn water_running_is_the_live_topic_s_minutes_unknown_without_a_water_part() {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    let now = now_ms();
    let f = device::figures(&c, "p_home", now).await.unwrap();
    assert_eq!(f.water, None, "no water part");
    let v = device::values_of(&f, 0);
    assert!(v.contains(&("water_continuous_minutes", Data::Null)), "{v:?}");
    // Another home, with a water meter from the start.
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    c.module_devices(
        ZIGBEE,
        vec![
            proto::Device::new(
                "w1",
                vec![Identifier::new("zigbee_ieee", "w1")],
                Availability::Online,
                vec![Part::new("main", vec![PartCapability::new("water_meter")])],
            )
            .kind("water_meter")
            .model("Test"),
        ],
        true,
    );
    let f = device::figures(&c, "p_home", now).await.unwrap();
    assert_eq!(f.water, Some((0, None)), "a water meter whose water does not run");
    let v = device::values_of(&f, 0);
    assert!(
        v.contains(&("water_continuous_minutes", Data::Number(0.0))),
        "{v:?}"
    );
    let running = Figures {
        water: Some((31, Some(now - 31 * MINUTE))),
        ..f
    };
    assert!(device::values_of(&running, 0).contains(&("water_continuous_minutes", Data::Number(31.0))));
    // A count: one minute more is written, as `meters_silent` is.
    assert!(device::moved(
        "water_continuous_minutes",
        &Data::Number(31.0),
        &Data::Number(32.0)
    ));
}

/// The later values: the capacity fee's peak, projection and
/// threshold in kW, the most loaded phase and solar against its forecast in
/// percent, the budget left and projected; a home without the thing has none
/// of its values written, and one that loses it has them unknown.
#[test]
fn the_later_values_are_written_only_where_the_home_has_the_thing() {
    let f = Figures {
        capacity: Some(device::CapacityNow {
            peak_kw: 6.9,
            running: Some((0, HOUR, 6.8123, 6.6)),
        }),
        phases: vec![(1, 62.0), (2, 104.4), (3, 12.0)],
        solar_vs_forecast: Some(0.4),
        budget: Some((Some(8.3), Some(34.1))),
        ..Figures::default()
    };
    let v = device::values_of(&f, 0);
    for x in [
        ("capacity_peak", Data::Number(6.9)),
        ("capacity_projected", Data::Number(6.812)),
        ("capacity_threshold", Data::Number(6.6)),
        ("phase_load", Data::Number(104.0)),
        ("solar_vs_forecast", Data::Number(40.0)),
        ("budget_left", Data::Number(8.3)),
        ("budget_projected", Data::Number(34.1)),
    ] {
        assert!(v.contains(&x), "{x:?} in {v:?}");
    }
    // None of them is written in a home that has none of the things.
    let mut g = Gate::default();
    let t = 1_000_000;
    let (w, _) = g.pass(device::values_of(&Figures::default(), 0), t);
    for name in device::OPTIONAL {
        assert!(w.iter().all(|(n, _)| *n != name), "{name} in {w:?}");
    }
    assert!(w.iter().any(|(n, _)| *n == "energy_today"), "{w:?}");
    // Once the home has them they are written; when it loses one, unknown.
    let (w, _) = g.pass(device::values_of(&f, 0), t + 20 * SECOND);
    assert_eq!(
        w.iter().filter(|(n, _)| device::OPTIONAL.contains(n)).count(),
        7,
        "{w:?}"
    );
    let lost = Figures {
        phases: Vec::new(),
        ..f
    };
    let (w, _) = g.pass(device::values_of(&lost, 0), t + 40 * SECOND);
    assert!(w.contains(&("phase_load", Data::Null)), "{w:?}");
    // The catalogue has each, optional.
    let cap: serde_json::Value = serde_saphyr::from_str(include_str!(
        "../../../../contracts/capabilities/home_energy.yaml"
    ))
    .unwrap();
    for name in device::OPTIONAL {
        let x = cap["values"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == name)
            .unwrap_or_else(|| panic!("{name}"));
        assert_eq!(x["optional"], true, "{name}");
    }
}

/// A home with a grid meter and, if asked, solar panels and a battery: the
/// values its hourly sums are written under, by the device and value.
async fn home_of(devices: &[(&str, &str, &str)]) -> (crate::api::tests::Home, Arc<Core>) {
    let h = home().await;
    let c = h.core.clone();
    device::ensure(&c);
    let list = devices.iter().map(|(id, kind, _)| {
        let mut caps = vec![PartCapability::new("energy_meter").with_values(&["exported"])];
        if *kind == "home_battery" {
            caps.push(PartCapability::new("energy_storage"));
        }
        proto::Device::new(
            *id,
            vec![Identifier::new("zigbee_ieee", *id)],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .kind(*kind)
        .model("Test")
    });
    c.module_devices(ZIGBEE, list.collect(), true);
    let amy = person(&c, "amy", Rights::administrator()).await;
    let amy = session(&c, &amy);
    for (id, _, role) in devices {
        let r = call(
            &c,
            As::Cookie(&amy),
            None,
            "PATCH",
            &format!("/devices/{}", id_of(&c, id)),
            Some(json!({ "parts": { "main": { "energy": { "role": role } } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{id}: {}", r.json);
    }
    // Cheap by night, dear by day.
    let r = call(
        &c,
        As::Cookie(&amy),
        None,
        "PUT",
        "/energy/tariffs",
        Some(
            json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [{
            "valid_from": null,
            "price": { "kind": "time_of_use", "holidays_as_weekend": false, "bands": [
                { "days": "every_day", "from": "00:00", "to": "07:00", "per_unit": 0.1 },
                { "days": "every_day", "from": "07:00", "to": "24:00", "per_unit": 0.3 },
            ] },
        }] } } }),
        ),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    (h, c)
}

/// Thursday 26 November 2026 at 14:00 in the home's time zone.
const THURSDAY: &str = "2026-11-26T14:00:00Z";

/// One hour of a day by the meters, in Wh.
#[derive(Clone, Copy, Default)]
struct Flow {
    drawn: f64,
    returned: f64,
    sun: f64,
    into_battery: f64,
    from_battery: f64,
}

/// A day `weeks` before [`THURSDAY`] (0: itself, until 14:00) as its meters
/// counted it.
async fn day_was(c: &Arc<Core>, weeks: i64, flow: impl Fn(u32) -> Flow + Copy) {
    use super::usual_tests::{day_of, day_rows};
    let day = day_of(c, THURSDAY) - 7 * weeks;
    let until = if weeks == 0 { 14 } else { 24 };
    type Of = fn(Flow) -> f64;
    let meters: [(&str, &str, Of); 5] = [
        ("mains", "imported", |f| f.drawn),
        ("mains", "exported", |f| f.returned),
        ("pv", "exported", |f| f.sun),
        ("bat", "imported", |f| f.into_battery),
        ("bat", "exported", |f| f.from_battery),
    ];
    for (id, value, of) in meters {
        let d = id_of(c, id);
        if d.is_empty() {
            continue;
        }
        let v = lock(&c.model)
            .value_id(&(d, "main".into(), "energy_meter".into(), value.into()))
            .0;
        day_rows(c, v, day, |hour| (hour < until).then(|| of(flow(hour)))).await;
    }
}

/// How far today is above usual, and whether the alert would fire at its
/// 50 %, for someone who turned it on.
async fn above_and_alert(c: &Arc<Core>) -> (f64, bool) {
    let now = super::usual_tests::at(THURSDAY);
    let f = device::figures(c, "p_home", now).await.unwrap();
    let r = call(
        c,
        As::Cookie(&session(c, "u_amy")),
        None,
        "PUT",
        "/energy/alerts/far_above_usual/mine",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(f.from_ten && f.usual_wh.unwrap() >= 1000.0, "{f:?}");
    let fired = super::alerts::evaluate(c, "p_home", &f, now).await;
    (f.above_usual.unwrap(), fired > 0)
}

/// What the home uses each hour, in Wh.
const USED: f64 = 500.0;

/// A sunny hour from 8:00 on: the roof covers what the home uses and
/// returns as much again.
fn sunny(hour: u32) -> Flow {
    if (8..16).contains(&hour) {
        Flow {
            sun: 2.0 * USED,
            returned: USED,
            ..Flow::default()
        }
    } else {
        cloudy(hour)
    }
}

/// An hour with no sun: all from the grid.
fn cloudy(_: u32) -> Flow {
    Flow {
        drawn: USED,
        ..Flow::default()
    }
}

const PANELS: [(&str, &str, &str); 2] = [("mains", "grid_meter", "grid"), ("pv", "solar_inverter", "solar")];

#[tokio::test]
async fn a_cloudy_day_after_sunny_ones_is_not_above_usual_where_there_are_panels() {
    let (_h, c) = home_of(&PANELS).await;
    for w in 1..=6 {
        day_was(&c, w, sunny).await;
    }
    day_was(&c, 0, cloudy).await;
    // Its cost is well above: 0.7 + 7 h at 0.3 against 1 h of it.
    let f = device::figures(&c, "p_home", super::usual_tests::at(THURSDAY))
        .await
        .unwrap();
    assert!(f.cost_today.unwrap() > 1.3, "{f:?}");
    let (above, fired) = above_and_alert(&c).await;
    assert!(above.abs() < 0.01, "{above}");
    assert!(!fired);
}

#[tokio::test]
async fn a_day_that_uses_far_more_is_above_usual_though_the_sun_paid_for_it() {
    let (_h, c) = home_of(&PANELS).await;
    for w in 1..=6 {
        day_was(&c, w, cloudy).await;
    }
    // The whole roof used at home: twice the energy from 8:00 on for less
    // money than usual.
    day_was(&c, 0, |hour| Flow {
        returned: 0.0,
        ..sunny(hour)
    })
    .await;
    let (above, fired) = above_and_alert(&c).await;
    // 8 h of 0.5 kWh and 6 h of 1 kWh against 14 h of 0.5 kWh.
    assert!((above - 300.0 / 7.0).abs() < 0.01, "{above}");
    assert!(!fired, "below its 50 %");
    let more = |hour| Flow {
        returned: 0.0,
        sun: 3.0 * USED,
        drawn: if hour < 8 { USED } else { 0.0 },
        ..Flow::default()
    };
    day_was(
        &c,
        0,
        move |hour| if hour < 8 { cloudy(hour) } else { more(hour) },
    )
    .await;
    lock(&c.energy_device.homes).clear();
    let (above, fired) = above_and_alert(&c).await;
    assert!((above - 600.0 / 7.0).abs() < 0.01, "{above}");
    assert!(fired);
}

#[tokio::test]
async fn a_home_that_got_its_panels_between_the_days_compared_is_not_above_usual() {
    let (_h, c) = home_of(&PANELS).await;
    for w in 3..=6 {
        day_was(&c, w, cloudy).await;
    }
    for w in 1..=2 {
        day_was(&c, w, sunny).await;
    }
    for today in [sunny, cloudy] {
        day_was(&c, 0, today).await;
        lock(&c.energy_device.homes).clear();
        let (above, fired) = above_and_alert(&c).await;
        assert!(above.abs() < 0.01, "{above}");
        assert!(!fired);
    }
}

#[tokio::test]
async fn a_battery_alone_makes_it_the_energy_too() {
    let (_h, c) = home_of(&[
        ("mains", "grid_meter", "grid"),
        ("bat", "home_battery", "battery"),
    ])
    .await;
    // Filled in the cheap hours, it carries the day.
    for w in 1..=6 {
        day_was(&c, w, |hour| {
            if hour < 7 {
                Flow {
                    drawn: 2.0 * USED,
                    into_battery: USED,
                    ..Flow::default()
                }
            } else if hour < 14 {
                Flow {
                    from_battery: USED,
                    ..Flow::default()
                }
            } else {
                cloudy(hour)
            }
        })
        .await;
    }
    // It stood still today: twice the cost, the same energy.
    day_was(&c, 0, cloudy).await;
    let (above, fired) = above_and_alert(&c).await;
    assert!(above.abs() < 0.01, "{above}");
    assert!(!fired);
}

#[tokio::test]
async fn a_home_without_either_is_compared_by_its_cost() {
    let (_h, c) = home_of(&[("mains", "grid_meter", "grid")]).await;
    // 2 kWh in the night, 1 kWh by day: 0.5 a day by 14:00.
    let night = |hour: u32| Flow {
        drawn: match hour {
            2 => 2000.0,
            9 => 1000.0,
            _ => 0.0,
        },
        ..Flow::default()
    };
    for w in 1..=6 {
        day_was(&c, w, night).await;
    }
    // The other way round: the same energy for 0.7.
    day_was(&c, 0, |hour| Flow {
        drawn: match hour {
            2 => 1000.0,
            9 => 2000.0,
            _ => 0.0,
        },
        ..Flow::default()
    })
    .await;
    let (above, fired) = above_and_alert(&c).await;
    assert!((above - 40.0).abs() < 0.01, "{above}");
    assert!(!fired);
}
