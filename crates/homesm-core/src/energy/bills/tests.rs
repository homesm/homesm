//! Checking a bill through the API: a bill that matches HomeSM to the cent,
//! one 10 % higher with its energy and standing charges and what may explain
//! the difference, a tariff change in the bill's days and after it was
//! entered, days before the first statistics, who enters and who sees, the
//! limits, and the package and a flat's move-out.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};

use super::*;
use crate::api::tests::{As, PASSWORD, call, home, person, session};
use crate::model::{FIRST_HOME, Rights};

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
    .model("Test")
}

fn reading(id: &str, cap: &str, value: &str, data: Data, t: i64) -> Reading {
    Reading::new(id, "main", cap, value, data)
        .at(t)
        .quality(Quality::Fresh)
}

/// A plug's meter counting 100 Wh in each of `hours` hours from `first`.
fn plug_readings(first: i64, hours: i64) -> Vec<Reading> {
    (0..=hours)
        .map(|i| {
            reading(
                "plug",
                "energy_meter",
                "imported",
                Data::Number(1000.0 + 100.0 * i as f64),
                first + i * HOUR - 30 * MINUTE,
            )
        })
        .collect()
}

async fn ask(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Json) {
    let r = call(c, As::Cookie(s), None, method, path, body, &[]).await;
    (r.status, r.json)
}

fn electricity(tariffs: Json) -> Json {
    json!({ "currency": "EUR", "media": { "electricity": { "tariffs": tariffs } } })
}

fn fixed(per_unit: f64, daily: Option<f64>) -> Json {
    let mut t = json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": per_unit } });
    if let Some(d) = daily {
        t["standing_charge"] = json!({ "amount": d, "per": "day" });
    }
    electricity(json!([t]))
}

/// A home in London (summer time in October, UTC+1) with a plug counting
/// 100 Wh an hour for `hours` hours from `first`, priced by `tariffs`; Amy
/// administers it. Answers Amy's session.
async fn plug_home(h: &crate::api::tests::Home, first: &str, hours: i64, tariffs: Json) -> String {
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["onoff", "power_measurement", "energy_meter"],
        )],
        true,
    );
    c.module_readings(MODULE, plug_readings(at(first), hours));
    c.flush(true).await;
    let (st, v) = ask(c, &s, "PUT", "/energy/tariffs", Some(tariffs)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    s
}

async fn enter(c: &Arc<Core>, s: &str, bill: Json) -> Json {
    let (st, v) = ask(c, s, "POST", "/energy/bills", Some(bill)).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    v
}

fn close(v: &Json, x: f64) -> bool {
    v.as_f64().is_some_and(|y| (y - x).abs() < 1e-6)
}

/// The EnergyBill schema of the contract holds a bill as answered.
fn fits(v: &Json) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let bill = &root["components"]["schemas"]["EnergyBill"];
    for k in bill["required"].as_array().unwrap() {
        assert!(v.get(k.as_str().unwrap()).is_some(), "{k} missing: {v}");
    }
    for k in v.as_object().unwrap().keys() {
        assert!(bill["properties"].get(k).is_some(), "{k} not in the contract");
    }
    let check = &root["components"]["schemas"]["EnergyBillCheck"];
    for k in v["check"].as_object().unwrap().keys() {
        assert!(
            check["properties"].get(k).is_some(),
            "check's {k} not in the contract"
        );
    }
}

/// A bill for 13 October that says what HomeSM counted: 2.4 kWh at 0.25 and
/// a day's 0.5, 1.10 in all: no difference and nothing to explain; listed
/// with its check.
#[tokio::test]
async fn a_bill_that_matches_to_the_cent() {
    let h = home().await;
    let s = plug_home(&h, "2026-10-12T23:00:00Z", 24, fixed(0.25, Some(0.5))).await;
    let c = &h.core;
    let v = enter(
        c,
        &s,
        json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13", "amount": 1.1, "note": "October's first" }),
    )
    .await;
    fits(&v);
    let k = &v["check"];
    assert!(close(&k["cost"], 1.1) && close(&k["wh"], 2400.0), "{v}");
    assert_eq!(k["difference"], json!({ "cost": 0.0, "share": 0.0 }), "{v}");
    for reason in [
        "fixed_price_hours",
        "flags",
        "estimated_wh",
        "days_without_data",
        "days_without_tariff",
    ] {
        assert!(k.get(reason).is_none(), "{reason}: {v}");
    }
    assert_eq!(
        (k["from"].as_str(), k["to"].as_str()),
        (Some("2026-10-12T23:00:00.000Z"), Some("2026-10-13T23:00:00.000Z"))
    );
    assert!(v["id"].as_str().is_some_and(|i| i.starts_with("eb_")), "{v}");
    assert_eq!(v["note"], "October's first");
    let (st, list) = ask(c, &s, "GET", "/energy/bills", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list[0]["check"], v["check"], "{list}");
    let (_, none) = ask(c, &s, "GET", "/energy/bills?medium=gas", None).await;
    assert_eq!(none, json!([]));
}

