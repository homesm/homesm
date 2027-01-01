//! The weekly line and the monthly letter against a core of their own, in
//! the home's time zone (Europe/London), from hourly rows written into
//! `stats.db`: a week's figures against the sum of its days' usuals, its
//! two reasons and never the heat pump, the days away, and the same without
//! a price; a part in a child's own room not named to her brother; a month
//! against its usual and the same month a year before, always on with its
//! largest part and the suggestion, read through one day at a time (what a
//! letter costs); the weekly line on Monday at 08:00 to those who live here
//! but Young ones, each person's own switches, never on the channels; the
//! letter on the 1st at 09:00 in Chat and on the channels, across a clock
//! change; a letter missed while the hub was off sent the same day and
//! never the next; and every text in each language with its plural forms.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, now_ms};
use homesm_protocol as proto;
use homesm_rules::HomeMode;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::digest::{self, Kind};
use super::digest_words;
use super::usual;
use super::usual_tests::{at, close, day_of, day_rows, meters, mode_at, priced_home, principal, tz};
use crate::api::Principal;
use crate::api::tests::{As, call, person, session};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Place, Right, Rights};
use homesm_words::LANGUAGES;

/// Monday 16 November 2026, a day of the week asked.
const WEEK: &str = "2026-11-18T13:00:00Z";
/// Monday 23 November 2026 at 08:00 home time: the weekly line's moment.
const MONDAY_8: &str = "2026-11-23T08:00:00Z";
/// Sunday 1 November 2026 at 09:00 home time (GMT, the clocks went back on
/// 25 October): the monthly letter's moment for October.
const FIRST_9: &str = "2026-11-01T09:00:00Z";

