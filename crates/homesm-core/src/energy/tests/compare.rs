//! Comparing, the year by month and the billing cycle (docs/contracts/api.md,
//! "Energy", "The period" and "Comparing"), through `GET /energy`'s work at
//! a chosen moment and through the API: today at 14:05 against the day
//! before across both changes of the clocks, the hour of the cut counted by
//! its share; a billing cycle from the 31st by month and compared; a year
//! by month across a change of tariff; a whole-home meter's rest in the
//! compared period; `as_of`; and what is refused.

use super::*;

/// A query as the API takes it, from its text.
fn query(s: &str) -> EnergyQuery {
    let map: serde_json::Map<String, Json> = s
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), json!(v)))
        .collect();
    serde_json::from_value(Json::Object(map)).unwrap()
}

/// An administrator of the first home, signed in.
fn admin(person: &str) -> Principal {
    Principal {
        person: person.into(),
        rights: Rights::administrator(),
        read_all: true,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: FIRST_HOME.into(),
        installation: Right::None,
        building: false,
    }
}

/// `GET /energy`'s answer at the moment `now`.
async fn asked_at(c: &Arc<Core>, person: &str, q: &str, now: &str) -> Json {
    let a = figures(c, &admin(person), &query(q), at(now))
        .await
        .map_err(|e| e.message)
        .unwrap();
    fits_the_contract(&a);
    a
}

fn instant(v: &Json, k: &str) -> i64 {
    v[k].as_str().and_then(parse_rfc3339).unwrap_or_default()
}

/// A home in London's time zone at 0.25 EUR a kWh and 0.5 a day, with a plug
/// that counts 100 Wh in every hour of `runs` (each its first hour and how
/// many), one after another on its meter.
async fn london_plug(runs: &[(&str, i64)]) -> (crate::api::tests::Home, String) {
    plug_in("Europe/London", runs).await
}

/// [`london_plug`] in the time zone `zone`.
async fn plug_in(zone: &str, runs: &[(&str, i64)]) -> (crate::api::tests::Home, String) {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    lock(&c.model).meta.tz = TimeZone::named(zone).unwrap();
    set_fixed(c, 0.25, "EUR", Some(0.5));
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["onoff", "power_measurement", "energy_meter"],
        )],
        true,
    );
    let mut level = 1000.0;
    for (first, hours) in runs {
        c.module_readings(MODULE, plug_readings(at(first), *hours, level));
        level += 100.0 * *hours as f64;
    }
    c.flush(true).await;
    (h, amy)
}

