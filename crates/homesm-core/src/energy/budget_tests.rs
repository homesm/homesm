//! Goals and budgets: a budget and a goal set and read back, refused without
//! `configure` and out of bounds, in the record of changes and undone;
//! spent as the asker's own `GET /energy` for the month, a device they may
//! not see left out, priced by the home's tariffs (a time-of-use one, and a
//! tariff change mid-month); the projection from 7 closed days, from 3, and none
//! without a closed day; left below zero; the day the pace passes; and the
//! budget alert, once when the projection passes, not the next hour, again
//! after a day back under, only to those who turned it on, in their language.
//! The mean day as the bill's day (a gas home, a solar home's export credit,
//! tariffs set three days ago), the goal as energy drawn, the billing cycle
//! from the billing day, and no budget kept for a home that went.
//! A home in London (UTC+1 in October), its plugs drawing a steady hour by
//! hour, stored as `stats.db` keeps hours; "now" is a Tuesday at noon,
//! 20 October 2026, 10:00 UTC.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::tariffs;
use crate::model::{FIRST_HOME, Rights};

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

/// Noon of 20 October 2026 in London.
fn noon() -> i64 {
    at("2026-10-20T11:00:00Z")
}

/// A plug that counts its energy, added to the home; its id.
fn plug(core: &Arc<Core>, id: &str) -> String {
    let d = proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![PartCapability::new("onoff"), PartCapability::new("energy_meter")],
        )],
    )
    .kind("plug")
    .model("Test");
    core.module_devices(MODULE, vec![d], true);
    lock(&core.model).device_id_for(MODULE, id).cloned().unwrap()
}

/// `wh` in each hour from `from` to `to` (whole hours) on a plug's meter,
/// as `stats.db` keeps an energy meter's hours.
async fn hours(core: &Arc<Core>, device: &str, from: i64, to: i64, wh: f64) {
    let key = (
        device.to_owned(),
        "main".to_owned(),
        "energy_meter".to_owned(),
        "imported".to_owned(),
    );
    let (vid, _) = lock(&core.model).value_id(&key);
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute(
                    "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![vid, key.0, key.1, key.2, key.3],
                )
                .map_err(e)?;
            let tx = dbs.stats.unchecked_transaction().map_err(e)?;
            let mut h = from;
            while h < to {
                tx.execute(
                    &format!(
                        "INSERT OR REPLACE INTO stat_hour (d, value_id, start, sum, last) VALUES (?2 / {}, ?1, ?2, ?3, ?3)",
                        crate::db::HOUR_BUCKET
                    ),
                    params![vid, h, wh],
                )
                .map_err(e)?;
                // Its pointer in stat_run, as every writer of a total's rows sets it.
                crate::history::set_pointer(&tx, true, vid, h, to).map_err(e)?;
                h += HOUR;
            }
            tx.commit().map_err(e)
        })
        .await
        .unwrap();
}

/// The home's tariff (the first home's, the installation's default): a
/// fixed price from the start, with a daily standing charge.
fn set_fixed(c: &Core, price: f64, currency: &str, daily: Option<f64>) {
    lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::fixed(price, currency, daily)));
}

/// A home at 0.25 EUR a kWh with a daily charge of 0.5 EUR, and a plug
/// drawing 100 Wh an hour since `since`, up to noon: its administrator's
/// session and the plug.
async fn priced(h: &crate::api::tests::Home, since: &str) -> (String, String, String) {
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    set_fixed(c, 0.25, "EUR", Some(0.5));
    let p = plug(c, "fridge");
    hours(c, &p, at(since), noon(), 100.0).await;
    let s = session(c, &amy);
    (amy, s, p)
}

fn asker(core: &Core, person: &str) -> Principal {
    crate::pictures::asker(&lock(&core.model), "p_home", person).unwrap()
}

async fn put_budget(c: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(c, As::Cookie(s), None, "PUT", "/energy/budget", Some(body), &[]).await
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-6)
}