fn fits(v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::tests::conforms(
        &root["components"]["schemas"]["EnergyDigest"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

fn f(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

/// The digest `p` is given now for the period of `kind` that holds `t`, as
/// it fits the contract, and how many answers of `GET /energy` it cost.
async fn digest_of(c: &Arc<Core>, p: &Principal, kind: Kind, t: &str) -> (Json, usize) {
    let before = super::ASKED.with(|n| n.get());
    let v = digest::facts(c, p, kind, Some(at(t)), now_ms()).await.unwrap();
    fits(&v);
    (v, super::ASKED.with(|n| n.get()) - before)
}

/// Rows of `wh(local hour)` on every local day from `first` to `last`.
async fn days(c: &Arc<Core>, value: i64, first: i64, last: i64, wh: impl Fn(u32) -> Option<f64> + Copy) {
    for d in first..=last {
        day_rows(c, value, d, wh).await;
    }
}

fn place(c: &Core, id: &str, kind: &str, parent: &str) {
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

fn name(c: &Core, device: &str) -> String {
    lock(&c.model).devices[device].name.clone()
}

/// The digest's notifications of a person, their bodies.
fn notes_of(c: &Core, person: &str) -> Vec<Json> {
    lock(&c.notifications)
        .iter()
        .filter(|n| n.person == person && n.body["cause"]["id"] == json!(digest::CAUSE_ID))
        .map(|n| n.body.clone())
        .collect()
}

async fn put_mine(c: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "PUT",
        "/energy/digest/mine",
        Some(body),
        &[],
    )
    .await
}

async fn get(c: &Arc<Core>, s: &str, path: &str) -> Json {
    let r = call(c, As::Cookie(s), None, "GET", path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
    r.json
}

/// What the timer sent is forgotten, as by a new start with an empty
/// `state.db`.
async fn forget(c: &Arc<Core>) {
    digest::restart(c);
    c.db.call(|dbs| {
        dbs.state
            .execute("DELETE FROM energy_digest_sent", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// A period of a kind marked sent for the home in `state.db`.
async fn sent(c: &Arc<Core>, kind: Kind, start: &str) {
    let (k, s) = (kind.as_str(), at(start));
    c.db.call(move |dbs| {
        dbs.state
            .execute(
                "INSERT OR REPLACE INTO energy_digest_sent (home, kind, start) VALUES ('p_home', ?1, ?2)",
                params![k, s],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// A chat of the messages module, as a person's outside channel.
fn add_chat(c: &Arc<Core>, id: &str) -> String {
    lock(&c.adding).hint("messages", id, FIRST_HOME);
    c.module_devices(
        "messages",
        vec![
            proto::Device::new(
                id.to_owned(),
                vec![proto::Identifier::new("vendor", format!("messages:{id}"))],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("messaging").with_features(&["buttons", "replies"])],
                )],
            )
            .kind("message_channel"),
        ],
        false,
    );
    lock(&c.model).device_id_for("messages", id).cloned().unwrap()
}

/// What the channels were told: the `send` commands in the activity log,
/// once `n` of them are there or a second and a half has passed (for none,
/// after half a second, time enough for a command beside its caller).
async fn told(c: &Arc<Core>, admin: &str, n: usize) -> Vec<Json> {
    let mut sends = Vec::new();
    for i in 0..30 {
        if n == 0 && i < 10 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        c.flush(true).await;
        let a = get(c, admin, "/history/activity?limit=500").await;
        sends = a["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["data"]["command"] == json!("send"))
            .cloned()
            .collect();
        if n == 0 || sends.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sends
}

// ------------------------------------------------------------------ the facts

/// The week of 16 November against the 6 weeks before it: the dryer, the
/// heat pump, the kettle and a lamp each used three times as much an hour
/// as before (four times, the heat pump), so the week is 250 % more than
/// its usual, the sum of its days'; the reasons are the dryer and the
/// kettle, the two that rose the most but the heat pump, never one, and not
/// the lamp, the third; Wednesday and Thursday on holiday are two days
/// away. Its 42 days before and the week itself are 43 answers of `GET
/// /energy`. Without a price, the energy alone.
#[tokio::test]
async fn a_week_against_its_usual_two_reasons_never_the_heat_pump_and_the_days_away() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("dryer", "plug", &["onoff", "energy_meter"]),
            ("pump", "heat_pump", &["energy_meter"]),
            ("kettle", "plug", &["onoff", "energy_meter"]),
            ("lamp", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let monday = day_of(c, WEEK) - 2;
    for ((_, v), (before, now)) in ids
        .iter()
        .zip([(50.0, 150.0), (100.0, 400.0), (20.0, 60.0), (10.0, 20.0)])
    {
        days(c, *v, monday - 42, monday - 1, move |_| Some(before)).await;
        days(c, *v, monday, monday + 6, move |_| Some(now)).await;
    }
    mode_at(c, monday + 2, 0, HomeMode::Holiday).await;
    mode_at(c, monday + 4, 0, HomeMode::Home).await;

    let (d, cost) = digest_of(c, &amy, Kind::Week, WEEK).await;
    assert_eq!(cost, 43, "the 42 days before and the week: {d}");
    let tz = tz(c);
    assert_eq!(d["period"], "week");
    assert_eq!(
        d["from"],
        json!(homesm_base::time::format_rfc3339(tz.at_day_time(monday, 0)))
    );
    assert_eq!(
        d["to"],
        json!(homesm_base::time::format_rfc3339(tz.at_day_time(monday + 7, 0)))
    );
    assert_eq!(d["as_of"], d["to"]);
    assert!(close(f(&d, "measured_wh"), 105_840.0), "{d}");
    assert!(close(f(&d, "estimated_wh"), 0.0), "{d}");
    assert!(close(f(&d, "cost"), 26.46), "{d}");
    assert_eq!(d["currency"], "EUR");
    let u = &d["usual"];
    assert!(close(f(u, "measured_wh"), 30_240.0), "{u}");
    assert!(close(f(u, "cost"), 7.56), "{u}");
    assert_eq!(u["days"], 6);
    assert_eq!(
        d["change"],
        json!({ "energy": 2.5, "cost": 2.5, "direction": "more" }),
        "{d}"
    );
    assert_eq!(d["away_days"], 2, "{d}");
    assert_eq!(
        d["reasons"],
        json!([
            { "device": ids[0].0, "part": "main", "wh": 25_200.0, "usual_wh": 8_400.0, "cost_change": 4.2 },
            { "device": ids[2].0, "part": "main", "wh": 10_080.0, "usual_wh": 3_360.0, "cost_change": 1.68 },
        ]),
        "{d}"
    );
    // A week has no last year and no suggestion.
    assert!(
        d.get("last_year").is_none() && d.get("suggestion").is_none(),
        "{d}"
    );
    assert!(d.get("sun_share").is_none(), "{d}");
    // Always on at its end: each part's quietest night hours.
    assert!(close(f(&d["always_on"], "watts"), 630.0), "{d}");
    assert_eq!(d["always_on"]["part"]["device"], json!(ids[1].0), "{d}");
    assert_eq!(
        digest_words::line("en", &d),
        "Last week EUR 26.46 (106 kWh), 250 % more than usual (2 days away)."
    );

    // Without a price: no cost anywhere, the change by the energy.
    lock(&c.model).tariffs.set("p_home", None);
    let (d, _) = digest_of(c, &amy, Kind::Week, WEEK).await;
    for k in ["cost", "currency", "fixed_cost"] {
        assert!(d.get(k).is_none(), "{k}: {d}");
    }
    assert!(d["usual"].get("cost").is_none(), "{d}");
    assert_eq!(d["change"], json!({ "energy": 2.5, "direction": "more" }), "{d}");
    assert!(d["reasons"][0].get("cost_change").is_none(), "{d}");
    assert!(d["always_on"].get("year_cost").is_none(), "{d}");
    assert_eq!(
        digest_words::line("en", &d),
        "Last week 106 kWh, 250 % more than usual (2 days away)."
    );

    // The API gives the same, and refuses a period it does not know.
    let s = session(c, &amy.person);
    let r = get(c, &s, "/energy/digest?period=week&at=2026-11-18T13:00:00Z").await;
    assert_eq!(r["reasons"], d["reasons"], "{r}");
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/energy/digest?period=day",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = call(c, As::Cookie(&s), None, "GET", "/energy/digest", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}

/// A week less than usual names the parts that fell the most; one whose
/// usual is not known yet stands alone, with no reasons.
#[tokio::test]
async fn less_names_what_fell_and_with_no_usual_the_figures_stand_alone() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("dryer", "plug", &["onoff", "energy_meter"]),
            ("kettle", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let monday = day_of(c, WEEK) - 2;
    days(c, ids[0].1, monday - 42, monday - 1, |_| Some(100.0)).await;
    days(c, ids[0].1, monday, monday + 6, |_| Some(40.0)).await;
    days(c, ids[1].1, monday - 42, monday + 6, |_| Some(10.0)).await;
    let (d, _) = digest_of(c, &amy, Kind::Week, WEEK).await;
    assert_eq!(d["change"]["direction"], "less", "{d}");
    assert_eq!(d["reasons"].as_array().map(Vec::len), Some(1), "{d}");
    assert_eq!(d["reasons"][0]["device"], json!(ids[0].0), "{d}");
    assert!(close(f(&d["reasons"][0], "cost_change"), -2.52), "{d}");
    assert!(
        digest_words::line("en", &d).ends_with("% less than usual. 🌿"),
        "{d}"
    );

    // A week with no day before it: no usual.
    let (d, _) = digest_of(c, &amy, Kind::Week, "2026-10-08T13:00:00Z").await;
    assert_eq!(d["usual"], Json::Null, "{d}");
    assert!(d.get("change").is_none(), "{d}");
    assert_eq!(d["reasons"], json!([]), "{d}");
}

/// Mia's console, in her own room, rose the most; her brother Leo has the
/// same totals but never the console among the reasons, nor anywhere.
#[tokio::test]
async fn a_part_in_a_childs_room_is_not_named_to_her_brother() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_mia", "room", "p_up");
    let ids = meters(
        c,
        &[
            ("console", "plug", &["onoff", "energy_meter"]),
            ("dryer", "plug", &["onoff", "energy_meter"]),
        ],
    );
    {
        let mut m = lock(&c.model);
        m.devices.get_mut(&ids[0].0).unwrap().place = Some("p_mia".into());
        m.devices.get_mut(&ids[1].0).unwrap().place = Some("p_up".into());
    }
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    crate::groups::settle(c).await.unwrap();
    let monday = day_of(c, WEEK) - 2;
    days(c, ids[0].1, monday - 42, monday - 1, |_| Some(10.0)).await;
    days(c, ids[0].1, monday, monday + 6, |_| Some(100.0)).await;
    days(c, ids[1].1, monday - 42, monday - 1, |_| Some(10.0)).await;
    days(c, ids[1].1, monday, monday + 6, |_| Some(50.0)).await;

    let (all, _) = digest_of(c, &amy, Kind::Week, WEEK).await;
    let (hers, _) = digest_of(c, &principal(c, &session(c, &mia)), Kind::Week, WEEK).await;
    let (his, _) = digest_of(c, &principal(c, &session(c, &leo)), Kind::Week, WEEK).await;
    for d in [&all, &hers] {
        assert_eq!(d["reasons"][0]["device"], json!(ids[0].0), "{d}");
    }
    assert_eq!(his["reasons"].as_array().map(Vec::len), Some(1), "{his}");
    assert_eq!(his["reasons"][0]["device"], json!(ids[1].0), "{his}");
    assert!(!his.to_string().contains(ids[0].0.as_str()), "{his}");
    for k in ["measured_wh", "cost", "usual", "change"] {
        assert_eq!(his[k], all[k], "in his totals: {his}");
    }
}

/// October 2026 (with its 25-hour day) against its usual and against
/// October 2025: the dryer used three times as much as in the weeks before,
/// the heat pump too, the fridge the same. The usual is the step's own sum
/// of the days' usuals, read through each day once: the 66 days the
/// month's days rest on, the month and the month a year before, 68 answers
/// of `GET /energy`. The reason is the dryer, never the heat pump; always on
/// at the month's end is the heat pump's, the fridge's and the TV's power
/// when off, the largest part the heat pump; the suggestion is the TV's
/// power when off, else the fridge, never the heat pump. A month counted
/// from its middle a year before is not set beside this one.
#[tokio::test]
async fn a_month_against_usual_and_last_year_its_reason_always_on_and_the_suggestion() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("dryer", "plug", &["onoff", "energy_meter"]),
            ("fridge", "plug", &["onoff", "energy_meter"]),
            ("pump", "heat_pump", &["energy_meter"]),
        ],
    );
    let (dryer, fridge, pump) = (ids[0].1, ids[1].1, ids[2].1);
    c.module_devices(
        super::usual_tests::MODULE,
        vec![super::usual_tests::device("tv", "tv", &["onoff"])],
        true,
    );
    let tv = lock(&c.model)
        .device_id_for(super::usual_tests::MODULE, "tv")
        .cloned()
        .unwrap();
    let s = session(c, &amy.person);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/devices/{tv}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 100, "off_watts": 10 } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let first = day_of(c, "2026-10-01T13:00:00Z");
    let last = day_of(c, "2026-10-31T13:00:00Z");
    let day_time = |hour: u32| (7..=21).contains(&hour);
    days(c, dryer, first - 42, first - 1, move |hr| {
        day_time(hr).then_some(50.0)
    })
    .await;
    days(c, dryer, first, last, move |hr| day_time(hr).then_some(150.0)).await;
    days(c, fridge, first - 42, last, |_| Some(40.0)).await;
    days(c, pump, first - 42, first - 1, |_| Some(100.0)).await;
    days(c, pump, first, last, |_| Some(300.0)).await;
    // October 2025, counted from its first hour by the fridge.
    let year_before = day_of(c, "2025-10-01T13:00:00Z");
    days(c, dryer, year_before, year_before + 30, move |hr| {
        day_time(hr).then_some(100.0)
    })
    .await;
    days(c, fridge, year_before, year_before + 30, |_| Some(40.0)).await;
    days(c, pump, year_before, year_before + 30, |_| Some(200.0)).await;

    let (d, cost) = digest_of(c, &amy, Kind::Month, "2026-10-15T13:00:00Z").await;
    assert_eq!(cost, 68, "{d}");
    let tz = tz(c);
    let (from, to) = (tz.at_day_time(first, 0), tz.at_day_time(last + 1, 0));
    assert_eq!(to - from, 31 * 24 * HOUR + HOUR, "October has its 25-hour day");
    // 31 days of the dryer's 2,250 Wh, 745 hours of the fridge's 40 and the heat pump's 300.
    assert!(close(f(&d, "measured_wh"), 323_050.0), "{d}");
    assert!(close(f(&d, "cost"), 80.7625), "{d}");
    let fresh = usual::of_period(c, &amy, &tz, (from, to), now_ms())
        .await
        .unwrap()
        .unwrap();
    assert!(
        close(
            f(&d["usual"], "measured_wh"),
            (fresh.home.measured_wh * 10.0).round() / 10.0
        ),
        "{d}"
    );
    assert!(
        close(
            f(&d["usual"], "cost"),
            (fresh.home.cost.unwrap() * 1e4).round() / 1e4
        ),
        "{d}"
    );
    assert_eq!(d["usual"]["days"], json!(fresh.days), "{d}");
    assert_eq!(d["change"]["direction"], "more", "{d}");
    // The dryer's usual: 750 Wh a day to the 21st, 1,500 to the 28th, then 2,250.
    assert_eq!(
        d["reasons"],
        json!([{ "device": ids[0].0, "part": "main", "wh": 69_750.0, "usual_wh": 33_000.0, "cost_change": 9.1875 }]),
        "{d}"
    );
    let ly = &d["last_year"];
    assert!(close(f(ly, "measured_wh"), 225_300.0), "{ly}");
    assert!(close(f(ly, "cost"), 56.325), "{ly}");
    assert_eq!(
        ly["change"],
        json!({ "energy": 0.4339, "cost": 0.4339, "direction": "more" }),
        "{ly}"
    );
    let a = &d["always_on"];
    assert!(close(f(a, "watts"), 350.0), "{a}");
    assert_eq!(a["estimated"], true, "{a}");
    assert!(close(f(a, "year_cost"), 766.5), "{a}");
    assert_eq!(
        a["part"],
        json!({ "device": ids[2].0, "part": "main", "watts": 300.0, "how": "quiet_hours", "estimated": false, "year_cost": 657.0 }),
        "{a}"
    );
    assert_eq!(
        d["suggestion"],
        json!({ "key": "off_power", "device": tv, "part": "main", "watts": 10.0, "year_wh": 87_600.0, "year_cost": 21.9 }),
        "{d}"
    );
    let named = |device: &str, _: &str| name(c, device);
    let (title, body) = digest_words::letter("en", &d, (2026, 10), &named);
    assert_eq!(title, "Energy · October 2026");
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 5, "{body}");
    assert!(
        lines[0].starts_with("Last month EUR 80.76 (323 kWh), ") && lines[0].ends_with("% more than usual."),
        "{body}"
    );
    assert_eq!(lines[1], "Against the same month last year: 43 % more.");
    assert_eq!(
        lines[2],
        format!("{} used 37 kWh more than usual (EUR 9.19).", name(c, &ids[0].0))
    );
    assert!(
        lines[3].starts_with("Always on: 350 W, about EUR 76")
            && lines[3].ends_with(&format!(" The most of it: {}, 300 W.", name(c, &ids[2].0))),
        "{body}"
    );
    assert_eq!(
        lines[4],
        format!("{} draws 10 W while off: about EUR 21.90 a year.", name(c, &tv))
    );

    // Without the TV's power when off: the fridge, never the heat pump.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/devices/{tv}"),
        Some(json!({ "parts": { "main": { "estimate": null } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let (d, _) = digest_of(c, &amy, Kind::Month, "2026-10-15T13:00:00Z").await;
    assert_eq!(
        d["suggestion"],
        json!({ "key": "always_on", "device": ids[1].0, "part": "main", "watts": 40.0, "year_wh": 350_400.0, "year_cost": 87.6 }),
        "{d}"
    );

    // A year before, counted from the 2nd only: no last year.
    let first_year = (tz.at_day_time(year_before, 0), tz.at_day_time(year_before + 1, 0));
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "DELETE FROM stat_hour WHERE start >= ?1 AND start < ?2",
                params![first_year.0, first_year.1],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let (d, _) = digest_of(c, &amy, Kind::Month, "2026-10-15T13:00:00Z").await;
    assert_eq!(d["last_year"], Json::Null, "{d}");
    // A month that runs has none, and a week never.
    let (d, _) = digest_of(c, &amy, Kind::Month, "2099-01-01T01:00:00Z").await;
    assert!(d.get("last_year").is_none(), "{d}");
    assert!(d["as_of"].as_str() < d["to"].as_str(), "{d}");
}

// ------------------------------------------------------------------ sending

/// The weekly line on Monday at 08:00 home time goes to Amy and Bo, who
/// live here, in their languages, and not to Mia, a Young one, nor to Vic,
/// a visitor; to their notifications with "Show me" on that week, never to
/// Amy's channel. Bo turns his off and Mia hers on: the next goes to Amy and
/// Mia. The switches are each person's own.
#[tokio::test]
async fn the_weekly_line_on_monday_at_08_00_to_those_who_live_here_but_young_ones() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(c, &[("dryer", "plug", &["onoff", "energy_meter"])]);
    let monday = day_of(c, WEEK) - 2;
    days(c, ids[0].1, monday - 42, monday - 1, |_| Some(100.0)).await;
    days(c, ids[0].1, monday, monday + 6, |_| Some(92.0)).await;
    let control = Rights {
        home: Right::Control,
        ..Rights::default()
    };
    let bo = person(c, "bo", control.clone()).await;
    let mia = person(c, "mia", control.clone()).await;
    let vic = person(
        c,
        "vic",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    crate::groups::settle(c).await.unwrap();
    let sa = session(c, &amy.person);
    for (who, group) in [(&mia, "g_young_ones"), (&vic, "g_inner_circle")] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/people/{who}"),
            Some(json!({ "groups": [group] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    lock(&c.model).people.get_mut(&bo).unwrap().region.language = Some("de".into());
    let chat = add_chat(c, "telegram_amy");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        &format!("/people/{}/channels", amy.person),
        Some(json!({ "channels": [{ "device": chat, "part": "main" }] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let (s_bo, s_mia, s_vic) = (session(c, &bo), session(c, &mia), session(c, &vic));
    assert_eq!(
        get(c, &sa, "/energy/digest/mine").await,
        json!({ "weekly": true, "monthly": true })
    );
    assert_eq!(
        get(c, &s_bo, "/energy/digest/mine").await,
        json!({ "weekly": true, "monthly": true })
    );
    for s in [&s_mia, &s_vic] {
        assert_eq!(
            get(c, s, "/energy/digest/mine").await,
            json!({ "weekly": false, "monthly": false })
        );
    }

    // Nothing is due before 08:00; then the week before goes.
    digest::run_due(c, at("2026-11-21T13:00:00Z")).await.unwrap();
    assert_eq!(
        digest::next_at_for(c, at("2026-11-23T07:59:00Z")),
        Some(at(MONDAY_8))
    );
    digest::run_due(c, at(MONDAY_8)).await.unwrap();
    let mine = notes_of(c, &amy.person);
    assert_eq!(mine.len(), 1, "{mine:?}");
    let n = &mine[0];
    assert_eq!(
        n["message"], "Last week EUR 3.86 (15 kWh), 8 % less than usual. 🌿",
        "{n}"
    );
    assert!(n.get("title").is_none(), "{n}");
    assert_eq!(n["importance"], "low", "{n}");
    assert_eq!(
        n["actions"],
        json!([{ "id": "show", "label": "Show me", "link": "/energy?period=week&day=2026-11-16" }]),
        "{n}"
    );
    let his = notes_of(c, &bo);
    assert_eq!(his.len(), 1, "{his:?}");
    assert_eq!(
        his[0]["message"], "Letzte Woche 3,86 EUR (15 kWh), 8 % weniger als üblich. 🌿",
        "{his:?}"
    );
    assert_eq!(his[0]["actions"][0]["label"], "Zeig es mir");
    assert!(notes_of(c, &mia).is_empty() && notes_of(c, &vic).is_empty());
    // Once: the next wake sends nothing, and the next is next Monday's.
    digest::run_due(c, at("2026-11-23T08:30:00Z")).await.unwrap();
    assert_eq!(notes_of(c, &amy.person).len(), 1);
    assert_eq!(
        digest::sent_of(c, "p_home", Kind::Week),
        Some(tz(c).at_day_time(monday, 0))
    );
    assert_eq!(
        digest::next_at_for(c, at("2026-11-23T08:30:00Z")),
        Some(at("2026-11-30T08:00:00Z"))
    );
    // Never on the channels.
    assert!(told(c, &sa, 0).await.is_empty(), "the line went to a channel");

    // Each person's own switches.
    let r = put_mine(c, &s_bo, json!({ "weekly": false })).await;
    assert_eq!(r.json, json!({ "weekly": false, "monthly": true }), "{}", r.json);
    let r = put_mine(c, &s_mia, json!({ "weekly": true })).await;
    assert_eq!(r.json, json!({ "weekly": true, "monthly": false }), "{}", r.json);
    let r = put_mine(c, &s_mia, json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = put_mine(c, &s_mia, json!({ "daily": true })).await;
    assert!(r.status.is_client_error(), "{}", r.json);
    assert_eq!(
        get(c, &sa, "/energy/digest/mine").await,
        json!({ "weekly": true, "monthly": true })
    );
    forget(c).await;
    digest::run_due(c, at(MONDAY_8)).await.unwrap();
    assert_eq!(notes_of(c, &amy.person).len(), 2);
    assert_eq!(notes_of(c, &bo).len(), 1, "Bo turned his off");
    let hers = notes_of(c, &mia);
    assert_eq!(hers.len(), 1, "Mia turned hers on");
    assert_eq!(hers[0]["message"], mine[0]["message"]);
    assert!(notes_of(c, &vic).is_empty());
}

/// October's letter on Sunday 1 November at 09:00 home time, an hour later
/// in UTC than it would have been before the clocks went back: in Amy's
/// notifications with its title and in her channel; in German for Bo. And
/// April's 1st, in summer time, at 07:00 UTC.
#[tokio::test]
async fn the_letter_on_the_1st_at_09_00_in_chat_and_on_the_channels_across_a_clock_change() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(c, &[("fridge", "plug", &["onoff", "energy_meter"])]);
    let first = day_of(c, "2026-10-01T13:00:00Z");
    days(c, ids[0].1, first - 42, first + 30, |_| Some(40.0)).await;
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    lock(&c.model).people.get_mut(&bo).unwrap().region.language = Some("de".into());
    let sa = session(c, &amy.person);
    let chat = add_chat(c, "telegram_amy");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        &format!("/people/{}/channels", amy.person),
        Some(json!({ "channels": [{ "device": chat, "part": "main" }] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    // Read what was sent, none: nothing is due on the 31st.
    digest::run_due(c, at("2026-10-31T13:00:00Z")).await.unwrap();
    assert_eq!(
        digest::next_at_for(c, at("2026-10-31T13:00:00Z")),
        Some(at(FIRST_9))
    );
    assert_eq!(
        digest::next_at_for(c, at("2026-03-31T13:00:00Z")),
        Some(at("2026-04-01T08:00:00Z"))
    );

    digest::run_due(c, at(FIRST_9)).await.unwrap();
    let mine = notes_of(c, &amy.person);
    assert_eq!(mine.len(), 1, "{mine:?}");
    let n = &mine[0];
    assert_eq!(n["title"], "Energy · October 2026", "{n}");
    // 745 hours of 40 Wh.
    assert_eq!(
        n["message"].as_str().unwrap().lines().next(),
        Some("Last month EUR 7.45 (30 kWh), about usual."),
        "{n}"
    );
    assert_eq!(n["importance"], "normal", "{n}");
    assert_eq!(
        n["actions"][0]["link"], "/energy?period=month&day=2026-10-01",
        "{n}"
    );
    let his = notes_of(c, &bo);
    assert_eq!(his.len(), 1, "{his:?}");
    assert_eq!(his[0]["title"], "Energie · Oktober 2026");
    assert!(
        his[0]["message"]
            .as_str()
            .unwrap()
            .starts_with("Letzten Monat 7,45 EUR (30 kWh), etwa wie üblich."),
        "{his:?}"
    );
    // On Amy's channel, as her notifications go.
    let sends = told(c, &sa, 1).await;
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0]["device"], json!(chat), "{sends:?}");
    assert_eq!(
        sends[0]["data"]["args"]["title"], "Energy · October 2026",
        "{sends:?}"
    );
    assert_eq!(sends[0]["data"]["args"]["text"], n["message"], "{sends:?}");
}

/// The hub was off at 09:00 on the 1st: started at 11:00 the same day, it
/// sends October's letter; started on the 2nd, it does not, and the next is
/// December's.
#[tokio::test]
async fn a_letter_missed_while_the_hub_was_off_goes_the_same_day_and_never_the_next() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(c, &[("fridge", "plug", &["onoff", "energy_meter"])]);
    let first = day_of(c, "2026-10-01T13:00:00Z");
    days(c, ids[0].1, first - 42, first + 30, |_| Some(40.0)).await;
    let letters = |c: &Core| {
        notes_of(c, &amy.person)
            .into_iter()
            .filter(|n| n.get("title").is_some())
            .count()
    };
    // Before the stop, September's letter and the last week of October went.
    sent(c, Kind::Month, "2026-08-31T23:00:00Z").await;
    sent(c, Kind::Week, "2026-10-26T00:00:00Z").await;

    // Started at 11:00 on the 1st: at once, and it goes.
    digest::restart(c);
    let eleven = at("2026-11-01T11:00:00Z");
    assert_eq!(digest::next_at_for(c, eleven), Some(eleven));
    digest::run_due(c, eleven).await.unwrap();
    assert_eq!(letters(c), 1);
    assert_eq!(
        digest::sent_of(c, "p_home", Kind::Month),
        Some(at("2026-09-30T23:00:00Z"))
    );

    // Started on the 2nd instead: nothing goes, the next is 1 December's.
    sent(c, Kind::Month, "2026-08-31T23:00:00Z").await;
    digest::restart(c);
    let next_day = at("2026-11-02T09:30:00Z");
    digest::run_due(c, next_day).await.unwrap();
    assert_eq!(letters(c), 1, "a day late, it is skipped");
    assert_eq!(
        digest::sent_of(c, "p_home", Kind::Month),
        Some(at("2026-08-31T23:00:00Z"))
    );
    assert_eq!(digest::next_at_for(c, next_day), Some(at("2026-11-09T08:00:00Z")));
    // Missed on a Monday the timer ran, it is still due that day.
    assert_eq!(
        digest::next_at_for(c, at("2026-11-30T13:00:00Z")),
        Some(at("2026-11-30T08:00:00Z"))
    );
    // A clock never set: nothing is due.
    assert_eq!(digest::next_at_for(c, 86_400_000), None);
    // Nothing for a person whose figures count nothing.
    let nobody = person(
        c,
        "eve",
        Rights {
            home: Right::None,
            ..Rights::default()
        },
    )
    .await;
    forget(c).await;
    digest::run_due(c, eleven).await.unwrap();
    assert_eq!(letters(c), 2);
    assert!(notes_of(c, &nobody).is_empty());
}

// ------------------------------------------------------------------ the words

fn sample(period: &str, direction: Option<(&str, f64)>, priced: bool, away: u64) -> Json {
    let mut d = json!({
        "period": period,
        "measured_wh": 52_000.0,
        "estimated_wh": 400.0,
        "usual": null,
        "away_days": away,
        "reasons": [],
        "always_on": { "watts": null, "estimated": false },
    });
    if priced {
        d["cost"] = json!(14.2);
        d["currency"] = json!("EUR");
    }
    if let Some((dir, x)) = direction {
        d["usual"] = json!({ "measured_wh": 57_000.0, "estimated_wh": 0.0, "days": 6 });
        d["change"] = json!({ "energy": x, "direction": dir });
        if priced {
            d["change"]["cost"] = json!(x);
        }
    }
    d
}

/// Every line in each language: less with the leaf, about, more, the usual
/// not known, no price, the days away by each language's plural forms, the
/// sun's share; and the letter's lines.
#[test]
fn each_text_in_each_language_with_its_plural_forms() {
    let less = sample("week", Some(("less", -0.0811)), true, 0);
    let about = sample("week", Some(("about", 0.03)), true, 0);
    let more = sample("month", Some(("more", 0.12)), false, 0);
    let alone = sample("week", None, true, 0);
    let away = |n| sample("week", Some(("less", -0.3)), true, n);
    let expect: [(&str, [&str; 5]); 4] = [
        (
            "en",
            [
                "Last week EUR 14.20 (52 kWh), 8 % less than usual. 🌿",
                "Last week EUR 14.20 (52 kWh), about usual.",
                "Last month 52 kWh, 12 % more than usual.",
                "Last week EUR 14.20 (52 kWh).",
                "Last week EUR 14.20 (52 kWh), 30 % less than usual (3 days away). 🌿",
            ],
        ),
        (
            "de",
            [
                "Letzte Woche 14,20 EUR (52 kWh), 8 % weniger als üblich. 🌿",
                "Letzte Woche 14,20 EUR (52 kWh), etwa wie üblich.",
                "Letzten Monat 52 kWh, 12 % mehr als üblich.",
                "Letzte Woche 14,20 EUR (52 kWh).",
                "Letzte Woche 14,20 EUR (52 kWh), 30 % weniger als üblich (3 Tage abwesend). 🌿",
            ],
        ),
        (
            "pl",
            [
                "W zeszłym tygodniu 14,20 EUR (52 kWh), o 8% mniej niż zwykle. 🌿",
                "W zeszłym tygodniu 14,20 EUR (52 kWh), mniej więcej tyle co zwykle.",
                "W zeszłym miesiącu 52 kWh, o 12% więcej niż zwykle.",
                "W zeszłym tygodniu 14,20 EUR (52 kWh).",
                "W zeszłym tygodniu 14,20 EUR (52 kWh), o 30% mniej niż zwykle (3 dni poza domem). 🌿",
            ],
        ),
        (
            "it",
            [
                "La settimana scorsa 14,20 EUR (52 kWh), 8\u{a0}% in meno del solito. 🌿",
                "La settimana scorsa 14,20 EUR (52 kWh), circa come al solito.",
                "Il mese scorso 52 kWh, 12\u{a0}% in più del solito.",
                "La settimana scorsa 14,20 EUR (52 kWh).",
                "La settimana scorsa 14,20 EUR (52 kWh), 30\u{a0}% in meno del solito (3 giorni fuori casa). 🌿",
            ],
        ),
    ];
    for (lang, lines) in expect {
        let got = [
            digest_words::line(lang, &less),
            digest_words::line(lang, &about),
            digest_words::line(lang, &more),
            digest_words::line(lang, &alone),
            digest_words::line(lang, &away(3)),
        ];
        assert_eq!(got.map(|s| s), lines.map(str::to_owned), "{lang}");
    }
    // English for any other language.
    assert_eq!(digest_words::line("tr", &less), digest_words::line("en", &less));

    // The plural forms of the days away.
    let forms: [(&str, &[(u64, &str)]); 4] = [
        (
            "en",
            &[
                (1, "1 day away"),
                (2, "2 days away"),
                (11, "11 days away"),
                (21, "21 days away"),
            ],
        ),
        (
            "de",
            &[
                (1, "1 Tag abwesend"),
                (2, "2 Tage abwesend"),
                (21, "21 Tage abwesend"),
            ],
        ),
        (
            "pl",
            &[
                (1, "1 dzień poza domem"),
                (2, "2 dni poza domem"),
                (4, "4 dni poza domem"),
                (5, "5 dni poza domem"),
                (21, "21 dni poza domem"),
                (22, "22 dni poza domem"),
            ],
        ),
        (
            "it",
            &[
                (1, "1 giorno fuori casa"),
                (2, "2 giorni fuori casa"),
                (21, "21 giorni fuori casa"),
            ],
        ),
    ];
    for (lang, cases) in forms {
        for (n, text) in cases {
            assert_eq!(digest_words::away(lang, *n), *text, "{lang} {n}");
        }
    }
    let mut sun = less.clone();
    sun["sun_share"] = json!(0.41);
    assert_eq!(
        digest_words::line("en", &sun),
        "Last week EUR 14.20 (52 kWh), 8 % less than usual. 🌿 The sun covered 41 %."
    );

    // The letter, with every line, in each language.
    let mut d = sample("month", Some(("less", -0.0811)), true, 0);
    d["last_year"] = json!({ "change": { "energy": 0.12, "cost": 0.125, "direction": "more" } });
    d["reasons"] = json!([
        { "device": "d_dryer", "part": "main", "wh": 9_800.0, "usual_wh": 21_800.0, "cost_change": -3.1 },
        { "device": "d_tv", "part": "main", "wh": 6_000.0, "usual_wh": 2_000.0, "cost_change": 1.0 },
    ]);
    d["always_on"] = json!({ "watts": 84.0, "estimated": false, "year_cost": 183.96,
        "part": { "device": "d_fridge", "part": "main", "watts": 31.0, "how": "power", "estimated": false } });
    d["suggestion"] = json!({ "key": "off_power", "device": "d_tv", "part": "main", "watts": 10.0, "year_wh": 87_600.0, "year_cost": 21.9 });
    let names = |device: &str, _: &str| {
        match device {
            "d_dryer" => "Dryer",
            "d_tv" => "TV",
            _ => "Fridge",
        }
        .to_owned()
    };
    let letters = [
        (
            "en",
            "Energy · November 2026",
            "Last month EUR 14.20 (52 kWh), 8 % less than usual. 🌿\nAgainst the same month last year: 13 % more.\nDryer used 12 kWh less than usual (EUR 3.10).\nTV used 4.0 kWh more than usual (EUR 1.00).\nAlways on: 84 W, about EUR 184 a year. The most of it: Fridge, 31 W.\nTV draws 10 W while off: about EUR 21.90 a year.",
        ),
        (
            "de",
            "Energie · November 2026",
            "Letzten Monat 14,20 EUR (52 kWh), 8 % weniger als üblich. 🌿\nGegenüber dem gleichen Monat im Vorjahr: 13 % mehr.\nDryer hat 12 kWh weniger als üblich verbraucht (3,10 EUR).\nTV hat 4,0 kWh mehr als üblich verbraucht (1,00 EUR).\nImmer an: 84 W, etwa 184 EUR im Jahr. Am meisten davon: Fridge, 31 W.\nTV braucht ausgeschaltet 10 W: etwa 21,90 EUR im Jahr.",
        ),
        (
            "pl",
            "Energia · listopad 2026",
            "W zeszłym miesiącu 14,20 EUR (52 kWh), o 8% mniej niż zwykle. 🌿\nW porównaniu z tym samym miesiącem rok temu: o 13% więcej.\nDryer: zużycie o 12 kWh mniejsze niż zwykle (3,10 EUR).\nTV: zużycie o 4,0 kWh większe niż zwykle (1,00 EUR).\nStały pobór: 84 W, około 184 EUR rocznie. Najwięcej z tego: Fridge, 31 W.\nTV pobiera 10 W po wyłączeniu: około 21,90 EUR rocznie.",
        ),
        (
            "it",
            "Energia · novembre 2026",
            "Il mese scorso 14,20 EUR (52 kWh), 8\u{a0}% in meno del solito. 🌿\nRispetto allo stesso mese dell'anno scorso: 13\u{a0}% in più.\nDryer: 12 kWh in meno del solito (3,10 EUR).\nTV: 4,0 kWh in più del solito (1,00 EUR).\nSempre acceso: 84 W, circa 184 EUR all'anno. La parte più grande: Fridge, 31 W.\nTV usa 10 W da spento: circa 21,90 EUR all'anno.",
        ),
    ];
    for (lang, title, body) in letters {
        let (t, b) = digest_words::letter(lang, &d, (2026, 11), &names);
        assert_eq!((t.as_str(), b.as_str()), (title, body), "{lang}");
    }
    // The suggestion of a part on all the time, and no price: energy a year.
    d["suggestion"] =
        json!({ "key": "always_on", "device": "d_tv", "part": "main", "watts": 4.5, "year_wh": 39_420.0 });
    for k in ["cost", "currency"] {
        d.as_object_mut().unwrap().remove(k);
    }
    d["always_on"].as_object_mut().unwrap().remove("year_cost");
    let (_, b) = digest_words::letter("en", &d, (2026, 11), &names);
    assert!(b.ends_with("Always on: 84 W, about 736 kWh a year. The most of it: Fridge, 31 W.\nTV draws at least 4.5 W all the time: about 39 kWh a year."), "{b}");
    // Every language has its words, each with what it is filled with.
    for l in LANGUAGES {
        let w = digest_words::words(l);
        assert!(w.less.contains("{p}") && w.more.contains("{p}"), "{l}");
        assert!(w.title.contains("{month}") && w.title.contains("{year}"), "{l}");
        assert!(
            w.reason_more.contains("{name}") && w.reason_more.contains("{energy}"),
            "{l}"
        );
        assert!(
            w.off_power.contains("{watts}") && w.always_part.contains("{year}"),
            "{l}"
        );
    }
}