/// Monday 30 March 2026 at 14:05 in London meets Sunday 29 March, a day of
/// 23 hours, at 14:05 local: its 13 hours to 14:00 and 5 minutes of the
/// next, the hour of the cut by its share, priced and charged as any day.
/// Sunday 25 October at 14:05 (25 hours, 15 of them by then) meets the
/// Saturday at 14:05, 14 hours and 5 minutes: by local clock, not by elapsed
/// hours.
#[tokio::test]
async fn a_day_meets_the_day_before_at_the_same_clock_time_across_a_change_of_the_clocks() {
    let (h, amy) = london_plug(&[("2026-03-29T00:00:00Z", 37), ("2026-10-23T23:00:00Z", 39)]).await;
    let c = &h.core;
    let a = asked_at(c, &amy, "period=day&compare=previous", "2026-03-30T13:05:00Z").await;
    assert_eq!(span(&a), (at("2026-03-29T23:00:00Z"), at("2026-03-30T23:00:00Z")));
    assert_eq!(instant(&a, "as_of"), at("2026-03-30T13:05:00Z"), "{a}");
    assert!(a.get("cut").is_none(), "{a}");
    assert!(close(wh(&a, "measured_wh"), 1400.0), "{a}");
    assert_eq!(a["hours"].as_array().map(Vec::len), Some(15), "{a}");
    let b = &a["compare"];
    assert_eq!(span(b), (at("2026-03-29T00:00:00Z"), at("2026-03-29T23:00:00Z")));
    assert_eq!(instant(b, "cut"), at("2026-03-29T13:05:00Z"), "{b}");
    assert_eq!(instant(b, "as_of"), instant(b, "cut"), "{b}");
    assert!(
        close(wh(b, "measured_wh"), 1308.3),
        "13 hours and 5 minutes of 100 Wh: {b}"
    );
    let hours = b["hours"].as_array().unwrap();
    assert_eq!(hours.len(), 14, "{b}");
    assert!(close(wh(&hours[13], "measured_wh"), 8.3), "{b}");
    assert!(close(wh(b, "energy_cost"), 0.3271), "{b}");
    assert!(close(wh(b, "fixed_cost"), 0.5) && b["days_charged"] == 1, "{b}");
    assert_eq!(
        (b["price"].as_str(), b["currency"].as_str()),
        (Some("fixed"), Some("EUR"))
    );
    assert_eq!(b["unmetered"], json!([]), "{b}");
    assert!(b.get("compare").is_none(), "{b}");
    assert_eq!(b["parts"].as_array().map(Vec::len), Some(1), "{b}");

    let a = asked_at(c, &amy, "period=day&compare=previous", "2026-10-25T14:05:00Z").await;
    assert_eq!(span(&a), (at("2026-10-24T23:00:00Z"), at("2026-10-26T00:00:00Z")));
    assert!(close(wh(&a, "measured_wh"), 1500.0), "{a}");
    assert_eq!(a["hours"].as_array().map(Vec::len), Some(16), "{a}");
    let b = &a["compare"];
    assert_eq!(span(b), (at("2026-10-23T23:00:00Z"), at("2026-10-24T23:00:00Z")));
    assert_eq!(instant(b, "cut"), at("2026-10-24T13:05:00Z"), "{b}");
    assert!(close(wh(b, "measured_wh"), 1408.3), "{b}");

    // Asked once the day has ended, the day before counts whole and is not
    // cut; the answer runs to its end.
    let a = asked_at(
        c,
        &amy,
        "period=day&at=2026-10-25T13:00:00Z&compare=previous",
        "2026-11-28T14:05:00Z",
    )
    .await;
    assert_eq!(instant(&a, "as_of"), at("2026-10-26T00:00:00Z"), "{a}");
    let b = &a["compare"];
    assert!(b.get("cut").is_none(), "{b}");
    assert_eq!(instant(b, "as_of"), at("2026-10-24T23:00:00Z"), "{b}");
    assert!(close(wh(b, "measured_wh"), 2400.0), "the Saturday whole: {b}");
    // Tomorrow, which has not begun, meets today, which runs to now.
    let a = asked_at(
        c,
        &amy,
        "period=day&at=2026-10-26T00:30:00Z&compare=previous",
        "2026-10-25T14:05:00Z",
    )
    .await;
    assert_eq!(instant(&a, "as_of"), at("2026-10-25T14:05:00Z"), "{a}");
    assert_eq!(a["days"], json!([]), "{a}");
    let b = &a["compare"];
    assert!(b.get("cut").is_none(), "{b}");
    assert!(close(wh(b, "measured_wh"), 1500.0), "today to now: {b}");
}

/// In a home whose day begins on a half hour (India, +05:30), February met
/// on 31 March counts whole: its last hour, from 23:30 local on the 28th,
/// is its own, and the cut at its end leaves it as it is.
#[tokio::test]
async fn a_shorter_month_met_past_its_end_counts_whole_in_a_time_zone_of_half_hours() {
    let (h, amy) = plug_in("Asia/Kolkata", &[("2026-02-28T17:00:00Z", 2)]).await;
    let c = &h.core;
    let a = asked_at(
        c,
        &amy,
        "period=month&at=2026-02-15T06:00:00Z",
        "2026-03-31T06:00:00Z",
    )
    .await;
    assert!(close(wh(&a, "measured_wh"), 200.0), "February alone: {a}");
    let a = asked_at(c, &amy, "period=month&compare=previous", "2026-03-31T06:00:00Z").await;
    let b = &a["compare"];
    assert_eq!(instant(b, "cut"), at("2026-02-28T18:30:00Z"), "{b}");
    assert!(close(wh(b, "measured_wh"), 200.0), "February whole: {b}");
}

