//! Helpers over a stretch of time, through the API: a switch's time on
//! today and how often it came on; the median, mean and spread of a
//! number's readings over the last hour; their settings checked. And the
//! workday helper, with its timer for midnight.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::Data;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

async fn add(c: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "POST",
        "/devices/helpers",
        Some(body),
        &[],
    )
    .await
}

async fn command(c: &Arc<Core>, s: &str, device: &str, body: Json) {
    let r = call(
        c,
        As::Cookie(s),
        None,
        "POST",
        &format!("/devices/{device}/command"),
        Some(body),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
}

fn value(c: &Core, device: &str, cap: &str, v: &str) -> Data {
    lock(&c.model)
        .values
        .get(&(device.into(), "main".into(), cap.into(), v.into()))
        .map(|x| x.data.clone())
        .unwrap_or(Data::Null)
}

#[tokio::test]
async fn time_in_a_state_follows_its_switch() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = add(c, &s, json!({ "type": "toggle", "name": "Heater" })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let heater = r.json["id"].as_str().unwrap().to_owned();
    let input = json!([{ "device": heater, "part": "main", "capability": "onoff", "value": "on" }]);
    // Settings that do not fit are refused, each at its place.
    for (bad, at) in [
        (json!({ "states": ["true"] }), "/period"),
        (
            json!({ "states": ["true"], "period": "day", "duration": "PT1H" }),
            "/period",
        ),
        (json!({ "states": ["maybe"], "period": "day" }), "/states/0"),
        (json!({ "states": ["true"], "duration": "P40D" }), "/duration"),
    ] {
        let mut body = json!({ "type": "state_time", "name": "Heater today", "inputs": input });
        for (k, v) in bad.as_object().unwrap() {
            body[k] = v.clone();
        }
        let r = add(c, &s, body).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        assert_eq!(r.json["error"]["field"], at, "{}", r.json);
    }
    let r = add(
        c,
        &s,
        json!({ "type": "state_time", "name": "Heater today", "inputs": input, "states": ["true"], "period": "day" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["parts"][0]["capabilities"][0]["capability"], "state_time");
    let today = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(value(c, &today, "state_time", "count"), Data::Number(0.0));
    assert_eq!(value(c, &today, "state_time", "time"), Data::Number(0.0));
    for _ in 0..2 {
        command(
            c,
            &s,
            &heater,
            json!({ "part": "main", "capability": "onoff", "command": "turn_on" }),
        )
        .await;
        command(
            c,
            &s,
            &heater,
            json!({ "part": "main", "capability": "onoff", "command": "turn_off" }),
        )
        .await;
    }
    assert_eq!(value(c, &today, "state_time", "count"), Data::Number(2.0));
    // On again: it counts, and the helper wakes at the next minute to grow.
    command(
        c,
        &s,
        &heater,
        json!({ "part": "main", "capability": "onoff", "command": "turn_on" }),
    )
    .await;
    assert_eq!(value(c, &today, "state_time", "count"), Data::Number(3.0));
    assert!(lock(&c.helpers).due.contains_key(&today));
    let share = value(c, &today, "state_time", "share").as_f64().unwrap();
    assert!((0.0..=100.0).contains(&share));
    // The same over the last 24 hours, made when the heater has been on: it
    // reads what history holds of it.
    let r = add(
        c,
        &s,
        json!({ "type": "state_time", "name": "Heater, a day", "inputs": input, "states": ["true"], "duration": "PT24H" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let last = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(value(c, &last, "state_time", "count"), Data::Number(3.0));
}

#[tokio::test]
async fn statistics_of_a_number_over_the_last_hour() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = add(
        c,
        &s,
        json!({ "type": "number", "name": "Level", "min": 0, "max": 100, "step": 1 }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let level = r.json["id"].as_str().unwrap().to_owned();
    let input = json!([{ "device": level, "part": "main", "capability": "number", "value": "value" }]);
    let r = add(
        c,
        &s,
        json!({ "type": "statistics", "name": "Middle level", "inputs": input, "statistic": "middle", "duration": "PT1H" }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/statistic", "{}", r.json);
    let r = add(
        c,
        &s,
        json!({ "type": "statistics", "name": "Middle level", "inputs": input, "statistic": "median", "duration": "PT1H" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let caps = &r.json["parts"][0]["capabilities"][0];
    assert_eq!(caps["capability"], "number", "{}", r.json);
    let median = r.json["id"].as_str().unwrap().to_owned();
    for x in [10, 50, 30, 30, 90] {
        // Readings a moment apart, so that each is one of its own.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        command(
            c,
            &s,
            &level,
            json!({ "part": "main", "capability": "number", "command": "set_value", "args": { "value": x } }),
        )
        .await;
    }
    // 0 (where it started), 10, 50, 30, 30, 90: the middle two are 30 and 30.
    assert_eq!(value(c, &median, "number", "value"), Data::Number(30.0));
    // Its settings change: it reads what history and the pending readings hold.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/devices/{median}/helper"),
        Some(json!({ "statistic": "max" })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(value(c, &median, "number", "value"), Data::Number(90.0));
    // A text has no statistics.
    let r = add(c, &s, json!({ "type": "text", "name": "Note" })).await;
    let note = r.json["id"].as_str().unwrap().to_owned();
    let r = add(
        c,
        &s,
        json!({ "type": "statistics", "name": "No", "statistic": "mean", "period": "day",
                "inputs": [{ "device": note, "part": "main", "capability": "text", "value": "text" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}

#[tokio::test]
async fn a_workday_helper_says_whether_today_is_one() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = add(
        c,
        &s,
        json!({ "type": "workday", "name": "Workday", "country": "AT", "region": "BY" }),
    )
    .await;
    assert_eq!(r.json["error"]["field"], "/region", "{}", r.json);
    let r = add(
        c,
        &s,
        json!({ "type": "workday", "name": "Workday", "country": "AT",
                "workdays": ["mon", "tue", "wed", "thu", "fri"], "days_off": ["2026-12-31"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["parts"][0]["capabilities"][0]["capability"], "workday");
    let id = r.json["id"].as_str().unwrap().to_owned();
    assert!(matches!(value(c, &id, "workday", "today"), Data::Bool(_)));
    assert!(matches!(value(c, &id, "workday", "next_holiday"), Data::Text(t) if !t.is_empty()));
    // It wakes at the home's next midnight.
    let next = lock(&c.helpers).due.get(&id).copied().unwrap();
    let tz = c.device_time_zone(&id);
    assert_eq!(
        next,
        tz.at_day_time(tz.local_day(homesm_base::time::now_ms()) + 1, 0)
    );
}