/// A bill 10 % higher than HomeSM's figures, with its energy and standing
/// charges: each difference; and what may explain it: an hour of a gap with
/// a cause (`spread`), hours at a device tariff's fallback, and a lamp's
/// estimated energy.
#[tokio::test]
async fn a_bill_ten_percent_higher_with_the_reasons() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device("lamp", "light", &["onoff"]),
            proto::Device::new(
                "prices",
                vec![Identifier::new("zigbee_ieee", "prices")],
                Availability::Online,
                vec![Part::new(
                    "now",
                    vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
                )],
            )
            .kind("power_grid")
            .model("Test"),
        ],
        true,
    );
    let (lamp, prices) = {
        let m = lock(&c.model);
        (
            m.device_id_for(MODULE, "lamp").cloned().unwrap(),
            m.device_id_for(MODULE, "prices").cloned().unwrap(),
        )
    };
    let (st, v) = ask(
        c,
        &s,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 10 } } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The plug's 24 hours, its reading at 10:30 lost and the silence said
    // (its energy could not be had at 10:15): a gap with a cause.
    let first = at("2026-10-12T23:00:00Z");
    for (i, r) in plug_readings(first, 24).into_iter().enumerate() {
        if i == 13 {
            c.module_readings(
                MODULE,
                vec![
                    Reading::new("plug", "main", "energy_meter", "imported", Data::Null)
                        .at(at("2026-10-13T11:15:00Z"))
                        .quality(Quality::Unavailable),
                ],
            );
            continue;
        }
        c.module_readings(MODULE, vec![r]);
    }
    c.module_readings(
        MODULE,
        vec![reading(
            "lamp",
            "onoff",
            "on",
            Data::Bool(true),
            at("2026-10-13T19:00:00Z"),
        )],
    );
    c.module_readings(
        MODULE,
        vec![reading(
            "lamp",
            "onoff",
            "on",
            Data::Bool(false),
            at("2026-10-13T21:00:00Z"),
        )],
    );
    c.flush(true).await;
    // A device tariff whose device gave no price: every hour at its fallback.
    let (st, v) = ask(
        c,
        &s,
        "PUT",
        "/energy/tariffs",
        Some(electricity(json!([{ "valid_from": null,
            "price": { "kind": "device", "device": prices, "fallback": 0.25 },
            "standing_charge": { "amount": 0.5, "per": "day" } }]))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // HomeSM: 2.42 kWh (20 Wh of the lamp estimated), 0.605 and 0.5: 1.105.
    let v = enter(
        c,
        &s,
        json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13",
                "amount": 1.2155, "energy_kwh": 2.662, "fixed": 0.55 }),
    )
    .await;
    fits(&v);
    let k = &v["check"];
    assert!(close(&k["wh"], 2420.0) && close(&k["cost"], 1.105), "{v}");
    let d = &k["difference"];
    assert!(close(&d["cost"], 0.1105), "{v}");
    assert!(close(&d["share"], 9.1), "{v}");
    assert!(close(&d["energy_kwh"], 0.242), "{v}");
    assert!(close(&d["fixed"], 0.05), "{v}");
    assert!(k["fixed_price_hours"].as_i64().is_some_and(|n| n >= 24), "{v}");
    assert!(k["flags"]["spread"].as_i64().is_some_and(|n| n >= 1), "{v}");
    assert!(close(&k["estimated_wh"], 20.0), "{v}");
}

/// A bill across a tariff change: HomeSM's cost at 0.2 on the 13th and 0.3
/// on the 14th. Entered, then the tariff changed: the check follows it.
#[tokio::test]
async fn a_bill_across_a_tariff_change_and_one_after_it() {
    let h = home().await;
    let s = plug_home(
        &h,
        "2026-10-12T23:00:00Z",
        48,
        electricity(json!([
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } },
            { "valid_from": "2026-10-14", "price": { "kind": "fixed", "per_unit": 0.3 } },
        ])),
    )
    .await;
    let c = &h.core;
    let v = enter(
        c,
        &s,
        json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-14", "amount": 1.2 }),
    )
    .await;
    assert!(close(&v["check"]["cost"], 2.4 * 0.2 + 2.4 * 0.3), "{v}");
    assert!(close(&v["check"]["difference"]["cost"], 0.0), "{v}");
    let (st, t) = ask(c, &s, "PUT", "/energy/tariffs", Some(fixed(0.5, None))).await;
    assert_eq!(st, StatusCode::OK, "{t}");
    let (_, list) = ask(c, &s, "GET", "/energy/bills", None).await;
    assert!(close(&list[0]["check"]["cost"], 4.8 * 0.5), "{list}");
    assert!(
        close(&list[0]["check"]["difference"]["cost"], 1.2 - 2.4),
        "{list}"
    );
}