/// A chosen period from today's midnight to 15:00, asked at 14:05, meets
/// the 15 hours before it cut after as long, 14 hours and 5 minutes: 1,400
/// Wh against 1,408.3.
#[tokio::test]
async fn a_chosen_period_meets_the_hours_before_it_after_as_long() {
    let (h, amy) = london_plug(&[("2026-10-12T08:00:00Z", 29)]).await;
    let c = &h.core;
    let a = asked_at(
        c,
        &amy,
        "from=2026-10-12T23:00:00Z&to=2026-10-13T14:00:00Z&compare=previous",
        "2026-10-13T13:05:00Z",
    )
    .await;
    assert!(close(wh(&a, "measured_wh"), 1400.0), "{a}");
    let b = &a["compare"];
    assert_eq!(instant(b, "cut"), at("2026-10-12T22:05:00Z"), "{b}");
    assert!(close(wh(b, "measured_wh"), 1408.3), "{b}");
}

/// The tariffs of the first home: from the 31st, a fixed price and a daily
/// charge.
fn billing_from_the_31st(c: &Core) {
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "billing_day": 31, "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 }, "standing_charge": { "amount": 2, "per": "day" } },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
}

/// A billing cycle from the 31st: 31 January to 28 February 2026, by month
/// its two months, each with its energy, cost and days' charges; the cycle
/// before (31 December to 31 January) and the one starting in January a
/// year before (31 January to 28 February 2025). A home without a billing
/// day bills by the calendar month.
#[tokio::test]
async fn a_billing_cycle_from_the_31st_by_month_and_compared() {
    let (h, amy) = london_plug(&[("2026-01-31T11:00:00Z", 24)]).await;
    let c = &h.core;
    let sa = session(c, &amy);
    billing_from_the_31st(c);
    let a = energy_of(c, &sa, "period=billing&at=2026-02-15T13:00:00Z&group=month").await;
    fits_the_contract(&a);
    assert_eq!(span(&a), (at("2026-01-31T00:00:00Z"), at("2026-02-28T00:00:00Z")));
    assert_eq!(
        instant(&a, "as_of"),
        at("2026-02-28T00:00:00Z"),
        "a cycle past: {a}"
    );
    assert_eq!(a["days"], json!([]), "{a}");
    let months = a["months"].as_array().expect("months");
    assert_eq!(months.len(), 2, "{a}");
    assert_eq!(
        (instant(&months[0], "start"), instant(&months[0], "end")),
        (at("2026-01-31T00:00:00Z"), at("2026-02-01T00:00:00Z"))
    );
    assert_eq!(
        (instant(&months[1], "start"), instant(&months[1], "end")),
        (at("2026-02-01T00:00:00Z"), at("2026-02-28T00:00:00Z"))
    );
    // 31 January: 13 hours from 10:00 UTC to its midnight; February 11.
    assert!(close(wh(&months[0], "measured_wh"), 1300.0), "{a}");
    assert!(close(wh(&months[1], "measured_wh"), 1100.0), "{a}");
    assert!(
        close(wh(&months[0], "cost"), 0.325) && close(wh(&months[1], "cost"), 0.275),
        "{a}"
    );
    assert!(
        close(wh(&months[0], "fixed_cost"), 2.0) && close(wh(&months[1], "fixed_cost"), 54.0),
        "{a}"
    );
    assert!(
        close(wh(&a, "fixed_cost"), 56.0) && a["days_charged"] == 28,
        "{a}"
    );
    assert!(
        close(wh(&a, "measured_wh"), 2400.0) && close(wh(&a, "energy_cost"), 0.6),
        "{a}"
    );

    let a = energy_of(c, &sa, "period=billing&at=2026-02-15T13:00:00Z&compare=previous").await;
    fits_the_contract(&a);
    let b = &a["compare"];
    assert_eq!(span(b), (at("2025-12-31T00:00:00Z"), at("2026-01-31T00:00:00Z")));
    assert!(b.get("cut").is_none() && close(wh(b, "measured_wh"), 0.0), "{b}");
    assert_eq!(
        (b["days_charged"].as_i64(), b["days"].as_array().map(Vec::len)),
        (Some(31), Some(31))
    );
    let a = energy_of(c, &sa, "period=billing&at=2026-02-15T13:00:00Z&compare=last_year").await;
    assert_eq!(
        span(&a["compare"]),
        (at("2025-01-31T00:00:00Z"), at("2025-02-28T00:00:00Z"))
    );
    // No billing day: the calendar month.
    set_fixed(c, 0.25, "EUR", Some(2.0));
    let a = energy_of(c, &sa, "period=billing&at=2026-02-15T13:00:00Z").await;
    assert_eq!(span(&a), (at("2026-02-01T00:00:00Z"), at("2026-03-01T00:00:00Z")));
}