/// Whether `v` fits a schema of the API's contract, by the energy tests'
/// reading of it.
fn fits(name: &str, v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::super::tests::conforms(&root["components"]["schemas"][name], v, &root, "", &mut problems);
    for line in ["budget", "goal"] {
        if v.get(line).is_some_and(Json::is_object) {
            super::super::tests::conforms(
                &root["components"]["schemas"]["EnergyBudgetLine"],
                &v[line],
                &root,
                &format!("/{line}"),
                &mut problems,
            );
        }
    }
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

#[tokio::test]
async fn a_budget_set_read_back_refused_without_configure_recorded_and_undone() {
    let h = home().await;
    let c = &h.core;
    let (_, sa, _) = priced(&h, "2026-10-01T01:00:00Z").await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let sb = session(c, &bo);

    let r = call(c, As::Cookie(&sb), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyBudget", &r.json);
    assert_eq!(
        (&r.json["budget"], &r.json["goal"], &r.json["alert"]),
        (&Json::Null, &Json::Null, &json!(false)),
        "none set: {}",
        r.json
    );
    assert!(
        r.json.get("days_measured").is_none(),
        "no figure read: {}",
        r.json
    );

    // Someone who may not configure the home sets none.
    let r = put_budget(c, &sb, json!({ "cost": 80 })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = call(c, As::Cookie(&sb), None, "DELETE", "/energy/budget", None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    // Bounds.
    for (body, field) in [
        (json!({ "cost": 0 }), "/cost"),
        (json!({ "cost": -5 }), "/cost"),
        (json!({ "cost": 1_000_001 }), "/cost"),
        (json!({ "energy_wh": 0 }), "/energy_wh"),
        (json!({ "energy_wh": 1_000_000_001.0 }), "/energy_wh"),
        (json!({}), "/cost"),
        (json!({ "cost": null, "energy_wh": null }), "/cost"),
    ] {
        let r = put_budget(c, &sa, body.clone()).await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field)),
            "{body}: {}",
            r.json
        );
    }
    let r = put_budget(c, &sa, json!({ "cost": 80, "kwh": 3 })).await;
    assert!(r.status.is_client_error(), "an unknown field: {}", r.json);
    let r = put_budget(c, &sa, json!({ "cost": 1_000_000, "energy_wh": 1_000_000_000.0 })).await;
    assert_eq!(r.status, StatusCode::OK, "the bounds themselves: {}", r.json);

    let r = put_budget(c, &sa, json!({ "cost": 80, "energy_wh": 300000 })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyBudget", &r.json);
    // Read back by anyone of the home.
    let r = call(c, As::Cookie(&sb), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyBudget", &r.json);
    assert_eq!(
        (
            r.json["budget"]["limit"].as_f64(),
            r.json["goal"]["limit"].as_f64()
        ),
        (Some(80.0), Some(300_000.0)),
        "{}",
        r.json
    );
    assert_eq!(r.json["currency"], "EUR", "{}", r.json);
    assert!(r.json["days_measured"].is_u64(), "{}", r.json);
    // Kept in home.db.
    let doc = c.db.call(|dbs| Ok(snap(&dbs.home, "p_home"))).await.unwrap();
    assert_eq!(
        doc,
        Some(json!({ "format": 1, "cost": 80.0, "energy_wh": 300000.0 }))
    );

    // In the record of changes, and undone back to the bounds' budget.
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let e = &r.json["entries"][0];
    assert_eq!(e["what"], "energy_budget.changed", "{}", r.json);
    assert_eq!(
        e["subject"],
        json!({ "kind": "energy_budget", "id": "p_home", "name": "Our home" })
    );
    assert_eq!(e["undo"], "possible", "{e}");
    let id = e["id"].as_str().unwrap().to_owned();
    let r = call(c, As::Cookie(&sb), None, "GET", "/changes?limit=5", None, &[]).await;
    assert!(
        r.json["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["what"] != "energy_budget.changed"),
        "only for those who may configure the home: {}",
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
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(c, As::Cookie(&sa), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(
        r.json["budget"]["limit"].as_f64(),
        Some(1_000_000.0),
        "{}",
        r.json
    );

    // Removed: neither, and the removal undone puts them back.
    let r = call(c, As::Cookie(&sa), None, "DELETE", "/energy/budget", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = call(c, As::Cookie(&sa), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!((&r.json["budget"], &r.json["goal"]), (&Json::Null, &Json::Null));
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let id = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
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
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(c, As::Cookie(&sa), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(
        r.json["budget"]["limit"].as_f64(),
        Some(1_000_000.0),
        "{}",
        r.json
    );
    // Removing none records nothing.
    call(c, As::Cookie(&sa), None, "DELETE", "/energy/budget", None, &[]).await;
    let before = call(c, As::Cookie(&sa), None, "GET", "/changes", None, &[]).await;
    let r = call(c, As::Cookie(&sa), None, "DELETE", "/energy/budget", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let after = call(c, As::Cookie(&sa), None, "GET", "/changes", None, &[]).await;
    assert_eq!(before.json["entries"], after.json["entries"]);

    // The person's own alert switch.
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PUT",
        "/energy/budget/alert",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, &r.json["alert"]),
        (StatusCode::OK, &json!(true)),
        "{}",
        r.json
    );
    let r = call(c, As::Cookie(&sa), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(r.json["alert"], false, "Bo's alone");
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PUT",
        "/energy/budget/alert",
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    assert_eq!(r.json["alert"], false, "{}", r.json);
}

/// Spent is the asker's own `GET /energy` for the month, standing charges
/// included; the projection takes the mean day of the last 7 closed days.
#[tokio::test]
async fn spent_is_the_month_s_energy_and_the_pace_is_the_mean_of_7_closed_days() {
    let h = home().await;
    let c = &h.core;
    let (amy, _, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    let p = asker(c, &amy);
    let now = noon();
    let month = figures(
        c,
        &p,
        &EnergyQuery {
            period: Some("month".into()),
            at: Some(format_rfc3339(now)),
            ..Default::default()
        },
        now,
    )
    .await
    .unwrap();
    let set = Settings {
        cost: Some(30.0),
        energy_wh: Some(60_000.0),
    };
    let st = standing(c, &p, set, now).await.unwrap();
    let (b, g) = (st.budget.unwrap(), st.goal.unwrap());
    assert!(close(b.spent, month["cost"].as_f64().unwrap()), "{b:?} {month}");
    assert!(
        close(
            g.spent,
            month["measured_wh"].as_f64().unwrap() + month["estimated_wh"].as_f64().unwrap()
        ),
        "{g:?} {month}"
    );
    // 19 days and 12 hours of October: 46.8 kWh at 0.25, and 20 days' charges.
    assert!(close(g.spent, 46_800.0), "{g:?}");
    assert!(close(b.spent, 46.8 * 0.25 + 20.0 * 0.5), "{b:?}");
    assert_eq!(
        (format_rfc3339(st.from), format_rfc3339(st.to)),
        (
            month["from"].as_str().unwrap().to_owned(),
            month["to"].as_str().unwrap().to_owned()
        )
    );
    assert_eq!(
        (st.measured, st.rest.days_left(), st.rest.share),
        (Some(7), 12, 0.5)
    );
    // Half of today and 11 days to come at 2.4 kWh a day, 0.6 EUR and the
    // daily charge each.
    assert!(
        close(g.projected, 46_800.0 + 0.5 * 2400.0 + 11.0 * 2400.0),
        "{g:?}"
    );
    assert!(close(b.projected, 21.7 + 0.5 * 0.6 + 11.0 * 1.1), "{b:?}");
    assert!(close(b.left, 30.0 - 21.7), "{b:?}");
    assert_eq!((b.on_track, g.on_track), (Some(false), Some(false)));
    // The pace passes the budget on 28 October (30.8 that night) and the
    // goal on 26 October (60 kWh on the 25th is not past it).
    assert_eq!(b.pass_on.map(date).as_deref(), Some("2026-10-28"));
    assert_eq!(g.pass_on.map(date).as_deref(), Some("2026-10-26"));
    let v = st.json(false);
    fits("EnergyBudget", &v);
    assert_eq!(v["budget"]["pass_on"], "2026-10-28", "{v}");
    assert_eq!(v["days_left"], 12, "{v}");

    // Over the budget already: left below zero, never cut, and no day to pass.
    let st = standing(
        c,
        &p,
        Settings {
            cost: Some(10.0),
            energy_wh: Some(200_000.0),
        },
        now,
    )
    .await
    .unwrap();
    let (b, g) = (st.budget.unwrap(), st.goal.unwrap());
    assert!(close(b.left, 10.0 - 21.7), "{b:?}");
    assert_eq!((b.pass_on, b.on_track), (None, Some(false)));
    assert_eq!((g.pass_on, g.on_track), (None, Some(true)), "well under: {g:?}");
}

/// Spent is priced as `GET /energy` prices it, by the home's tariffs: a
/// fixed 0.25 with 0.5 a day to 9 October, then from 10 October a
/// time-of-use tariff (0.1 to 07:00 local, 0.3 to midnight) with 1.0 a day.
/// Each hour takes the tariff in force on its local day and its band, each
/// day its own standing charge, and the pace is the mean day under the
/// tariff of the last 7 closed days.
#[tokio::test]
async fn spent_follows_a_time_of_use_tariff_and_a_tariff_change_mid_period() {
    let h = home().await;
    let c = &h.core;
    // From midnight of 1 October, local time.
    let (amy, _, _) = priced(&h, "2026-09-30T23:00:00Z").await;
    let band = |from: &str, to: &str, per_unit: f64| json!({ "days": "every_day", "from": from, "to": to, "per_unit": per_unit });
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            {
                "valid_from": null,
                "price": { "kind": "fixed", "per_unit": 0.25 },
                "standing_charge": { "amount": 0.5, "per": "day" },
            },
            {
                "valid_from": "2026-10-10",
                "price": { "kind": "time_of_use", "holidays_as_weekend": false, "bands": [
                    band("00:00", "07:00", 0.1),
                    band("07:00", "24:00", 0.3),
                ] },
                "standing_charge": { "amount": 1.0, "per": "day" },
            },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let p = asker(c, &amy);
    let now = noon();
    let month = figures(
        c,
        &p,
        &EnergyQuery {
            period: Some("month".into()),
            at: Some(format_rfc3339(now)),
            ..Default::default()
        },
        now,
    )
    .await
    .unwrap();
    assert_eq!(month["price"], "mixed", "both tariffs in force: {month}");
    let set = Settings {
        cost: Some(40.0),
        energy_wh: Some(60_000.0),
    };
    let st = standing(c, &p, set, now).await.unwrap();
    let (b, g) = (st.budget.unwrap(), st.goal.unwrap());
    // 1 to 9 October: 21.6 kWh at 0.25. 10 to 19 October: each day 0.7 kWh
    // at 0.1 and 1.7 kWh at 0.3. Today to noon: 0.7 kWh at 0.1, 0.5 kWh at
    // 0.3. The standing charges: 9 days at 0.5, 11 at 1.0.
    let energy = 21.6 * 0.25 + 10.0 * (0.7 * 0.1 + 1.7 * 0.3) + (0.7 * 0.1 + 0.5 * 0.3);
    let spent = energy + 9.0 * 0.5 + 11.0 * 1.0;
    assert!(close(Some(month["cost"].as_f64().unwrap()), spent), "{month}");
    assert!(close(b.spent, spent), "{b:?} {month}");
    assert!(close(b.spent, 26.92), "{b:?}");
    assert!(close(g.spent, 46_800.0), "the energy is the energy: {g:?}");
    // Neither tariff alone gives it: the fixed one all month, nor the
    // time-of-use one.
    assert!(!close(b.spent, 46.8 * 0.25 + 20.0 * 0.5), "{b:?}");
    assert!(!close(b.spent, 19.0 * 0.58 + 0.22 + 20.0), "{b:?}");
    // The mean closed day (13 to 19 October) is the time-of-use one: 0.58
    // and its charge of 1.0; half of today and 11 days to come.
    assert_eq!(st.measured, Some(7));
    assert!(
        close(b.projected, 26.92 + 0.5 * 0.58 + 11.0 * (0.58 + 1.0)),
        "{b:?}"
    );
    assert!(close(b.left, 40.0 - 26.92), "{b:?}");
    assert_eq!(b.on_track, Some(false), "{b:?}");

    // The tariff changed again, from 15 October back to the fixed price:
    // spent follows at once.
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            {
                "valid_from": null,
                "price": { "kind": "fixed", "per_unit": 0.25 },
                "standing_charge": { "amount": 0.5, "per": "day" },
            },
            {
                "valid_from": "2026-10-10",
                "price": { "kind": "time_of_use", "holidays_as_weekend": false, "bands": [
                    band("00:00", "07:00", 0.1),
                    band("07:00", "24:00", 0.3),
                ] },
                "standing_charge": { "amount": 1.0, "per": "day" },
            },
            {
                "valid_from": "2026-10-15",
                "price": { "kind": "fixed", "per_unit": 0.25 },
                "standing_charge": { "amount": 0.5, "per": "day" },
            },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let st = standing(c, &p, set, now).await.unwrap();
    let b = st.budget.unwrap();
    // 10 to 14 October under time-of-use, the rest at 0.25: 14 days and 12
    // hours, 34.8 kWh; the charges 15 days at 0.5 and 5 at 1.0.
    let spent = 5.0 * 0.58 + 34.8 * 0.25 + 15.0 * 0.5 + 5.0 * 1.0;
    assert!(close(b.spent, spent), "{b:?}");
    assert!(close(b.spent, 24.1), "{b:?}");
    // The mean closed day takes each day's tariff: 13 and 14 October at
    // 0.58 and 1.0, 15 to 19 October at 0.6 and 0.5.
    let (used, charge) = ((2.0 * 0.58 + 5.0 * 0.6) / 7.0, (2.0 * 1.0 + 5.0 * 0.5) / 7.0);
    assert!(
        close(b.projected, spent + 0.5 * used + 11.0 * (used + charge)),
        "{b:?}"
    );
}

/// With 3 closed days the mean is theirs; with none there is no projection.
#[tokio::test]
async fn the_pace_from_3_closed_days_and_none_without_one() {
    let h = home().await;
    let c = &h.core;
    // From midnight of 17 October, local time.
    let (amy, _, _) = priced(&h, "2026-10-16T23:00:00Z").await;
    let p = asker(c, &amy);
    let set = Settings {
        cost: None,
        energy_wh: Some(50_000.0),
    };
    let st = standing(c, &p, set, noon()).await.unwrap();
    let g = st.goal.unwrap();
    assert_eq!(st.measured, Some(3));
    assert!(close(g.spent, 3.0 * 2400.0 + 1200.0), "{g:?}");
    assert!(
        close(g.projected, 8400.0 + 1200.0 + 11.0 * 2400.0),
        "the mean of 3 days, not of 7: {g:?}"
    );
    assert_eq!(g.on_track, Some(true));
    assert!(st.budget.is_none());

    // Another home's plug drew only today: no closed day, no projection.
    let h2 = home().await;
    let c2 = &h2.core;
    let mia = person(c2, "mia", Rights::administrator()).await;
    let p2 = plug(c2, "kettle");
    hours(c2, &p2, at("2026-10-19T23:00:00Z"), noon(), 100.0).await;
    set_fixed(c2, 0.25, "EUR", None);
    let st = standing(
        c2,
        &asker(c2, &mia),
        Settings {
            cost: Some(5.0),
            energy_wh: Some(9000.0),
        },
        noon(),
    )
    .await
    .unwrap();
    let (b, g) = (st.budget.unwrap(), st.goal.unwrap());
    assert_eq!(st.measured, Some(0));
    assert!(close(g.spent, 1200.0) && close(b.spent, 0.3), "{g:?} {b:?}");
    assert_eq!(
        (g.projected, g.on_track, g.pass_on, b.projected),
        (None, None, None, None),
        "none: {st:?}"
    );
    let v = st.json(false);
    fits("EnergyBudget", &v);
    assert_eq!(
        (&v["days_measured"], &v["goal"]["projected"]),
        (&json!(0), &Json::Null),
        "{v}"
    );
}

/// A person who may not see a device gets spent without it, as `GET
/// /energy` gives it to them.
#[tokio::test]
async fn spent_leaves_out_a_device_the_asker_may_not_see() {
    let h = home().await;
    let c = &h.core;
    let (amy, _, fridge) = priced(&h, "2026-09-30T23:00:00Z").await;
    let heater = plug(c, "heater");
    hours(c, &heater, at("2026-09-30T23:00:00Z"), noon(), 400.0).await;
    let kid = person(
        c,
        "kid",
        Rights {
            home: Right::None,
            devices: [(fridge.clone(), Right::See)].into(),
            ..Default::default()
        },
    )
    .await;
    let set = Settings {
        cost: Some(50.0),
        energy_wh: Some(100_000.0),
    };
    let all = standing(c, &asker(c, &amy), set, noon()).await.unwrap();
    let theirs = standing(c, &asker(c, &kid), set, noon()).await.unwrap();
    let month = |p: Principal| async move {
        figures(
            c,
            &p,
            &EnergyQuery {
                period: Some("month".into()),
                at: Some(format_rfc3339(noon())),
                ..Default::default()
            },
            noon(),
        )
        .await
        .unwrap()
    };
    let kid_month = month(asker(c, &kid)).await;
    assert!(close(all.goal.unwrap().spent, 468.0 * 500.0), "{all:?}");
    assert!(
        close(theirs.goal.unwrap().spent, 468.0 * 100.0),
        "the fridge alone: {theirs:?}"
    );
    assert!(close(
        theirs.budget.unwrap().spent,
        kid_month["cost"].as_f64().unwrap()
    ));
    assert!(theirs.goal.unwrap().projected < all.goal.unwrap().projected);
}

fn notes_of(core: &Core, person: &str) -> Vec<Json> {
    lock(&core.notifications)
        .iter()
        .filter(|n| n.person == person)
        .map(|n| n.body.clone())
        .collect()
}

/// The alert goes once when the projection passes, not again the next hour,
/// and again only after a day back under; to those who turned it on, in
/// their language.
#[tokio::test]
async fn the_budget_alert_once_a_passing_in_each_person_s_language() {
    let h = home().await;
    let c = &h.core;
    let (amy, sa, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    let mia = person(
        c,
        "mia",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    lock(&c.model).people.get_mut(&mia).unwrap().region.language = Some("de".into());
    for who in [&amy, &mia] {
        let s = session(c, who);
        let r = call(
            c,
            As::Cookie(&s),
            None,
            "PUT",
            "/energy/budget/alert",
            Some(json!({ "on": true })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let r = put_budget(c, &sa, json!({ "cost": 30 })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = noon();
    check(c, t).await;
    let a = notes_of(c, &amy);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(
        a[0]["message"],
        "At this pace October will cost EUR 34 (74 kWh), EUR 4.10 over the budget of EUR 30.",
        "{}",
        a[0]
    );
    assert_eq!(a[0]["title"], "Energy");
    assert_eq!(
        a[0]["actions"],
        json!([{ "id": "show", "label": "Show me", "link": "/energy" }])
    );
    assert_eq!(a[0]["cause"]["id"], CAUSE_ID, "{}", a[0]);
    let m = notes_of(c, &mia);
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(
        m[0]["message"],
        "So weitergerechnet kostet der Oktober 34 EUR (74 kWh), 4,10 EUR über dem Budget von 30 EUR.",
        "{}",
        m[0]
    );
    assert_eq!(
        (m[0]["title"].as_str(), m[0]["actions"][0]["label"].as_str()),
        (Some("Energie"), Some("Zeig es mir"))
    );
    assert!(notes_of(c, &bo).is_empty(), "Bo did not turn it on");

    // Not again the next hour, still over.
    check(c, t + HOUR).await;
    assert_eq!(notes_of(c, &amy).len(), 1);
    // Back under for an hour, then over: the same passing.
    put_budget(c, &sa, json!({ "cost": 1000 })).await;
    check(c, t + 2 * HOUR).await;
    put_budget(c, &sa, json!({ "cost": 30 })).await;
    check(c, t + 3 * HOUR).await;
    assert_eq!(notes_of(c, &amy).len(), 1, "back under for less than a day");
    // Back under for a day, then over: again.
    put_budget(c, &sa, json!({ "cost": 1000 })).await;
    check(c, t + 4 * HOUR).await;
    check(c, t + 20 * HOUR).await;
    put_budget(c, &sa, json!({ "cost": 30 })).await;
    check(c, t + 28 * HOUR).await;
    let a = notes_of(c, &amy);
    assert_eq!(a.len(), 2, "{a:?}");
    assert!(
        a[1]["message"]
            .as_str()
            .unwrap()
            .starts_with("At this pace October will cost EUR "),
        "{}",
        a[1]
    );
    assert_eq!(notes_of(c, &mia).len(), 2);
    // Turned off: no more.
    let s = session(c, &amy);
    call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        "/energy/budget/alert",
        Some(json!({ "on": false })),
        &[],
    )
    .await;
    put_budget(c, &sa, json!({ "cost": 1000 })).await;
    check(c, t + 30 * HOUR).await;
    put_budget(c, &sa, json!({ "cost": 30 })).await;
    check(c, t + 60 * HOUR).await;
    assert_eq!((notes_of(c, &amy).len(), notes_of(c, &mia).len()), (2, 3));
}

/// The goal's alert says the energy with the money beside it; both at once
/// are one sentence.
#[test]
fn the_alert_s_sentences() {
    let rest = Rest {
        today: 0,
        share: 0.5,
        days: 10,
    };
    let line = |limit: f64, projected: f64| Line {
        limit,
        spent: Some(1.0),
        left: Some(limit - 1.0),
        projected: Some(projected),
        pass_on: None,
        on_track: Some(projected <= limit),
    };
    let st = Standing {
        from: 0,
        to: 0,
        cycle: false,
        rest,
        measured: Some(7),
        currency: Some("EUR".into()),
        budget: Some(line(80.0, 92.0)),
        goal: Some(line(370_000.0, 410_000.0)),
        cost_ahead: Some(92.0),
        energy_ahead: Some(410_000.0),
    };
    let say = |lang: &str, b: bool, g: bool| message(lang, &words(lang), 11, &st, b, g);
    assert_eq!(
        say("en", true, false),
        "At this pace November will cost EUR 92 (410 kWh), EUR 12 over the budget of EUR 80."
    );
    assert_eq!(
        say("en", false, true),
        "At this pace November will use 410 kWh (EUR 92), 40 kWh over the goal of 370 kWh."
    );
    assert_eq!(
        say("en", true, true),
        "At this pace November will cost EUR 92 (410 kWh): EUR 12 over the budget of EUR 80 and 40 kWh over the goal of 370 kWh."
    );
    assert_eq!(
        say("pl", false, true),
        "W tym tempie zużycie za listopad wyniesie 410 kWh (92 EUR), o 40 kWh więcej niż cel 370 kWh."
    );
    assert_eq!(
        say("it", true, false),
        "Di questo passo novembre costerà 92 EUR (410 kWh), 12 EUR oltre il budget di 80 EUR."
    );
    // Without a price: energy alone.
    let none = Standing {
        currency: None,
        cost_ahead: None,
        budget: None,
        ..st.clone()
    };
    assert_eq!(
        message("en", &words("en"), 11, &none, false, true),
        "At this pace November will use 410 kWh, 40 kWh over the goal of 370 kWh."
    );
    // A billing cycle that is no calendar month is named as the cycle.
    let cycle = Standing {
        cycle: true,
        ..st.clone()
    };
    let say = |lang: &str, b: bool, g: bool| message(lang, &words(lang), 11, &cycle, b, g);
    assert_eq!(
        say("en", true, false),
        "At this pace this cycle will cost EUR 92 (410 kWh), EUR 12 over the budget of EUR 80."
    );
    assert_eq!(
        say("en", false, true),
        "At this pace this cycle will use 410 kWh (EUR 92), 40 kWh over the goal of 370 kWh."
    );
    assert_eq!(
        say("de", true, true),
        "So weitergerechnet kostet dieser Abrechnungszeitraum 92 EUR (410 kWh): 12 EUR über dem Budget von 80 EUR und 40 kWh über dem Ziel von 370 kWh."
    );
    assert_eq!(
        say("de", false, true),
        "So weitergerechnet werden in diesem Abrechnungszeitraum 410 kWh verbraucht (92 EUR), 40 kWh über dem Ziel von 370 kWh."
    );
    assert_eq!(
        say("pl", true, false),
        "W tym tempie ten okres rozliczeniowy będzie kosztować 92 EUR (410 kWh), o 12 EUR więcej niż budżet 80 EUR."
    );
    assert_eq!(
        say("it", false, true),
        "Di questo passo in questo periodo di fatturazione la casa consumerà 410 kWh (92 EUR), 40 kWh oltre l'obiettivo di 370 kWh."
    );
    // A calendar month's German keeps its article and preposition.
    assert_eq!(
        message("de", &words("de"), 11, &st, false, true),
        "So weitergerechnet werden im November 410 kWh verbraucht (92 EUR), 40 kWh über dem Ziel von 370 kWh."
    );
    assert_eq!(number("de", 1_234_567.891, 2), "1.234.567,89");
    assert_eq!(number("en", 1_234.6, 0), "1,235");
    assert_eq!(money("en", "DKK", 4.1), "DKK 4.10");
}

/// A mark of the alert: once, not while still over, again after a day under.
#[test]
fn an_alert_goes_once_a_passing() {
    let mut m = Mark::default();
    assert!(!m.step(Some(false), 0), "under: nothing");
    assert!(m.step(Some(true), HOUR), "the first passing");
    assert!(!m.step(Some(true), 2 * HOUR));
    assert!(!m.step(None, 3 * HOUR), "no projection changes nothing");
    assert!(!m.step(Some(false), 4 * HOUR));
    assert!(
        !m.step(Some(true), 4 * HOUR + DAY - 1),
        "back under for less than a day"
    );
    assert!(!m.step(Some(false), 5 * HOUR));
    assert!(m.step(Some(true), 5 * HOUR + DAY), "after a day under");
}

/// A home removed takes its budget and its people's alerts along.
#[tokio::test]
async fn a_home_removed_takes_its_budget_along() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let ask = |method: &'static str, path: String, body: Option<Json>| {
        let s = s.clone();
        async move { call(c, As::Cookie(&s), Some("127.0.0.1"), method, &path, body, &[]).await }
    };
    let r = ask(
        "POST",
        "/installation/homes".into(),
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &flat).await;
    let r = ask(
        "PUT",
        format!("/homes/{flat}/api/energy/budget"),
        Some(json!({ "cost": 40 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        "PUT",
        format!("/homes/{flat}/api/energy/budget/alert"),
        Some(json!({ "on": true })),
    )
    .await;
    assert_eq!(r.json["alert"], true, "{}", r.json);
    let count = || async {
        let f = flat.clone();
        c.db.call(move |dbs| {
            let n = |t: &str| {
                dbs.home
                    .query_row(&format!("SELECT count(*) FROM {t} WHERE home = ?1"), [&f], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(|e| e.to_string())
            };
            Ok((n("energy_budget")?, n("energy_budget_alert")?))
        })
        .await
        .unwrap()
    };
    assert_eq!(count().await, (1, 1));
    let r = ask("GET", "/energy/budget".into(), None).await;
    assert_eq!(r.json["budget"], Json::Null, "another home's: {}", r.json);
    let r = ask("DELETE", format!("/installation/homes/{flat}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(count().await, (0, 0));
}

/// Turning the alert off and on again keeps what it sent in the period:
/// sent at noon, off, on, the next hour sends nothing.
#[tokio::test]
async fn the_alert_off_and_on_again_sends_nothing_twice() {
    let h = home().await;
    let c = &h.core;
    let (amy, sa, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    let switch = |on: bool| {
        let sa = sa.clone();
        async move {
            let r = call(
                c,
                As::Cookie(&sa),
                None,
                "PUT",
                "/energy/budget/alert",
                Some(json!({ "on": on })),
                &[],
            )
            .await;
            assert_eq!(
                (r.status, &r.json["alert"]),
                (StatusCode::OK, &json!(on)),
                "{}",
                r.json
            );
        }
    };
    switch(true).await;
    put_budget(c, &sa, json!({ "cost": 30 })).await;
    check(c, noon()).await;
    assert_eq!(notes_of(c, &amy).len(), 1);
    switch(false).await;
    check(c, noon() + HOUR).await;
    switch(true).await;
    check(c, noon() + 2 * HOUR).await;
    assert_eq!(notes_of(c, &amy).len(), 1, "the same passing, sent once");
}

/// What the alert sent is saved before it goes: a write that fails sends
/// nothing, and the alert goes once the write succeeds.
#[tokio::test]
async fn the_alert_is_saved_before_it_goes() {
    let h = home().await;
    let c = &h.core;
    let (amy, sa, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/budget/alert",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    put_budget(c, &sa, json!({ "cost": 30 })).await;
    let sql = |text: &'static str| async move {
        c.db.call(move |dbs| dbs.home.execute_batch(text).map_err(|e| e.to_string()))
            .await
            .unwrap()
    };
    sql("CREATE TEMP TRIGGER no_state BEFORE UPDATE ON energy_budget_alert BEGIN SELECT RAISE(ABORT, 'full'); END;").await;
    check(c, noon()).await;
    check(c, noon() + HOUR).await;
    assert!(notes_of(c, &amy).is_empty(), "not saved, not sent");
    sql("DROP TRIGGER no_state;").await;
    check(c, noon() + 2 * HOUR).await;
    check(c, noon() + 3 * HOUR).await;
    assert_eq!(notes_of(c, &amy).len(), 1, "saved, then sent once");
}

/// The currency is in the answer whenever the home has a price, also with
/// nothing set; without a price, none.
#[tokio::test]
async fn the_currency_is_given_with_nothing_set() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(c, As::Cookie(&s), None, "GET", "/energy/budget", None, &[]).await;
    assert!(r.json.get("currency").is_none(), "no price: {}", r.json);
    set_fixed(c, 0.25, "DKK", None);
    let r = call(c, As::Cookie(&s), None, "GET", "/energy/budget", None, &[]).await;
    assert_eq!(
        (&r.json["currency"], &r.json["budget"]),
        (&json!("DKK"), &Json::Null),
        "{}",
        r.json
    );
    fits("EnergyBudget", &r.json);
}

/// A home's package names only its own people among those who turned its
/// alert on: never an administrator of the installation who is not one.
#[tokio::test]
async fn the_package_names_only_its_people_with_the_alert() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let mia = person(
        c,
        "mia",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    )
    .await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    let flat = r.json["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &flat).await;
    let at = |p: &str| format!("/homes/{flat}/api{p}");
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "PUT",
        &at("/energy/budget"),
        Some(json!({ "cost": 40 })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Amy runs the installation but is no one of the flat; Mia lives there.
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "PUT",
        &at("/energy/budget/alert"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.json["alert"], true, "{}", r.json);
    let (f, m) = (flat.clone(), mia.clone());
    c.db.call(move |dbs| {
        dbs.home
            .execute_batch(&format!(
                "INSERT INTO person_presence (home, person, role, tracking, share, leave_delay_ms, sources)
                 VALUES ('{f}', '{m}', 'resident', 1, 'household', 120000, '[]');
                 INSERT INTO energy_budget_alert (home, person) VALUES ('{f}', '{m}');"
            ))
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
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
    let people: Vec<&str> = lines.iter().filter_map(|l| l["person"]["id"].as_str()).collect();
    assert_eq!(people, [mia.as_str()], "the flat's own people");
    let budget = lines
        .iter()
        .find_map(|l| l.get("energy_budget"))
        .expect("the budget line");
    assert_eq!(budget["alert"], json!([mia]), "{budget}");
}

// ------------------------------------------------------------------ days that count, billing days, what comes back

/// Seven closed days of January 2027 in London, each its local day and
/// its start, as `GET /energy` gives them (`days`).
fn january() -> Vec<(i64, String)> {
    let tz = TimeZone::named("Europe/London").unwrap();
    let first = homesm_base::time::days_from_civil(2027, 1, 20);
    (first..first + 7)
        .map(|d| (d, format_rfc3339(tz.at_day_time(d, 0))))
        .collect()
}

/// Whether an answer of `GET /energy` written here fits the contract.
fn fits_energy(v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::super::tests::conforms(
        &root["components"]["schemas"]["EnergyUse"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// A gas home in January: the mean day is the bill's day, electricity's
/// cost with gas's, and the standing charges of both; a day only the gas
/// counted is a day, a day nothing counted is none.
#[test]
fn a_gas_home_s_mean_day_in_january_is_its_bill_s_day() {
    let days = january();
    let day = |i: usize, wh: f64, cost: f64| json!({ "start": days[i].1, "measured_wh": wh, "estimated_wh": 0, "cost": cost });
    let gas = |i: usize, l: f64, cost: f64| json!({ "start": days[i].1, "volume_l": l, "wh": l * 11.2, "cost": cost });
    // Five days of both; one of gas alone; one of nothing.
    let a = json!({
        "from": days[0].1, "to": format_rfc3339(parse_rfc3339(&days[6].1).unwrap() + DAY),
        "currency": "EUR", "price": "fixed",
        "measured_wh": 20000, "estimated_wh": 0, "energy_cost": 5.0,
        "fixed_cost": 3.5, "days_charged": 7, "cost": 31.3,
        "days": (0..7).map(|i| if i < 5 { day(i, 4000.0, 1.0) } else { day(i, 0.0, 0.0) }).collect::<Vec<_>>(),
        "media": { "gas": {
            "volume_l": 20000, "wh": 224000, "cost": 19.0, "fixed_cost": 2.8,
            "days": (0..7).map(|i| match i { 0..5 => gas(i, 3000.0, 3.0), 5 => gas(i, 5000.0, 4.0), _ => gas(i, 0.0, 0.0) }).collect::<Vec<_>>(),
            "parts": [],
        } },
        "parts": [], "hidden_parts": 0, "unmetered": [],
    });
    fits_energy(&a);
    let firsts = BTreeMap::from([(ELECTRICITY, None), ("gas", None)]);
    let (n, money, energy) = mean_day(&a, &days, &firsts);
    assert_eq!(n, 6, "the gas day is a day, the day of nothing none");
    let money = money.unwrap();
    // (5 × (1 + 3) + 4) / 6; a day's charges: electricity's 3.5 of 7 days
    // and gas's 2.8 of the 7 its tariff priced.
    assert!((money.used - 4.0).abs() < 1e-9, "{money:?}");
    assert!((money.standing - 0.9).abs() < 1e-9, "{money:?}");
    let energy = energy.unwrap();
    assert!((energy.used - 20000.0 / 6.0).abs() < 1e-9, "{energy:?}");
    // The gas tariff from the 23rd: its days before cost nothing, as `GET
    // /energy` gives them, and are out of the money mean; its charge is of
    // the days it priced.
    let mut b = a.clone();
    for d in b["media"]["gas"]["days"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .take(3)
    {
        d["cost"] = json!(0.0);
    }
    let firsts = BTreeMap::from([(ELECTRICITY, None), ("gas", Some(days[3].0))]);
    let (n, money, _) = mean_day(&b, &days, &firsts);
    let money = money.unwrap();
    assert_eq!(n, 6);
    assert!((money.used - (2.0 * 4.0 + 4.0) / 3.0).abs() < 1e-9, "{money:?}");
    assert!((money.standing - (0.5 + 2.8 / 4.0)).abs() < 1e-9, "{money:?}");
}

/// A solar home that is paid for what it returns: a day's money is its
/// energy's cost less its export credit, below zero on a sunny day that drew
/// nothing; the goal's energy is what was drawn from the grid, never the
/// home's use.
#[test]
fn a_solar_home_s_mean_day_takes_its_export_credit_off_and_its_goal_is_what_it_drew() {
    let days = january();
    let day = |i: usize, drawn: f64, returned: f64, cost: f64, credit: f64| {
        json!({
            "start": days[i].1, "measured_wh": 9000, "estimated_wh": 0, "cost": cost,
            "drawn_wh": drawn, "returned_wh": returned, "produced_wh": 9000.0 - drawn + returned,
            "home_wh": 9000, "credit": credit,
        })
    };
    let a = json!({
        "from": days[0].1, "to": format_rfc3339(parse_rfc3339(&days[6].1).unwrap() + DAY),
        "currency": "EUR", "price": "fixed",
        "measured_wh": 63000, "estimated_wh": 0, "energy_cost": 4.5, "cost": 1.3,
        "grid": {
            "drawn_wh": 18000, "returned_wh": 40000, "cost": 4.5, "credit": 3.2,
            "parts": [{ "device": "d_mains", "part": "main", "net": false }], "netted": false,
        },
        "home": { "wh": 63000 },
        "rest": { "wh": 63000 },
        "days": (0..7).map(|i| if i < 6 { day(i, 3000.0, 6000.0, 0.75, 0.48) } else { day(i, 0.0, 4000.0, 0.0, 0.32) }).collect::<Vec<_>>(),
        "parts": [], "hidden_parts": 0, "unmetered": [],
    });
    fits_energy(&a);
    let firsts = BTreeMap::from([(ELECTRICITY, None)]);
    let (n, money, energy) = mean_day(&a, &days, &firsts);
    assert_eq!(n, 7, "a day that drew nothing had energy");
    let money = money.unwrap();
    assert!(
        (money.used - (6.0 * (0.75 - 0.48) - 0.32) / 7.0).abs() < 1e-9,
        "{money:?}"
    );
    let energy = energy.unwrap();
    assert!(
        (energy.used - 18000.0 / 7.0).abs() < 1e-9,
        "drawn, not used: {energy:?}"
    );
    assert!((drawn_wh(&a) - 18000.0).abs() < 1e-9, "the goal's spent");
    // Without a grid part the home's use is the goal's.
    let mut b = a.clone();
    b.as_object_mut().unwrap().remove("grid");
    assert!((drawn_wh(&b) - 63000.0).abs() < 1e-9);
    let (_, _, energy) = mean_day(&b, &days, &firsts);
    assert!((energy.unwrap().used - 9000.0).abs() < 1e-9);
}

/// Tariffs set three days ago: the days before the first tariff's
/// `valid_from`, which no tariff priced, are left out of the money mean;
/// the energy's mean keeps all seven.
#[tokio::test]
async fn tariffs_set_three_days_ago_leave_the_days_before_out_of_the_money_mean() {
    let h = home().await;
    let c = &h.core;
    let (amy, _, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [{
            "valid_from": "2026-10-17",
            "price": { "kind": "fixed", "per_unit": 0.25 },
            "standing_charge": { "amount": 0.5, "per": "day" },
        }] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let st = standing(
        c,
        &asker(c, &amy),
        Settings {
            cost: Some(30.0),
            energy_wh: Some(100_000.0),
        },
        noon(),
    )
    .await
    .unwrap();
    let (b, g) = (st.budget.unwrap(), st.goal.unwrap());
    assert_eq!(st.measured, Some(7));
    // Spent: 17 to 19 October and half of today at 0.25, and 4 days' charges.
    assert!(close(b.spent, 3.5 * 0.6 + 4.0 * 0.5), "{b:?}");
    // The mean day of 17 to 19 October: 0.6 and its charge of 0.5, not a
    // week's mean with four days that cost nothing.
    assert!(close(b.projected, 4.1 + 0.5 * 0.6 + 11.0 * (0.6 + 0.5)), "{b:?}");
    assert!(
        close(g.projected, 46_800.0 + 0.5 * 2400.0 + 11.0 * 2400.0),
        "{g:?}"
    );
}

/// The billing day of the electricity tariffs gives the period: with
/// the 15th, the cycle from 15 October holds 20 October and 15 September's
/// holds 10 October; spent is `GET /energy`'s for those bounds, and the
/// alert names the cycle, not a month.
#[tokio::test]
async fn a_billing_day_of_15_gives_the_cycle_and_the_alert_names_it() {
    let h = home().await;
    let c = &h.core;
    let (amy, sa, _) = priced(&h, "2026-09-10T01:00:00Z").await;
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "billing_day": 15, "tariffs": [{
            "valid_from": null,
            "price": { "kind": "fixed", "per_unit": 0.25 },
            "standing_charge": { "amount": 0.5, "per": "day" },
        }] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let p = asker(c, &amy);
    let set = Settings {
        cost: Some(10.0),
        energy_wh: None,
    };
    let st = standing(c, &p, set, noon()).await.unwrap();
    assert_eq!(
        (format_rfc3339(st.from), format_rfc3339(st.to), st.cycle),
        (
            "2026-10-14T23:00:00.000Z".to_owned(),
            "2026-11-15T00:00:00.000Z".to_owned(),
            true
        )
    );
    assert_eq!(st.rest.days_left(), 26);
    let cycle = figures(
        c,
        &p,
        &EnergyQuery {
            from: Some(format_rfc3339(st.from)),
            to: Some(format_rfc3339(st.to)),
            ..Default::default()
        },
        noon(),
    )
    .await
    .unwrap();
    let b = st.budget.unwrap();
    assert!(close(b.spent, cycle["cost"].as_f64().unwrap()), "{b:?} {cycle}");
    // 5 days and 12 hours at 2.4 kWh a day, and 6 days' charges.
    assert!(close(b.spent, 5.5 * 0.6 + 6.0 * 0.5), "{b:?}");
    let v = st.json(false);
    fits("EnergyBudget", &v);
    assert_eq!(v["from"], "2026-10-14T23:00:00.000Z", "{v}");
    // On 10 October, the cycle from 15 September.
    let st = standing(c, &p, set, at("2026-10-10T11:00:00Z")).await.unwrap();
    assert_eq!(
        (format_rfc3339(st.from), format_rfc3339(st.to)),
        (
            "2026-09-14T23:00:00.000Z".to_owned(),
            "2026-10-14T23:00:00.000Z".to_owned()
        )
    );
    // The alert says the cycle.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/budget/alert",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = put_budget(c, &sa, json!({ "cost": 10 })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // The answer is of now: its cycle, too, starts on a 15th.
    let tz = TimeZone::named("Europe/London").unwrap();
    let from = r.json["from"].as_str().and_then(parse_rfc3339).unwrap();
    assert_eq!(civil_from_days(tz.local_day(from)).2, 15, "{}", r.json);
    assert_eq!(tz.at_day_time(tz.local_day(from), 0), from, "{}", r.json);
    check(c, noon()).await;
    let a = notes_of(c, &amy);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(
        a[0]["message"],
        "At this pace this cycle will cost EUR 34 (74 kWh), EUR 24 over the budget of EUR 10.",
        "{}",
        a[0]
    );
}

/// A billing day of 31 falls on a month's last day: through February, the
/// cycles start on 31 January, 28 February (29 in a leap year) and
/// 31 March; a billing day of 1, or none, is the calendar month.
#[test]
fn a_billing_day_of_31_through_february() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let cycle = |day: Option<u32>, at: &str| {
        let p = billing(&tz, day, parse_rfc3339(at).unwrap());
        (
            date(tz.local_day(p.from)),
            date(tz.local_day(p.to)),
            p.cycle,
            p.q.period.as_deref() == Some("billing") && p.q.from.is_none(),
        )
    };
    let b = |from: &str, to: &str| (from.to_owned(), to.to_owned(), true, true);
    for (at, want) in [
        ("2027-01-30T12:00:00Z", b("2026-12-31", "2027-01-31")),
        ("2027-01-31T00:30:00Z", b("2027-01-31", "2027-02-28")),
        ("2027-02-15T12:00:00Z", b("2027-01-31", "2027-02-28")),
        ("2027-02-28T00:30:00Z", b("2027-02-28", "2027-03-31")),
        ("2027-03-30T11:00:00Z", b("2027-02-28", "2027-03-31")),
        ("2027-04-30T11:00:00Z", b("2027-04-30", "2027-05-31")),
        ("2028-02-28T12:00:00Z", b("2028-01-31", "2028-02-29")),
        ("2028-02-29T12:00:00Z", b("2028-02-29", "2028-03-31")),
    ] {
        assert_eq!(cycle(Some(31), at), want, "{at}");
    }
    // Its midnight is the local one: 31 January begins at 23:00 UTC.
    let p = billing(&tz, Some(31), parse_rfc3339("2027-02-15T12:00:00Z").unwrap());
    assert_eq!(format_rfc3339(p.from), "2027-01-31T00:00:00.000Z");
    for day in [None, Some(1)] {
        let p = billing(&tz, day, parse_rfc3339("2027-02-15T12:00:00Z").unwrap());
        assert_eq!(
            (
                date(tz.local_day(p.from)),
                date(tz.local_day(p.to)),
                p.cycle,
                p.q.period.as_deref()
            ),
            (
                "2027-02-01".to_owned(),
                "2027-03-01".to_owned(),
                false,
                Some("billing")
            ),
            "{day:?}"
        );
    }
}

/// A budget whose home was removed as it was set is not kept: the write
/// checks the home stands in the same call, so nothing of the old home is
/// brought back.
#[tokio::test]
async fn a_budget_set_as_its_home_goes_is_not_kept() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let flat = r.json["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &flat).await;
    // Asked while the flat stood; kept after it went.
    let p = crate::pictures::asker(&lock(&c.model), &flat, &amy).unwrap();
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "DELETE",
        &format!("/installation/homes/{flat}"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let set = Settings {
        cost: Some(40.0),
        energy_wh: None,
    };
    let e = store(c, &p, set).await.unwrap_err();
    assert_eq!(e.code, "not_found", "{}", e.message);
    let f = flat.clone();
    let rows: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_budget WHERE home = ?1", [&f], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "nothing of the flat brought back");
    // The home that stands takes its budget as before.
    let p = asker(c, &amy);
    store(c, &p, set).await.unwrap();
    let doc = c.db.call(|dbs| Ok(snap(&dbs.home, "p_home"))).await.unwrap();
    assert_eq!(doc, Some(json!({ "format": 1, "cost": 40.0 })));
}

/// The home's Energy device gives the budget left and where the
/// period's pace leads it, as the budget's own projection does (30 EUR, 21.7
/// spent, 34.1 ahead); none while the home has no budget.
#[tokio::test]
async fn the_energy_device_gives_the_budget_left_and_its_projection() {
    let h = home().await;
    let c = &h.core;
    let (_, s, _) = priced(&h, "2026-09-28T01:00:00Z").await;
    super::super::device::ensure(c);
    let now = noon();
    let every = super::super::device::BUDGET_EVERY;
    let f = super::super::device::figures(c, "p_home", now - every)
        .await
        .unwrap();
    assert_eq!(f.budget, None, "no budget");
    let r = put_budget(c, &s, json!({ "cost": 30.0 })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Kept for 5 minutes, then worked out again.
    let f = super::super::device::figures(c, "p_home", now - every + MINUTE)
        .await
        .unwrap();
    assert_eq!(f.budget, None, "kept");
    let f = super::super::device::figures(c, "p_home", now).await.unwrap();
    let (left, projected) = f.budget.unwrap();
    assert!(close(left, 30.0 - 21.7), "{left:?}");
    assert!(close(projected, 21.7 + 0.5 * 0.6 + 11.0 * 1.1), "{projected:?}");
    let v = super::super::device::values_of(&f, 0);
    assert!(
        v.contains(&("budget_left", homesm_base::Data::Number(8.3))),
        "{v:?}"
    );
}