/// A bill whose first days are before the home's first statistics, and
/// before its first tariff: those days are named.
#[tokio::test]
async fn a_bill_before_the_first_statistics_and_tariff() {
    let h = home().await;
    let s = plug_home(
        &h,
        "2026-10-12T23:00:00Z",
        24,
        electricity(json!([{ "valid_from": "2026-10-12", "price": { "kind": "fixed", "per_unit": 0.25 } }])),
    )
    .await;
    let c = &h.core;
    let v = enter(
        c,
        &s,
        json!({ "medium": "electricity", "from": "2026-10-10", "to": "2026-10-13", "amount": 0.6 }),
    )
    .await;
    let k = &v["check"];
    assert_eq!(k["days_without_data"], 3, "{v}");
    assert_eq!(k["days_without_tariff"], 2, "{v}");
    assert!(close(&k["difference"]["cost"], 0.0), "{v}");
}

/// Entering takes `configure`; seeing a bill takes the home's whole
/// figures: someone who sees the plug alone, in a home whose lamp is
/// counted too, is refused; with a whole-home meter they may see, seen.
#[tokio::test]
async fn who_enters_and_who_sees() {
    let h = home().await;
    let s = plug_home(&h, "2026-10-12T23:00:00Z", 24, fixed(0.25, None)).await;
    let c = &h.core;
    let bill = json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13", "amount": 1 });
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let (st, _) = ask(c, &sb, "POST", "/energy/bills", Some(bill.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "control is not configure");
    let (st, _) = ask(c, &sb, "GET", "/energy/bills", None).await;
    assert_eq!(st, StatusCode::OK, "Bo sees every part");
    c.module_devices(MODULE, vec![device("lamp", "light", &["onoff"])], false);
    let lamp = lock(&c.model).device_id_for(MODULE, "lamp").cloned().unwrap();
    let (st, v) = ask(
        c,
        &s,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 10 } } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::None,
            devices: [(plug.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sc = session(c, &cy);
    let (st, _) = ask(c, &sc, "GET", "/energy/bills", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "the lamp is counted and not Cy's");
    let (st, v) = ask(
        c,
        &s,
        "PATCH",
        &format!("/devices/{plug}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = ask(c, &sc, "GET", "/energy/bills", None).await;
    assert_eq!(st, StatusCode::OK, "Cy sees the whole-home meter");
    let v = enter(c, &s, bill).await;
    let id = v["id"].as_str().unwrap();
    let (st, _) = ask(c, &sb, "DELETE", &format!("/energy/bills/{id}"), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = ask(c, &s, "DELETE", &format!("/energy/bills/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = ask(c, &s, "DELETE", &format!("/energy/bills/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, changes) = ask(c, &s, "GET", "/changes?limit=5", None).await;
    let what: Vec<&str> = changes["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["what"].as_str())
        .collect();
    assert!(
        what.starts_with(&["energy_bill.removed", "energy_bill.added"]),
        "{changes}"
    );
}

/// The limits: a `to` after today, more than 400 days, a medium not checked
/// yet, an unknown field; the 501st bill.
#[tokio::test]
async fn the_limits_of_a_bill() {
    let h = home().await;
    let s = plug_home(&h, "2026-10-12T23:00:00Z", 1, fixed(0.25, None)).await;
    let c = &h.core;
    let tomorrow = {
        let m = lock(&c.model);
        date(m.tz_of(FIRST_HOME).local_day(now_ms()) + 1)
    };
    for (bill, field) in [
        (
            json!({ "medium": "electricity", "from": "2026-10-13", "to": tomorrow, "amount": 1 }),
            "/to",
        ),
        (
            json!({ "medium": "electricity", "from": "2025-09-01", "to": "2026-10-06", "amount": 1 }),
            "/to",
        ),
        (
            json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-12", "amount": 1 }),
            "/to",
        ),
        (
            json!({ "medium": "gas", "from": "2026-10-13", "to": "2026-10-13", "amount": 1 }),
            "/medium",
        ),
        (
            json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13" }),
            "/amount",
        ),
        (
            json!({ "medium": "electricity", "from": "2026-02-30", "to": "2026-10-13", "amount": 1 }),
            "/from",
        ),
        (
            json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13", "amount": 1, "vat": 20 }),
            "/vat",
        ),
        (
            json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13", "amount": 1, "note": "x".repeat(201) }),
            "/note",
        ),
    ] {
        let (st, e) = ask(c, &s, "POST", "/energy/bills", Some(bill.clone())).await;
        assert_eq!(
            (st, e["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field)),
            "{bill}: {e}"
        );
    }
    // 400 days is the most; with 499 more, the home holds 500.
    let v = enter(
        c,
        &s,
        json!({ "medium": "electricity", "from": "2025-09-01", "to": "2026-10-05", "amount": 1 }),
    )
    .await;
    assert!(v["check"]["wh"].is_number(), "{v}");
    c.db.call(|dbs| {
        let first = parse_date("2026-01-01").unwrap();
        for i in 0..499 {
            let b = Bill {
                id: format!("eb_test{i}"),
                medium: ELECTRICITY.into(),
                from: first,
                to: first,
                amount: 1.0,
                energy_kwh: None,
                fixed: None,
                note: None,
                added: 0,
                by: None,
            };
            write(&dbs.home, FIRST_HOME, &b)?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let (st, e) = ask(
        c,
        &s,
        "POST",
        "/energy/bills",
        Some(json!({ "medium": "electricity", "from": "2026-10-13", "to": "2026-10-13", "amount": 1 })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict")),
        "{e}"
    );
}

/// A home's package carries its bills, a line each.
#[tokio::test]
async fn the_package_carries_bills() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    let at = |p: &str| format!("/homes/{fid}/api{p}");
    let (st, v) = ask(c, &s, "PUT", &at("/energy/tariffs"), Some(fixed(0.3, None))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = ask(
        c,
        &s,
        "POST",
        &at("/energy/bills"),
        Some(json!({ "medium": "electricity", "from": "2026-10-01", "to": "2026-10-31", "amount": 42.5, "energy_kwh": 140 })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["id"].as_str().unwrap().to_owned();
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "GET",
        &at("/package"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let lines: Vec<Json> = r
        .text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let bill = lines
        .iter()
        .find_map(|l| l.get("energy_bill"))
        .expect("the bill's line");
    assert_eq!(
        (
            bill["document"]["id"].as_str(),
            bill["document"]["amount"].as_f64()
        ),
        (Some(id.as_str()), Some(42.5)),
        "{bill}"
    );
    assert!(
        crate::energy::bills::Bill::of(&bill["document"]).is_some(),
        "read back as a package brings it in"
    );
    // A home removed takes its bills along.
    let (st, _) = ask(c, &s, "DELETE", &format!("/installation/homes/{fid}"), None).await;
    assert!(st.is_success());
    let f = fid.clone();
    let rows: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_bill WHERE home = ?1", [f], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "a home removed takes its bills");
}

/// A flat's move-out takes its bills away.
#[tokio::test]
async fn a_move_out_takes_the_bills() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (st, i) = ask(
        c,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    let (st, inv) = ask(
        c,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Rita" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let a = call(
        c,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"], "user": "rita", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::CREATED, "{}", a.json);
    let sr = a.cookie.unwrap();
    let (st, v) = ask(c, &sr, "PUT", "/energy/tariffs", Some(fixed(0.3, None))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let v = enter(
        c,
        &sr,
        json!({ "medium": "electricity", "from": "2026-10-01", "to": "2026-10-31", "amount": 42.5, "energy_kwh": 140 }),
    )
    .await;
    assert!(v["id"].as_str().is_some(), "{v}");
    let (st, op) = ask(c, &sr, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = op["id"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        if lock(&c.ops).get(&op).is_some_and(|o| o.is_final()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let f = fid.clone();
    let rows: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_bill WHERE home = ?1", [f], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "the move-out takes the flat's bills");
}

/// The check alone: the reasons left out at 0, a credit's share by its
/// size, the standing charges' difference against none.
#[test]
fn the_check_says_only_what_is_not_zero() {
    let b = Bill {
        id: "eb_x".into(),
        medium: ELECTRICITY.into(),
        from: 0,
        to: 0,
        amount: -10.0,
        energy_kwh: None,
        fixed: Some(2.0),
        note: None,
        added: 0,
        by: None,
    };
    let a = json!({ "from": "a", "to": "b", "measured_wh": 1000.0, "estimated_wh": 0.0, "cost": -8.0,
                    "energy_cost": -8.0, "fixed_price_hours": 0, "days": [{ "measured_wh": 1000.0, "estimated_wh": 0.0 }] });
    let v = check_of(&b, &a, 0);
    assert_eq!(
        v["difference"],
        json!({ "cost": -2.0, "share": -20.0, "fixed": 2.0 }),
        "{v}"
    );
    for k in [
        "fixed_price_hours",
        "flags",
        "estimated_wh",
        "days_without_data",
        "days_without_tariff",
        "fixed_cost",
    ] {
        assert!(v.get(k).is_none(), "{k}: {v}");
    }
}