/// The year 2026 by month: twelve months, each with its days' energy and
/// cost, and the monthly fee of the tariff in force on its days, 10 to
/// June and 12 from July; the months add up to the year. While November
/// runs (28 November at 14:05), eleven months, November's fee by its days
/// begun.
#[test]
fn a_year_by_month_across_a_change_of_tariff() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 }, "standing_charge": { "amount": 10, "per": "month" } },
            { "valid_from": "2026-07-01", "price": { "kind": "fixed", "per_unit": 0.3 }, "standing_charge": { "amount": 12, "per": "month" } },
        ] } } }),
        false,
    )
    .unwrap();
    let year = periods::holding(&tz, periods::Kind::Year, at("2026-06-01T01:00:00Z"));
    // A kWh at each local noon.
    let first = tz.local_day(year.from);
    let noon: Hours = (first..first + 365)
        .map(|d| (periods::midnight(&tz, d) + 12 * HOUR, (1000.0, None)))
        .collect();
    let work = |now: i64| {
        let days = days_of(&tz, year.from, year.to, now).unwrap();
        let months = periods::months(&tz, year.from, year.to, &days);
        let w = Work {
            from: year.from,
            to: year.to,
            days,
            pricing: pricing(t.clone(), &tz),
            parts: vec![(
                meter("d_plug", false),
                noon.range(..now).map(|(k, x)| (*k, *x)).collect(),
            )],
            flags: Vec::new(),
            unmetered: Vec::new(),
            one_device: false,
            rooms: None,
            now,
            quarters: Default::default(),
            ..Default::default()
        };
        let a = answer_by(&w, Some(&months), MAX_HOURS);
        fits_the_contract(&a);
        a
    };
    let a = work(year.to + HOUR);
    assert_eq!(a["days"], json!([]), "{a}");
    let months = a["months"].as_array().unwrap();
    assert_eq!(months.len(), 12, "{a}");
    let days_in = [
        31.0, 28.0, 31.0, 30.0, 31.0, 30.0, 31.0, 31.0, 30.0, 31.0, 30.0, 31.0,
    ];
    for (i, m) in months.iter().enumerate() {
        let (price, fee) = if i < 6 { (0.25, 10.0) } else { (0.3, 12.0) };
        assert!(close(wh(m, "measured_wh"), 1000.0 * days_in[i]), "{i}: {m}");
        assert!(close(wh(m, "cost"), price * days_in[i]), "{i}: {m}");
        assert!(close(wh(m, "fixed_cost"), fee), "{i}: {m}");
    }
    let sum = |k: &str| months.iter().map(|m| wh(m, k)).sum::<f64>();
    assert!(close(sum("measured_wh"), wh(&a, "measured_wh")), "{a}");
    assert!((sum("cost") - wh(&a, "energy_cost")).abs() < 1e-6, "{a}");
    assert!((sum("fixed_cost") - wh(&a, "fixed_cost")).abs() < 1e-6, "{a}");
    assert!(close(wh(&a, "fixed_cost"), 132.0), "{a}");
    // While November runs: its 28 days begun of 30.
    let a = work(at("2026-11-28T14:05:00Z"));
    let months = a["months"].as_array().unwrap();
    assert_eq!(months.len(), 11, "{a}");
    assert!(close(wh(&months[10], "fixed_cost"), 12.0 * 28.0 / 30.0), "{a}");
    assert_eq!(instant(&months[10], "end"), at("2026-12-01T00:00:00Z"), "{a}");
    assert_eq!(a["days_charged"], 332, "{a}");
    let sum = |k: &str| months.iter().map(|m| wh(m, k)).sum::<f64>();
    assert!((sum("fixed_cost") - wh(&a, "fixed_cost")).abs() < 1e-6, "{a}");
    // One device: no fixed charges, by month too.
    let days = days_of(&tz, year.from, year.to, year.to).unwrap();
    let list = periods::months(&tz, year.from, year.to, &days);
    let w = Work {
        from: year.from,
        to: year.to,
        days,
        pricing: pricing(t.clone(), &tz),
        parts: vec![(meter("d_plug", false), noon.clone())],
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: true,
        rooms: None,
        now: year.to,
        quarters: Default::default(),
        ..Default::default()
    };
    let a = answer_by(&w, Some(&list), MAX_HOURS);
    assert!(
        a["months"][0].get("fixed_cost").is_none() && a.get("fixed_cost").is_none(),
        "{a}"
    );
}

/// With the home's grid meter, the day before has its own rest: on 13
/// October the meter counted 500 Wh and the plug behind it 800 (a rest of
/// -300, the meters disagreeing), on the 14th 1,000 and 300 (a rest of
/// 700). By month, the month has what was drawn, as its days.
#[tokio::test]
async fn the_day_before_has_a_whole_home_meter_s_rest_of_its_own() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.25, "EUR", None);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
        ],
        true,
    );
    let mains = id_of(c, "mains");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{mains}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for (t, m, p) in [
        ("2026-10-13T10:30:00Z", 5000.0, 100.0),
        ("2026-10-13T12:30:00Z", 5500.0, 900.0),
        ("2026-10-14T10:30:00Z", 5500.0, 900.0),
        ("2026-10-14T12:30:00Z", 6500.0, 1200.0),
    ] {
        c.module_readings(
            MODULE,
            vec![
                reading("mains", "energy_meter", "imported", Data::Number(m), t),
                reading("plug", "energy_meter", "imported", Data::Number(p), t),
            ],
        );
    }
    c.flush(true).await;
    let a = energy_of(c, &sa, "period=day&at=2026-10-14T13:00:00Z&compare=previous").await;
    fits_the_contract(&a);
    assert!(
        close(wh(&a["grid"], "drawn_wh"), 1000.0) && close(wh(&a["rest"], "wh"), 700.0),
        "{a}"
    );
    assert!(a["rest"].get("reason").is_none(), "{a}");
    let b = &a["compare"];
    assert_eq!(b["grid"]["parts"][0]["device"], mains.as_str(), "{b}");
    assert!(
        close(wh(&b["grid"], "drawn_wh"), 500.0) && close(wh(b, "measured_wh"), 500.0),
        "{b}"
    );
    assert!(close(wh(&b["home"], "wh"), 500.0), "{b}");
    assert!(close(wh(&b["rest"], "wh"), -300.0), "{b}");
    assert_eq!(b["rest"]["reason"], "meters_disagree", "{b}");
    assert!(
        close(wh(&b["rest"], "cost"), 0.125 - 0.2) && close(wh(b, "energy_cost"), 0.125),
        "{b}"
    );
    assert_eq!(b["parts"][0]["role"], "consumer", "{b}");
    let a = energy_of(c, &sa, "period=month&at=2026-10-14T13:00:00Z&group=month").await;
    fits_the_contract(&a);
    let m = &a["months"][0];
    assert!(
        close(wh(m, "drawn_wh"), 1500.0) && close(wh(m, "returned_wh"), 0.0),
        "{a}"
    );
}

/// `as_of` while today runs is now, and today meets yesterday at the same
/// local clock time, about a day before; for a day past it is the day's end.
#[tokio::test]
async fn as_of_is_now_while_the_period_runs_and_its_end_after() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.25, "EUR", None);
    let before = homesm_base::time::now_ms();
    let a = energy_of(c, &sa, "period=day&compare=previous").await;
    let after = homesm_base::time::now_ms();
    fits_the_contract(&a);
    let as_of = instant(&a, "as_of");
    assert!((before..=after).contains(&as_of), "{a}");
    let b = &a["compare"];
    assert_eq!(instant(b, "as_of"), instant(b, "cut"), "{b}");
    assert!(
        (as_of - instant(b, "cut") - DAY).abs() <= HOUR,
        "a day before by the clock: {a}"
    );
    let a = energy_of(c, &sa, "period=day&at=2026-10-13T13:00:00Z").await;
    assert_eq!(instant(&a, "as_of"), at("2026-10-13T23:00:00Z"), "{a}");
}

/// What is refused: a grouping or a comparison the contract does not name,
/// at its field. A compared period is never refused, nor given fewer hours,
/// for what the asked one is allowed: 401 local days, 49 hours. One device
/// compares as it is asked, with no fixed charges in either answer.
#[tokio::test]
async fn what_comparing_refuses_and_one_device_compared() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.25, "EUR", Some(0.5));
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["onoff", "power_measurement", "energy_meter"],
        )],
        true,
    );
    let plug = id_of(c, "plug");
    c.module_readings(MODULE, plug_readings(at("2026-10-13T09:00:00Z"), 30, 1000.0));
    c.flush(true).await;
    let refused = |q: &'static str| {
        let (c, sa) = (c.clone(), sa.clone());
        async move {
            let r = call(
                &c,
                As::Cookie(&sa),
                None,
                "GET",
                &format!("/energy?{q}"),
                None,
                &[],
            )
            .await;
            (r.status, r.json["error"]["field"].as_str().map(str::to_owned))
        }
    };
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(refused("group=week").await, (invalid, Some("/group".into())));
    assert_eq!(refused("compare=next").await, (invalid, Some("/compare".into())));
    assert_eq!(
        refused("period=fortnight").await,
        (invalid, Some("/period".into()))
    );
    // A chosen period of 400 local days is compared, whatever the
    // compared one spans: 1 October 2026 to 4 November 2027 (400 days and an
    // hour) with the as many hours before it, from 23:00 on 26 August 2025
    // (401 local days); 1 March 2028 to 4 April 2029 with the same dates a
    // year before, holding 29 February 2028 (401 days).
    for (q, days) in [
        (
            "from=2026-09-30T23:00:00Z&to=2027-11-05T00:00:00Z&compare=previous",
            401,
        ),
        (
            "from=2028-03-01T00:00:00Z&to=2029-04-04T23:00:00Z&compare=last_year",
            401,
        ),
        (
            "from=2028-03-01T00:00:00Z&to=2029-04-04T23:00:00Z&compare=previous",
            400,
        ),
    ] {
        // Asked once both have ended, so every day of each has begun.
        let a = asked_at(c, &amy, q, "2030-01-01T01:00:00Z").await;
        assert_eq!(a["compare"]["days"].as_array().map(Vec::len), Some(days), "{q}");
    }
    // 26 to 28 October 2026, 48 hours, has its hours, and the same dates
    // of 2025, 49 hours across the autumn change, have theirs.
    let a = energy_of(
        c,
        &sa,
        "from=2026-10-26T00:00:00Z&to=2026-10-28T00:00:00Z&compare=last_year",
    )
    .await;
    fits_the_contract(&a);
    assert_eq!(a["hours"].as_array().map(Vec::len), Some(48), "{a}");
    assert_eq!(a["compare"]["hours"].as_array().map(Vec::len), Some(49), "{a}");
    let a = energy_of(
        c,
        &sa,
        &format!("period=day&at=2026-10-14T13:00:00Z&device={plug}&compare=previous"),
    )
    .await;
    fits_the_contract(&a);
    let b = &a["compare"];
    assert!(
        close(wh(&a, "measured_wh"), 1600.0) && close(wh(b, "measured_wh"), 1400.0),
        "{a}"
    );
    assert!(
        a.get("fixed_cost").is_none() && b.get("fixed_cost").is_none(),
        "{a}"
    );
    assert_eq!(b["parts"][0]["device"], plug.as_str(), "{b}");
}
