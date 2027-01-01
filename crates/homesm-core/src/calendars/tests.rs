//! Calendars kept in HomeSM, through the API: one added, events made and
//! changed, a repeating one with an occurrence left out, the values of
//! now, an event that starts while the test waits, a file brought in and
//! written out.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::Data;
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

async fn req(
    c: &Arc<Core>,
    s: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> crate::api::tests::Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn value(c: &Core, id: &str, v: &str) -> Data {
    lock(&c.model)
        .values
        .get(&(id.into(), "main".into(), "calendar".into(), v.into()))
        .map(|x| x.data.clone())
        .unwrap_or(Data::Null)
}

#[tokio::test]
async fn a_calendar_kept_in_homesm() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = req(c, &s, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(lock(&c.model).devices[&id].kind, "calendar");
    let now = now_ms();
    // Now, for an hour.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Piano lesson", "starts": format_rfc3339(now - MINUTE), "ends": format_rfc3339(now + 60 * MINUTE) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let lesson = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(value(c, &id, "event"), Data::Text("Piano lesson".into()));
    // Bad events are refused at their place.
    for (body, at) in [
        (json!({ "starts": format_rfc3339(now) }), "/title"),
        (json!({ "title": "X", "starts": "soon" }), "/starts"),
        (
            json!({ "title": "X", "starts": format_rfc3339(now), "ends": format_rfc3339(now - 1000) }),
            "/ends",
        ),
        (
            json!({ "title": "X", "starts": format_rfc3339(now), "repeat": "FREQ=SOMETIMES" }),
            "/repeat",
        ),
    ] {
        let r = req(c, &s, "POST", &format!("/calendars/{id}/events"), Some(body)).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        assert_eq!(r.json["error"]["field"], at, "{}", r.json);
    }
    // A weekly event of a whole day, with its second week left out.
    let today = c.device_time_zone(&id).local_day(now);
    let date = |d: i64| {
        let (y, m, dd) = homesm_base::time::civil_from_days(d);
        format!("{y:04}-{m:02}-{dd:02}")
    };
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Bins out", "all_day": true, "starts": date(today + 1), "repeat": "FREQ=WEEKLY", "except": [date(today + 8)] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["ends"], date(today + 1));
    let from = format_rfc3339(now);
    let to = format_rfc3339(now + 30 * 24 * 60 * MINUTE);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from={from}&to={to}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let bins = r.json["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["title"] == "Bins out")
        .count();
    assert_eq!(bins, 4, "{}", r.json);
    // The lesson moved to start in a moment: it starts while we wait.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{lesson}"),
        Some(json!({ "starts": format_rfc3339(now_ms() + 1500) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(value(c, &id, "next_event"), Data::Text("Piano lesson".into()));
    let mut events = c.bus.subscribe();
    let mut started = false;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        while let Ok(x) = events.try_recv() {
            let d = x.data.to_string();
            if d.contains("started") && d.contains("Piano lesson") {
                started = true;
            }
        }
        if started {
            break;
        }
    }
    assert!(started, "the event started");
    assert_eq!(value(c, &id, "event"), Data::Text("Piano lesson".into()));
    // Written out, and brought into a second calendar.
    let r = req(c, &s, "GET", &format!("/calendars/{id}/calendar.ics"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let ics = r.text.clone();
    assert!(ics.contains("SUMMARY:Bins out\r\n"), "{ics}");
    assert!(ics.contains("RRULE:FREQ=WEEKLY\r\n"));
    let r = req(c, &s, "POST", "/calendars", Some(json!({ "name": "Copy" }))).await;
    let copy = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{copy}/import"),
        Some(json!({ "ics": ics })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["added"], 2);
    let r = req(c, &s, "GET", &format!("/calendars/{copy}"), None).await;
    assert_eq!(r.json["items"].as_array().unwrap().len(), 2, "{}", r.json);
    assert!(
        r.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["except"] == json!([date(today + 8)])),
        "{}",
        r.json
    );
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{copy}/import"),
        Some(json!({ "ics": "not a calendar" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    // Removed: its events go with it.
    let r = req(c, &s, "DELETE", &format!("/calendars/{id}/events/{lesson}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    c.forget_device(&copy);
    assert!(!lock(&c.calendars).cals.contains_key(&copy));
}

/// A calendar kept in HomeSM of an administrator's, with its session.
async fn one_calendar(name: &str) -> (crate::api::tests::Home, String, String) {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let r = req(&h.core, &s, "POST", "/calendars", Some(json!({ "name": name }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    (h, s, id)
}

fn ics(events: &[&str]) -> String {
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
    for l in events {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

fn starts(r: &crate::api::tests::Answer) -> Vec<String> {
    r.json["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["starts"].as_str().unwrap().to_owned())
        .collect()
}

fn cause_rule(run: Option<&str>) -> homesm_base::Cause {
    homesm_base::Cause {
        by: homesm_base::CauseBy::Rule,
        id: Some("bins_gone".into()),
        parent: run.map(str::to_owned),
    }
}

#[tokio::test]
async fn an_import_from_another_zone_keeps_its_hour_in_the_weeks_the_summer_times_differ() {
    // A weekly 09:00 in New York, brought into a home in London. In 2027
    // the US moves its clocks on 14 March, Europe on 28 March: in the two
    // weeks between, the event is at 13:00 in London, else at 14:00.
    let (h, s, id) = one_calendar("Work").await;
    let c = &h.core;
    let file = ics(&[
        "BEGIN:VEVENT",
        "UID:standup@example.org",
        "SUMMARY:Stand-up",
        "DTSTART;TZID=America/New_York:20270201T090000",
        "DTEND;TZID=America/New_York:20270201T093000",
        "RRULE:FREQ=WEEKLY;BYDAY=MO",
        "END:VEVENT",
    ]);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/import"),
        Some(json!({ "ics": file })),
    )
    .await;
    assert_eq!(r.json, json!({ "added": 1, "left_out": 0, "kept": 0 }));
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/events/standup@example.org"),
        None,
    )
    .await;
    assert_eq!(r.json["zone"], "America/New_York", "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2027-03-01T00:00:00Z&to=2027-04-06T00:00:00Z"),
        None,
    )
    .await;
    assert_eq!(
        starts(&r),
        [
            "2027-03-01T14:00:00.000Z",
            "2027-03-08T14:00:00.000Z",
            "2027-03-15T13:00:00.000Z",
            "2027-03-22T13:00:00.000Z",
            "2027-03-29T13:00:00.000Z",
            "2027-04-05T13:00:00.000Z"
        ],
        "{}",
        r.json
    );
    let ny = homesm_base::tz::TimeZone::named("America/New_York").unwrap();
    for t in starts(&r) {
        assert_eq!(
            ny.civil(homesm_base::time::parse_rfc3339(&t).unwrap()).hour,
            9,
            "{t}"
        );
    }
    // Written out in its own zone, with that zone's VTIMEZONE.
    let r = req(c, &s, "GET", &format!("/calendars/{id}/calendar.ics"), None).await;
    assert!(r.text.contains("TZID:America/New_York\r\n"), "{}", r.text);
    assert!(
        r.text
            .contains("DTSTART;TZID=America/New_York:20270201T090000\r\n"),
        "{}",
        r.text
    );
}

#[tokio::test]
async fn a_changed_occurrence_stays_with_its_series_and_is_written_out_again() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let file = ics(&[
        "BEGIN:VEVENT",
        "UID:swim@example.org",
        "SUMMARY:Swimming",
        "LOCATION:Pool",
        "DTSTART;TZID=Europe/London:20270104T170000",
        "DTEND;TZID=Europe/London:20270104T180000",
        "RRULE:FREQ=WEEKLY;COUNT=6",
        "CATEGORIES:sport,kids",
        "CLASS:CONFIDENTIAL",
        "TRANSP:OPAQUE",
        "SEQUENCE:2",
        "BEGIN:VALARM",
        "ACTION:DISPLAY",
        "TRIGGER:-PT30M",
        "END:VALARM",
        "ATTENDEE;CN=Coach:mailto:coach@example.org",
        "END:VEVENT",
        "BEGIN:VEVENT",
        "UID:swim@example.org",
        "RECURRENCE-ID;TZID=Europe/London:20270118T170000",
        "SUMMARY:Swimming (gala)",
        "DTSTART;TZID=Europe/London:20270118T150000",
        "DTEND;TZID=Europe/London:20270118T190000",
        "END:VEVENT",
    ]);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/import"),
        Some(json!({ "ics": file })),
    )
    .await;
    // One event: the changed occurrence is its series'.
    assert_eq!(
        r.json,
        json!({ "added": 1, "left_out": 0, "kept": 0 }),
        "{}",
        r.json
    );
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/events/swim@example.org"),
        None,
    )
    .await;
    let e = &r.json;
    assert_eq!(e["overrides"].as_array().unwrap().len(), 1, "{e}");
    assert_eq!(
        e["overrides"][0]["occurrence"], "swim@example.org~20270118T170000Z",
        "{e}"
    );
    assert_eq!(e["overrides"][0]["title"], "Swimming (gala)", "{e}");
    assert_eq!(e["place"], "Pool");
    assert_eq!(e["tags"], json!(["sport", "kids"]));
    assert_eq!(e["private"], true);
    assert_eq!(e["reminders"], json!([30]));
    assert_eq!(e["meeting"], true);
    assert_eq!(e["sequence"], 2);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2027-01-01T01:00:00Z&to=2027-03-01T01:00:00Z"),
        None,
    )
    .await;
    let list = r.json["occurrences"].as_array().unwrap();
    assert_eq!(list.len(), 6, "{}", r.json);
    assert_eq!(list[2]["starts"], "2027-01-18T15:00:00.000Z");
    assert_eq!(list[2]["title"], "Swimming (gala)");
    assert_eq!(list[2]["occurrence"], "swim@example.org~20270118T170000Z");
    // Written out with the changed occurrence as its own VEVENT, and read in
    // again as one event.
    let r = req(c, &s, "GET", &format!("/calendars/{id}/calendar.ics"), None).await;
    let out = r.text.clone();
    assert!(
        out.contains("RECURRENCE-ID;TZID=Europe/London:20270118T170000\r\n"),
        "{out}"
    );
    assert!(
        out.contains("DTSTART;TZID=Europe/London:20270118T150000\r\n"),
        "{out}"
    );
    assert!(
        out.contains("CATEGORIES:sport,kids\r\n") && out.contains("TRIGGER:-PT30M"),
        "{out}"
    );
    let r = req(c, &s, "POST", "/calendars", Some(json!({ "name": "Copy" }))).await;
    let copy = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{copy}/import"),
        Some(json!({ "ics": out })),
    )
    .await;
    assert_eq!(
        r.json,
        json!({ "added": 1, "left_out": 0, "kept": 0 }),
        "{}",
        r.json
    );
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{copy}/events/swim@example.org"),
        None,
    )
    .await;
    assert_eq!(r.json["overrides"][0]["title"], "Swimming (gala)", "{}", r.json);
    // One occurrence changed through the API joins it; this and following
    // starts a new series.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/swim@example.org?occurrence=swim@example.org~20270125T170000Z&scope=this"),
        Some(json!({ "title": "Swimming, late", "starts": "2027-01-25T18:00:00Z", "ends": "2027-01-25T19:00:00Z" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["overrides"].as_array().unwrap().len(), 2, "{}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/swim@example.org?occurrence=swim@example.org~20270201T170000Z&scope=following"),
        Some(json!({ "place": "New pool" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["place"], "New pool");
    assert_eq!(r.json["repeat"], "FREQ=WEEKLY;COUNT=2", "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/events/swim@example.org"),
        None,
    )
    .await;
    assert!(
        r.json["repeat"]
            .as_str()
            .unwrap()
            .contains("UNTIL=20270201T165959Z"),
        "{}",
        r.json
    );
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2027-01-01T01:00:00Z&to=2027-03-01T01:00:00Z"),
        None,
    )
    .await;
    assert_eq!(r.json["occurrences"].as_array().unwrap().len(), 6, "{}", r.json);
}

#[tokio::test]
async fn holiday_aware_repeats_are_written_out_as_exdates() {
    // A home in Austria (its time zone): Christmas and 26 December are
    // days off there.
    let (h, s, id) = one_calendar("Chores").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/Vienna").unwrap();
    let tz = c.home_time_zone("p_home");
    let today = tz.local_day(now_ms());
    let (y, _, _) = homesm_base::time::civil_from_days(today);
    let mut christmas = homesm_base::time::days_from_civil(y, 12, 25);
    if christmas < today {
        christmas = homesm_base::time::days_from_civil(y + 1, 12, 25);
    }
    let (cy, _, _) = homesm_base::time::civil_from_days(christmas);
    let start = tz.at_day_time(today, 8 * 3600);
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({
            "title": "Bins out", "starts": format_rfc3339(start), "ends": format_rfc3339(start + 15 * MINUTE),
            "repeat": "FREQ=DAILY", "repeat_skip": "skip_public_holidays",
        })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["repeat_skip"], "skip_public_holidays");
    let r = req(c, &s, "GET", &format!("/calendars/{id}/calendar.ics"), None).await;
    let ex = format!("EXDATE;TZID=Europe/Vienna:{cy:04}1225T080000\r\n");
    let ex2 = format!("EXDATE;TZID=Europe/Vienna:{cy:04}1226T080000\r\n");
    assert!(r.text.contains(&ex) && r.text.contains(&ex2), "{}", r.text);
    // A day that is no holiday is not left out.
    assert!(!r.text.contains(&format!("{cy:04}1227T080000")), "{}", r.text);
    // The occurrences leave them out too.
    let from = tz.at_day_time(christmas - 1, 0);
    let r = req(
        c,
        &s,
        "GET",
        &format!(
            "/calendars/{id}/occurrences?from={}&to={}",
            format_rfc3339(from),
            format_rfc3339(from + 4 * 86_400_000)
        ),
        None,
    )
    .await;
    let days: Vec<i64> = starts(&r)
        .iter()
        .map(|t| tz.local_day(homesm_base::time::parse_rfc3339(t).unwrap()))
        .collect();
    assert_eq!(days, [christmas - 1, christmas + 2], "{}", r.json);
}

#[tokio::test]
async fn a_rule_removes_an_event_by_its_title_as_before() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let now = now_ms();
    for (title, at) in [("Bins", now + 60 * MINUTE), ("Dentist", now + 90 * MINUTE)] {
        let r = req(
            c,
            &s,
            "POST",
            &format!("/calendars/{id}/events"),
            Some(json!({ "title": title, "starts": format_rfc3339(at), "ends": format_rfc3339(at + 30 * MINUTE) })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let rule = json!({
        "format": 1, "type": "rule", "id": "bins_gone", "name": "Bins gone", "enabled": true,
        "when": [{ "id": "night", "kind": "time", "at": "03:00" }],
        "then": [{ "id": "rm", "do": "command", "target": { "device": id, "part": "main" },
                   "capability": "calendar", "command": "remove_event", "args": { "title": { "text": "bins" } } }],
    });
    let r = req(c, &s, "POST", "/automation/rules", Some(rule)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(c, &s, "POST", "/automation/rules/bins_gone/run", None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let mut left = Vec::new();
    for _ in 0..200 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
        left = r.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["title"].as_str().unwrap().to_owned())
            .collect();
        if left.len() == 1 {
            break;
        }
    }
    // The title matched as before, ignoring case; the other event stays.
    assert_eq!(left, ["Dentist"]);
    // With event, the title is ignored.
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    let dentist = r.json["items"][0]["id"].as_str().unwrap().to_owned();
    let who = crate::commands::Who::home("p_home");
    let out = crate::commands::command(
        c,
        &who,
        &id,
        "main",
        "calendar",
        "remove_event",
        &serde_json::from_value(json!({ "title": "", "event": dentist })).unwrap(),
        5_000,
        cause_rule(None),
        None,
    )
    .await
    .unwrap();
    assert_eq!(out["evidence"], "the event was removed", "{out}");
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    assert_eq!(r.json["items"], json!([]));
    // A rule's add records its origin; add_event keeps its duration.
    let out = crate::commands::command(
        c,
        &who,
        &id,
        "main",
        "calendar",
        "add_event",
        &serde_json::from_value(
            json!({ "title": "Recycling", "starts": format_rfc3339(now + 3_600_000), "duration": "PT45M", "tags": "bins,green" }),
        )
        .unwrap(),
        5_000,
        cause_rule(Some("op_run_1")),
        None,
    )
    .await
    .unwrap();
    assert_eq!(out["state"], "confirmed", "{out}");
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    let e = &r.json["items"][0];
    assert_eq!(
        e["origin"],
        json!({ "rule": "bins_gone", "run": "op_run_1" }),
        "{e}"
    );
    assert_eq!(e["tags"], json!(["bins", "green"]));
    let len = homesm_base::time::parse_rfc3339(e["ends"].as_str().unwrap()).unwrap()
        - homesm_base::time::parse_rfc3339(e["starts"].as_str().unwrap()).unwrap();
    assert_eq!(len, 45 * MINUTE);
    // Find or add: a second add with unique is the same event.
    let again = crate::commands::command(
        c,
        &who,
        &id,
        "main",
        "calendar",
        "add_event",
        &serde_json::from_value(
            json!({ "title": "recycling", "starts": format_rfc3339(now + 3_600_000), "unique": true }),
        )
        .unwrap(),
        5_000,
        cause_rule(None),
        None,
    )
    .await
    .unwrap();
    assert_eq!(again["evidence"], "the event was there already", "{again}");
}

#[tokio::test]
async fn the_store_tells_what_changed_in_it_with_its_cause() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let mut rx = c.bus.subscribe();
    let now = now_ms();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Piano", "starts": format_rfc3339(now + 3_600_000), "ends": format_rfc3339(now + 7_200_000) })),
    )
    .await;
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{ev}"),
        Some(json!({ "title": "Piano lesson", "place": "Music school" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "DELETE", &format!("/calendars/{id}/events/{ev}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut seen: Vec<(String, Json)> = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let crate::events::Topic::Activity { .. } = e.topic
            && e.data["what"] == "event"
        {
            seen.push((
                e.data["value"].as_str().unwrap_or_default().to_owned(),
                e.data.clone(),
            ));
        }
    }
    let kinds: Vec<&str> = seen.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(kinds, ["added", "changed", "removed"], "{seen:?}");
    let changed = &seen[1].1;
    assert_eq!(changed["data"]["changed"], "title,place", "{changed}");
    assert_eq!(changed["data"]["event"], ev.as_str());
    // Each activity entry names the person who made the change, beside the
    // calendar, not the calendar as its cause.
    let amy = lock(&c.model).people.keys().next().cloned().unwrap();
    for (k, e) in &seen {
        assert_eq!(e["device"], id.as_str(), "{k}: {e}");
        assert_eq!(e["cause"]["by"], "person", "{k}: {e}");
        assert_eq!(e["cause"]["id"], amy.as_str(), "{k}: {e}");
    }
}

/// The tombstones a calendar keeps of an event.
async fn tombstones(c: &Arc<Core>, id: &str, ev: &str) -> i64 {
    let (id, ev) = (id.to_owned(), ev.to_owned());
    c.db.call(move |dbs| {
        dbs.home
            .query_row(
                "SELECT count(*) FROM calendar_tombstone WHERE calendar = ?1 AND id = ?2",
                rusqlite::params![id, ev],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_removed_event_comes_back_with_its_uid_by_its_undo() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let mut rx = c.bus.subscribe();
    let now = now_ms() / MINUTE * MINUTE;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Dentist", "starts": format_rfc3339(now + 60 * MINUTE), "ends": format_rfc3339(now + 90 * MINUTE),
                     "notes": "Bring the card", "tags": ["health"], "place": "Clinic", "reminders": [30] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let path = format!("/calendars/{id}/events/{ev}");
    let r = req(c, &s, "DELETE", &path, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    assert!(undo.starts_with("un_"), "{}", r.json);
    assert_eq!(req(c, &s, "GET", &path, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(tombstones(c, &id, &ev).await, 1);
    // Undone: the same event, its UID, notes, tags, place and reminders,
    // and no tombstone left for phones.
    let back = format!("/calendars/{id}/undo");
    let r = req(c, &s, "POST", &back, Some(json!({ "undo": undo }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["id"], ev.as_str(), "{}", r.json);
    assert_eq!(r.json["uid"], ev.as_str(), "{}", r.json);
    assert_eq!(r.json["notes"], "Bring the card");
    assert_eq!(r.json["tags"], json!(["health"]));
    assert_eq!(r.json["reminders"], json!([30]));
    assert_eq!(tombstones(c, &id, &ev).await, 0);
    assert_eq!(value(c, &id, "next_event"), Data::Text("Dentist".into()));
    // Taken once.
    let r = req(c, &s, "POST", &back, Some(json!({ "undo": undo }))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    // An occurrence left out of a weekly event comes back; one whose event
    // changed since does not.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Swimming", "starts": "2027-01-04T17:00:00+00:00", "ends": "2027-01-04T18:00:00+00:00",
                     "repeat": "FREQ=WEEKLY;COUNT=6" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let wk = r.json["id"].as_str().unwrap().to_owned();
    let wpath = format!("/calendars/{id}/events/{wk}");
    let one = format!("{wpath}?occurrence={wk}~20270111T170000Z&scope=this");
    let r = req(c, &s, "DELETE", &one, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    let r = req(c, &s, "GET", &wpath, None).await;
    assert_eq!(r.json["except"].as_array().map(Vec::len), Some(1), "{}", r.json);
    let r = req(c, &s, "POST", &back, Some(json!({ "undo": undo }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("except").is_none(), "{}", r.json);
    let r = req(c, &s, "DELETE", &one, None).await;
    let undo = r.json["undo"].as_str().unwrap().to_owned();
    req(
        c,
        &s,
        "PATCH",
        &wpath,
        Some(json!({ "title": "Swimming lesson" })),
    )
    .await;
    let r = req(c, &s, "POST", &back, Some(json!({ "undo": undo }))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.json["error"]["code"], "changed_since", "{}", r.json);
    // The store said each change, the undone removal as the event added again.
    let mut kinds: Vec<String> = Vec::new();
    while let Ok(e) = rx.try_recv() {
        if let crate::events::Topic::Activity { .. } = e.topic
            && e.data["what"] == "event"
            && e.data["data"]["event"] == ev.as_str()
        {
            kinds.push(e.data["value"].as_str().unwrap_or_default().to_owned());
        }
    }
    assert_eq!(kinds, ["added", "removed", "added"]);
}

/// The id of the newest change of this kind.
async fn latest(c: &Arc<Core>, s: &str, what: &str) -> String {
    let r = req(c, s, "GET", "/changes", None).await;
    r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["what"] == what)
        .and_then(|x| x["id"].as_str().map(str::to_owned))
        .unwrap()
}

#[tokio::test]
async fn a_calendars_settings_and_the_homes_are_undone_like_any_change() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "colour": "teal", "soon": 10, "levels": { "others": "titles" }, "mark": "days_off" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["colour"], "teal");
    let change = latest(c, &s, "calendar.changed").await;
    let r = req(c, &s, "POST", &format!("/changes/{change}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    assert_ne!(r.json["colour"], "teal", "{}", r.json);
    assert_eq!(r.json["soon"], 30, "{}", r.json);
    let kept = crate::calendars::snap_settings(c, &id).await.unwrap();
    assert!(kept.get("levels").is_none(), "{kept}");
    assert!(kept.get("colour").is_none(), "{kept}");
    assert_eq!(kept["mark"], "none");
    // Undoing the undo makes the change again.
    let again = latest(c, &s, "calendar.changed").await;
    let r = req(c, &s, "POST", &format!("/changes/{again}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    assert_eq!(r.json["colour"], "teal", "{}", r.json);
    // The home's personal level.
    let r = req(
        c,
        &s,
        "PATCH",
        "/calendar/settings",
        Some(json!({ "personal_level": "titles" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let change = latest(c, &s, "calendar_settings.changed").await;
    let r = req(c, &s, "POST", &format!("/changes/{change}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/settings", None).await;
    assert_eq!(r.json["personal_level"], "busy", "{}", r.json);
}

/// A time item's `can` follows the request's own rights: a token that may
/// only see the home is offered no change, whatever its person may do.
#[tokio::test]
async fn an_items_can_follows_a_tokens_narrower_rights() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Dentist", "starts": "2026-11-26T10:00:00+00:00", "ends": "2026-11-26T11:00:00+00:00" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let range = "/calendar/items?from=2026-11-26T00:00:00%2B01:00&to=2026-11-27T00:00:00%2B01:00";
    let r = req(c, &s, "GET", range, None).await;
    assert_eq!(
        r.json["items"][0]["can"],
        json!(["edit", "move", "remove"]),
        "{}",
        r.json
    );
    let amy = lock(&c.model).people.keys().next().cloned().unwrap();
    let tool = crate::api::tests::token(
        c,
        &amy,
        "tool",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    );
    let r = call(c, As::Bearer(&tool), None, "GET", range, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["items"][0]["can"], json!([]), "{}", r.json);
}

/// The tab's "Link a calendar" while the calendars' module is stopped: the
/// core lists its conversation and starts the module for it.
#[tokio::test]
async fn linking_is_offered_while_calsync_is_stopped() {
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    let r = req(c, &s, "GET", "/modules", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let list = r.json.as_array().unwrap();
    let m = list.iter().find(|m| m["id"] == "calsync").unwrap();
    assert_eq!(m["state"], "stopped", "{m}");
    assert_eq!(m["setup"], json!(["link_calendar"]), "{m}");
    assert_eq!(m["setup_flows"][0]["purpose"], "add", "{m}");
}

/// "Link a calendar" on a machine too busy to start the calendars' module
/// at once (an SMHUB making 600 events: its first link was refused): the
/// module's start takes 16 s, each of its steps within the host's own
/// deadlines, and the person gets the conversation's first step, not a
/// refusal.
#[tokio::test]
async fn linking_waits_for_a_slow_start_of_calsync() {
    use futures_util::{SinkExt, StreamExt};
    use homesm_protocol::{Incoming, method, rpc, transport};
    use tokio_tungstenite::tungstenite::Message;

    let h = crate::api::tests::home_with(vec![super::SYNC_MODULE.into()]).await;
    let c = &h.core;
    let endpoint = transport::endpoint_for(&c.cfg.runtime_dir, super::SYNC_MODULE);
    let mut listener = transport::Listener::bind(&endpoint).unwrap();
    // The module answers `hello` and its inventory 8 s late each: 16 s in
    // all, past the 15 s the core waited before.
    tokio::spawn(async move {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = transport::ws_server(stream).await.unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let cursor = json!({"session": "s1", "seq": 1});
            let result = match method.as_str() {
                method::HELLO => {
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                    json!({"protocol": 1, "module": {"id": "calsync", "name": "Calendars", "version": "1",
                        "offers": ["setup", "calendar"],
                        "setup": [{"id": "link_calendar", "title": "Link a calendar", "purpose": "add"}]}})
                }
                method::INVENTORY_SNAPSHOT => {
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                    json!({"cursor": cursor, "devices": []})
                }
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                method::SETUP_START => json!({"flow_id": "f_slow", "step": {"kind": "choice",
                    "title": "Link a calendar", "choices": [{"id": "caldav", "title": "Another calendar server (CalDAV)"}]}}),
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
        }
    });
    let amy = person(c, "amy", crate::model::Rights::administrator()).await;
    let s = session(c, &amy);
    let started = std::time::Instant::now();
    let r = req(
        c,
        &s,
        "POST",
        "/modules/calsync/setup",
        Some(json!({ "flow": "link_calendar" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (r.json["flow_id"].as_str(), r.json["step"]["kind"].as_str()),
        (Some("f_slow"), Some("choice")),
        "{}",
        r.json
    );
    assert!(started.elapsed() >= std::time::Duration::from_secs(16));
    assert!(c.host.is_running(super::SYNC_MODULE));
}

/// An event of whole days is on its own days in the home's zone, east of
/// UTC too: its midnight there is the evening before in UTC.
#[tokio::test]
async fn an_all_day_item_keeps_its_days_east_of_utc() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Grandma visits", "all_day": true, "starts": "2026-11-28", "ends": "2026-11-29" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        "/calendar/items?from=2026-11-27T00:00:00%2B01:00&to=2026-12-01T00:00:00%2B01:00",
        None,
    )
    .await;
    let it = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["title"] == "Grandma visits")
        .cloned()
        .unwrap();
    assert_eq!(
        (it["starts"].as_str(), it["ends"].as_str()),
        (Some("2026-11-28"), Some("2026-11-29")),
        "{it}"
    );
}

/// The holiday areas the tab shows: the home's are set and undone like any
/// change; the first choice, over the time zone's country, keeps none.
#[tokio::test]
async fn the_homes_holiday_areas_are_set_and_undone() {
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    let put = |areas: Json| {
        req(
            c,
            &s,
            "PUT",
            "/holidays/settings/home",
            Some(json!({ "areas": areas })),
        )
    };
    let r = put(json!(["DE-MV"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = put(json!(["DE-MV", "DE-BE"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let change = latest(c, &s, "holidays.changed").await;
    let r = req(c, &s, "GET", &format!("/changes/{change}"), None).await;
    assert_eq!(r.json["undo"], "possible", "{}", r.json);
    assert_eq!(r.json["before"]["areas"], json!(["DE-MV"]), "{}", r.json);
    let r = req(c, &s, "POST", &format!("/changes/{change}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/holidays/settings", None).await;
    assert_eq!(r.json["home"]["areas"], json!(["DE-MV"]), "{}", r.json);
    // The first choice is listed, and not undone.
    let r = req(c, &s, "GET", "/changes", None).await;
    let first = r.json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|x| x["what"] == "holidays.changed")
        .cloned()
        .unwrap();
    assert_ne!(first["undo"], "possible", "{first}");
}

#[tokio::test]
async fn a_synced_calendar_fills_the_index_and_the_core_makes_its_values() {
    use homesm_protocol as proto;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(
        super::SYNC_MODULE,
        vec![
            proto::Device::new(
                "g1".to_owned(),
                vec![proto::Identifier::new("vendor", "calendar:g1")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("calendar").with_features(&["track"])],
                )],
            )
            .kind("calendar")
            .suggested_name(Some("School")),
        ],
        false,
    );
    let id = lock(&c.model)
        .device_id_for(super::SYNC_MODULE, "g1")
        .cloned()
        .unwrap();
    super::known(c, &id).await;
    super::adopt(c, &id).await;
    let now = now_ms();
    let occ = proto::CalendarOccurrence::new("e1", "e1", now - MINUTE, now + 60 * MINUTE)
        .title("Sports day".to_owned())
        .uid("e1@school".to_owned());
    let set = proto::CalendarHorizon::new("g1", 1, now - 86_400_000, now + 37 * 86_400_000)
        .full(true)
        .upsert(vec![occ]);
    super::on_horizon(c, super::SYNC_MODULE, set);
    // The core makes its values from the index, under the calendar's own module.
    assert_eq!(value(c, &id, "event"), Data::Text("Sports day".into()));
    let r = req(
        c,
        &s,
        "GET",
        &format!(
            "/calendar/items?from={}&to={}",
            format_rfc3339(now - 60 * MINUTE),
            format_rfc3339(now + 120 * MINUTE)
        ),
        None,
    )
    .await;
    let items = r.json["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|i| i["calendar"] == id.as_str() && i["title"] == "Sports day"),
        "{}",
        r.json
    );
    // A change by id, then one with a version skipped (read again, here with
    // no module to ask, so the index keeps what it has).
    let gone = proto::CalendarHorizon::new("g1", 2, now, now).remove(vec!["e1".into()]);
    super::on_horizon(c, super::SYNC_MODULE, gone);
    assert_eq!(value(c, &id, "event"), Data::Null);
    // How it stands with its account.
    let st = proto::CalendarState::new(
        "g1",
        proto::SyncState::TooLarge,
        proto::CalendarAccountState::new("acc1", "google", proto::AccountWrite::NotGranted).own(true),
    )
    .objects(Some(5_000))
    .left_out(Some(12))
    .synced_at(Some(now));
    super::on_state(c, super::SYNC_MODULE, st);
    let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
    assert_eq!(r.json["source"], "google", "{}", r.json);
    assert_eq!(r.json["state"], "too_large");
    assert_eq!(r.json["left_out"], 12);
    assert_eq!(r.json["account"]["write"], "not_granted");
    assert_eq!(r.json["events"], 5_000);
    // Its events are written by its module, once the account allows it:
    // refused before anything is sent while it does not.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "x", "starts": format_rfc3339(now) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.json["error"]["code"], "account_write_needed");
}

/// An occurrence named for a synced event is refused unless it is one of
/// that event's, in the one form occurrence ids have: a key with a
/// character of more than one byte, or another event's occurrence, never
/// reaches the module (whose byte slices it once could have broken).
#[tokio::test]
async fn a_synced_occurrence_of_another_shape_is_refused() {
    use homesm_protocol as proto;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(
        super::SYNC_MODULE,
        vec![
            proto::Device::new(
                "g1".to_owned(),
                vec![proto::Identifier::new("vendor", "calsync:g1")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("calendar").with_features(&["write", "change", "track"])],
                )],
            )
            .kind("calendar")
            .suggested_name(Some("Choir")),
        ],
        false,
    );
    let id = lock(&c.model)
        .device_id_for(super::SYNC_MODULE, "g1")
        .cloned()
        .unwrap();
    super::known(c, &id).await;
    super::adopt(c, &id).await;
    let now = now_ms();
    let occ =
        proto::CalendarOccurrence::new("e1~20261201T180000Z", "e1", now + 60 * MINUTE, now + 120 * MINUTE)
            .title("Choir".to_owned())
            .repeats(true);
    let set = proto::CalendarHorizon::new("g1", 1, now - 86_400_000, now + 37 * 86_400_000)
        .full(true)
        .upsert(vec![occ]);
    super::on_horizon(c, super::SYNC_MODULE, set);
    let st = proto::CalendarState::new(
        "g1",
        proto::SyncState::Ok,
        proto::CalendarAccountState::new("acc1", "microsoft", proto::AccountWrite::Granted).own(true),
    )
    .synced_at(Some(now));
    super::on_state(c, super::SYNC_MODULE, st);
    for occurrence in [
        "e1~202%C3%A91234",
        "e1~2026120%C3%A9",
        "e2~20261201T180000Z",
        "e1~20261201T1700",
        "e1",
    ] {
        for (method, body) in [
            ("PATCH", Some(json!({ "title": "Choir, new time" }))),
            ("DELETE", None),
        ] {
            let r = req(
                c,
                &s,
                method,
                &format!("/calendars/{id}/events/e1?occurrence={occurrence}&scope=this"),
                body,
            )
            .await;
            if occurrence == "e1" {
                // The event's own id is an occurrence id of a single event:
                // it passes, and only the module that is not running stops it.
                assert_ne!(r.json["error"]["field"], "occurrence", "{occurrence}: {}", r.json);
            } else {
                assert_eq!(
                    r.status,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{method} {occurrence}: {}",
                    r.json
                );
                assert_eq!(
                    (
                        r.json["error"]["code"].as_str(),
                        r.json["error"]["field"].as_str()
                    ),
                    (Some("invalid"), Some("occurrence")),
                    "{}",
                    r.json
                );
            }
        }
    }
}

/// A calendar linked by Ben, who may not configure the home, is his (api.md,
/// "Synced calendars"): until its account says it owns it only Ben sees
/// it, then Amy (an administrator) and Carl see it at busy; its titles
/// reach the log as "(private event)"; it is among what leaves with him.
/// One Amy links as the home's is the home's; Ben may not link one so.
#[tokio::test]
async fn a_calendar_a_person_links_is_theirs() {
    use homesm_protocol as proto;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let member = Rights {
        home: Right::Control,
        ..Rights::default()
    };
    let ben = person(c, "ben", member.clone()).await;
    let carl = person(c, "carl", member).await;
    let (sa, sb, sc) = (session(c, &amy), session(c, &ben), session(c, &carl));
    // Ben may not link one as the home's.
    let r = req(
        c,
        &sb,
        "POST",
        "/modules/calsync/setup",
        Some(json!({ "flow": "link_calendar", "owner": "home" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    super::linking(c, "f_ben", crate::calendar::Owner::Person(ben.clone()), &ben);
    super::linking(c, "f_amy", crate::calendar::Owner::Home, &amy);
    let device = |mid: &str, flow: &str| {
        proto::Device::new(
            mid.to_owned(),
            vec![proto::Identifier::new("vendor", format!("calsync:{mid}"))],
            proto::Availability::Online,
            vec![proto::Part::new(
                "main",
                vec![proto::PartCapability::new("calendar").with_features(&["write", "change", "track"])],
            )],
        )
        .kind("calendar")
        .suggested_name(Some("Work"))
        .flow(Some(flow.to_owned()))
    };
    c.module_devices(
        super::SYNC_MODULE,
        vec![device("g_ben", "f_ben"), device("g_amy", "f_amy")],
        false,
    );
    let id_of = |mid: &str| {
        lock(&c.model)
            .device_id_for(super::SYNC_MODULE, mid)
            .cloned()
            .unwrap()
    };
    let (bens, amys) = (id_of("g_ben"), id_of("g_amy"));
    super::adopt(c, &bens).await;
    super::adopt(c, &amys).await;
    let now = now_ms();
    let occ = proto::CalendarOccurrence::new("e1", "e1", now - MINUTE, now + 60 * MINUTE)
        .title("Board meeting CANARY".to_owned());
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g_ben", 1, now - 86_400_000, now + 37 * 86_400_000)
            .full(true)
            .upsert(vec![occ]),
    );
    let level = |s: String, id: String| async move {
        let r = req(c, &s, "GET", &format!("/calendars/{id}"), None).await;
        (r.status, r.json["level"].clone(), r.json["owner"].clone())
    };
    // Before its state: Ben's alone.
    assert_eq!(level(sb.clone(), bens.clone()).await.1, "full");
    assert_eq!(level(sa.clone(), bens.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(level(sc.clone(), bens.clone()).await.0, StatusCode::NOT_FOUND);
    let state = |mid: &str, own: bool| {
        proto::CalendarState::new(
            mid,
            proto::SyncState::Ok,
            proto::CalendarAccountState::new("acc1", "google", proto::AccountWrite::NotGranted).own(own),
        )
        .synced_at(Some(now))
    };
    super::on_state(c, super::SYNC_MODULE, state("g_ben", true));
    super::on_state(c, super::SYNC_MODULE, state("g_amy", false));
    for _ in 0..100 {
        if level(sa.clone(), bens.clone()).await.0 == StatusCode::OK {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (_, l, owner) = level(sa.clone(), bens.clone()).await;
    assert_eq!((l, owner), (json!("busy"), json!(ben.as_str())));
    assert_eq!(level(sc.clone(), bens.clone()).await.1, "busy");
    assert_eq!(level(sb.clone(), bens.clone()).await.1, "full");
    // Its titles are not the household's: the values carry none.
    assert_eq!(value(c, &bens, "event"), Data::Text("(private event)".into()));
    assert!(
        lock(&c.calendars).cals[&bens]
            .sharing
            .owned_by(Some(ben.as_str())),
        "it leaves with Ben"
    );
    // Amy's, linked as the home's from an account that does not own it:
    // seen by her alone.
    let (_, l, owner) = level(sa.clone(), amys.clone()).await;
    assert_eq!((l, owner), (json!("full"), json!("home")));
    assert_eq!(level(sc.clone(), amys.clone()).await.0, StatusCode::NOT_FOUND);
}

/// "This and following" from a series' first occurrence is the series
/// itself: removing it removes the event, changing it changes the series
/// in place (no old first occurrence left beside the new one). A series
/// moved as a whole keeps the occurrences it left out and those changed on
/// their own: they move with it.
#[tokio::test]
async fn a_series_split_at_its_start_or_moved_keeps_its_occurrences() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let add = |title: &'static str| {
        let s = s.clone();
        let id = id.clone();
        async move {
            let r = req(
                c,
                &s,
                "POST",
                &format!("/calendars/{id}/events"),
                Some(json!({ "title": title, "starts": "2027-03-01T17:00:00Z", "ends": "2027-03-01T18:00:00Z", "repeat": "FREQ=WEEKLY;COUNT=4" })),
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            r.json["id"].as_str().unwrap().to_owned()
        }
    };
    let list = |id: String| {
        let s = s.clone();
        async move {
            let r = req(
                c,
                &s,
                "GET",
                &format!("/calendars/{id}/occurrences?from=2027-02-20T01:00:00Z&to=2027-04-10T01:00:00Z"),
                None,
            )
            .await;
            r.json["occurrences"].as_array().unwrap().clone()
        }
    };
    let choir = add("Choir").await;
    let r = req(
        c,
        &s,
        "DELETE",
        &format!("/calendars/{id}/events/{choir}?occurrence={choir}~20270301T170000Z&scope=following"),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(c, &s, "GET", &format!("/calendars/{id}/events/{choir}"), None).await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "the whole series went: {}",
        r.json
    );

    let piano = add("Piano").await;
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{piano}?occurrence={piano}~20270301T170000Z&scope=following"),
        Some(json!({ "title": "Piano, new teacher" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let all = list(id.clone()).await;
    let titles: Vec<&str> = all
        .iter()
        .map(|o| o["title"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(titles, ["Piano, new teacher"; 4], "{all:#?}");

    let r = req(c, &s, "DELETE", &format!("/calendars/{id}/events/{piano}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    let swim = add("Swim").await;
    let r = req(
        c,
        &s,
        "DELETE",
        &format!("/calendars/{id}/events/{swim}?occurrence={swim}~20270308T170000Z&scope=this"),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{swim}?occurrence={swim}~20270315T170000Z&scope=this"),
        Some(json!({ "title": "Swim gala" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{swim}?scope=all"),
        Some(json!({ "starts": "2027-03-01T17:30:00Z", "ends": "2027-03-01T18:30:00Z" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let all = list(id.clone()).await;
    let got: Vec<(&str, &str)> = all
        .iter()
        .map(|o| {
            (
                o["starts"].as_str().unwrap(),
                o["title"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("2027-03-01T17:30:00.000Z", "Swim"),
            ("2027-03-15T17:30:00.000Z", "Swim gala"),
            ("2027-03-22T17:30:00.000Z", "Swim"),
        ],
        "{all:#?}"
    );
}

/// An "Also in" copy of a repeating event: one occurrence changed on its
/// own in the account ("this event only") is never written into the whole
/// series; a change of the series made there is taken back.
#[tokio::test]
async fn an_occurrence_changed_in_a_copy_stays_out_of_its_series() {
    use homesm_protocol as proto;
    let (h, s, fam) = one_calendar("Family").await;
    let c = &h.core;
    c.module_devices(
        super::SYNC_MODULE,
        vec![
            proto::Device::new(
                "g1".to_owned(),
                vec![proto::Identifier::new("vendor", "calsync:g1")],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("calendar").with_features(&["write", "change", "track"])],
                )],
            )
            .kind("calendar")
            .suggested_name(Some("Amy's Google")),
        ],
        false,
    );
    let g = lock(&c.model)
        .device_id_for(super::SYNC_MODULE, "g1")
        .cloned()
        .unwrap();
    super::known(c, &g).await;
    super::adopt(c, &g).await;
    super::on_state(
        c,
        super::SYNC_MODULE,
        proto::CalendarState::new(
            "g1",
            proto::SyncState::Ok,
            proto::CalendarAccountState::new("acc1", "google", proto::AccountWrite::Granted).own(true),
        )
        .synced_at(Some(now_ms())),
    );
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(
            json!({ "title": "Swim", "starts": "2027-03-01T17:00:00Z", "ends": "2027-03-01T18:00:00Z",
                     "repeat": "FREQ=WEEKLY;COUNT=4", "also_in": [g] }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let uid = r.json["id"].as_str().unwrap().to_owned();
    let at = |d: &str| homesm_base::time::parse_rfc3339(&format!("2027-03-{d}T16:00:00Z")).unwrap();
    let occ = |d: &str, title: &str, changed: bool| {
        proto::CalendarOccurrence::new(format!("gs~202703{d}T160000Z"), "gs", at(d), at(d) + 60 * MINUTE)
            .title(title.to_owned())
            .copy_of(Some(uid.clone()))
            .repeats(true)
            .changed(changed)
    };
    // Google lists the changed occurrence first.
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g1", 1, now_ms(), now_ms())
            .upsert(vec![occ("08", "Swim gala", true), occ("01", "Swim", false)]),
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let r = req(c, &s, "GET", &format!("/calendars/{fam}/events/{uid}"), None).await;
    assert_eq!(r.json["title"], "Swim", "the series keeps its title: {}", r.json);
    // The series renamed in the account: taken back.
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g1", 2, now_ms(), now_ms())
            .upsert(vec![occ("08", "Swim gala", true), occ("15", "Swimming", false)]),
    );
    let mut now_title = String::new();
    for _ in 0..50 {
        let r = req(c, &s, "GET", &format!("/calendars/{fam}/events/{uid}"), None).await;
        now_title = r.json["title"].as_str().unwrap_or_default().to_owned();
        if now_title == "Swimming" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(now_title, "Swimming");
}

/// A holiday-aware repeat's served EXDATEs follow the holidays, never the
/// clock: setting the home's areas moves the event's change on, so phones
/// that sync by the change counter read it again; the stretch served is
/// whole years, from the start of last year to the end of next year.
#[tokio::test]
async fn a_holiday_aware_repeat_moves_on_when_the_holidays_do() {
    let (h, s, id) = one_calendar("Chores").await;
    let c = &h.core;
    let now = now_ms();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(
            json!({ "title": "Bins", "starts": format_rfc3339(now + 60 * MINUTE), "repeat": "FREQ=WEEKLY",
                     "repeat_skip": "skip_public_holidays" }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let change = || {
        let id = id.clone();
        async move {
            c.db.call(move |dbs| {
                dbs.home
                    .query_row(
                        "SELECT change FROM calendar_event WHERE calendar = ?1",
                        rusqlite::params![id],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
        }
    };
    let before = change().await;
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(change().await > before, "the event moved on with the holidays");
    let tz = c.home_time_zone("p_home");
    let (from, to) = super::skipped_stretch(&tz, now);
    let (y, _, _) = homesm_base::time::civil_from_days(tz.local_day(now));
    assert_eq!(
        homesm_base::time::civil_from_days(tz.local_day(from)),
        (y - 1, 1, 1)
    );
    assert_eq!(
        homesm_base::time::civil_from_days(tz.local_day(to)),
        (y + 2, 1, 1)
    );
}

/// School holidays taken in reach everything: the day type
/// `school_holiday`, a repeat that skips school holidays (and its EXDATEs),
/// the holiday layer as one item per period, and `/calendar/days`' day
/// types, beside a public holiday's.
#[tokio::test]
async fn school_holidays_reach_day_types_repeats_and_the_layer() {
    let (h, s, id) = one_calendar("Mia's school").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    c.holidays.store.set_school(homesm_holidays::Document::parse(r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } } ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } }
  ],
  "ahead": "2030-01-06"
}"#).unwrap());
    let day = homesm_base::time::days_from_civil;
    {
        let m = lock(&c.model);
        let r = homesm_rules::Reader::default();
        let types = crate::automation::calendar::day_types(c, &m, "p_home", &r, day(2026, 12, 22), None);
        assert!(types.contains(&homesm_rules::DayType::SchoolHoliday), "{types:?}");
        let types = crate::automation::calendar::day_types(c, &m, "p_home", &r, day(2026, 12, 18), None);
        assert!(
            !types.contains(&homesm_rules::DayType::SchoolHoliday),
            "{types:?}"
        );
    }
    // School every weekday, not in school holidays (nor on public ones).
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "School", "starts": "2026-12-17T08:00:00+00:00", "ends": "2026-12-17T12:00:00+00:00",
                     "repeat": "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR", "repeat_skip": "skip_school_holidays" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2026-12-15T01:00:00Z&to=2027-01-10T01:00:00Z"),
        None,
    )
    .await;
    let days: Vec<String> = starts(&r).into_iter().map(|t| t[..10].to_owned()).collect();
    assert_eq!(
        days,
        [
            "2026-12-17",
            "2026-12-18",
            "2027-01-04",
            "2027-01-05",
            "2027-01-06",
            "2027-01-07",
            "2027-01-08"
        ],
        "{}",
        r.json
    );
    let r = req(c, &s, "GET", &format!("/calendars/{id}/calendar.ics"), None).await;
    // The skipped days as EXDATEs, as far as the file names them: from the
    // start of last year to the end of next year by the real clock. So 22
    // December 2026 is there until the end of 2027, and gone after.
    let london = c.home_time_zone("p_home");
    let (from, to) = super::skipped_stretch(&london, now_ms());
    assert_eq!(
        r.text.contains("20261222T080000"),
        (from..to).contains(&london.at_day_time(day(2026, 12, 22), 0)),
        "the skipped days as EXDATEs, within the file's stretch: {}",
        r.text
    );
    // The school layer holds the period as one item.
    let r = req(
        c,
        &s,
        "GET",
        "/calendar/items?from=2026-12-01T01:00:00Z&to=2027-01-15T01:00:00Z&layers=holidays",
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let items = r.json["items"].as_array().unwrap();
    let break_ = items.iter().find(|i| i["title"] == "Weihnachtsferien").cloned();
    let break_ = break_.unwrap_or_else(|| panic!("no school holidays on the layer: {}", r.json));
    assert_eq!(
        break_["calendar"], "holidays:DE-MV:school_holidays",
        "the region's own school layer"
    );
    assert_eq!(
        (break_["starts"].as_str(), break_["ends"].as_str()),
        (Some("2026-12-21"), Some("2027-01-02")),
        "its last day"
    );
    // Rules read it too, as one item over its days (the evening before
    // school holidays fires).
    {
        let tz = c.home_time_zone("p_home");
        let m = lock(&c.model);
        let from = homesm_base::time::parse_rfc3339("2026-12-01T01:00:00Z").unwrap();
        let to = homesm_base::time::parse_rfc3339("2027-01-15T01:00:00Z").unwrap();
        let items = crate::automation::calendar::layer_items(c, &m, "p_home", &[], from, to);
        let school = items
            .iter()
            .find(|i| i.title.as_deref() == Some("Weihnachtsferien"))
            .unwrap_or_else(|| panic!("rules do not see the school holidays: {items:?}"));
        assert_eq!(school.calendar, "holidays:DE-MV:school_holidays");
        assert_eq!(
            school.occurrence,
            break_["occurrence"].as_str().unwrap(),
            "as the API names it"
        );
        assert_eq!(
            (school.starts, school.ends),
            (
                tz.at_day_time(day(2026, 12, 21), 0),
                tz.at_day_time(day(2027, 1, 3), 0)
            )
        );
    }
    // Each day's type on /calendar/days.
    let r = req(c, &s, "GET", "/calendar/days?from=2026-12-18&to=2026-12-25", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let types: Vec<&str> = r.json["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["day_type"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "workday",
            "weekend",
            "weekend",
            "school_holiday",
            "school_holiday",
            "school_holiday",
            "school_holiday",
            "public_holiday"
        ],
        "{}",
        r.json
    );
}

/// With a region and its school type set (DE-MV and DE-MV:bbs), every
/// school holiday period is on the school layer, the region's own too, in
/// the API and for rules; the region's layer holds the public days alone,
/// so that each is shown or hidden on its own. A rule names the school
/// layer to read them.
#[tokio::test]
async fn school_holidays_are_on_the_school_layer() {
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    c.holidays.store.set_school(homesm_holidays::Document::parse(r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } },
             { "id": "DE-MV:bbs", "name": { "de": "Berufliche Schulen", "en": "Vocational Schools" }, "group": true } ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } },
    { "from": "2027-02-08", "until": "2027-02-19", "areas": ["DE-MV:bbs"], "kind": "school", "name": { "de": "Winterferien" } }
  ],
  "ahead": "2030-01-06"
}"#).unwrap());
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV", "DE-MV:bbs"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        "/calendar/items?from=2026-12-01T01:00:00Z&to=2027-02-28T01:00:00Z&layers=holidays",
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let on = |layer: &str| -> Vec<String> {
        r.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["calendar"] == layer)
            .map(|i| i["title"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(
        on("holidays:DE-MV:bbs"),
        ["Weihnachtsferien", "Winterferien"],
        "{}",
        r.json
    );
    let public = on("holidays:DE-MV");
    assert!(
        public.len() >= 3 && !public.iter().any(|t| t.ends_with("ferien")),
        "the region's layer holds the public days alone: {public:?}"
    );
    // Only the school layer asked for: the school holidays alone.
    let r = req(
        c,
        &s,
        "GET",
        "/calendar/items?from=2026-12-01T01:00:00Z&to=2027-02-28T01:00:00Z&calendars=holidays:DE-MV:bbs",
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["items"].as_array().map(Vec::len), Some(2), "{}", r.json);
    // The layer's count this year names the school holidays it holds.
    let r = req(c, &s, "GET", "/calendars", None).await;
    let vs = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "holidays:DE-MV:bbs")
        .cloned()
        .unwrap_or_else(|| panic!("no school layer: {}", r.json));
    assert!(vs["events"].as_u64().is_some(), "{vs}");
    // Rules read them on the school layer, and the region's layer has none.
    let m = lock(&c.model);
    let from = homesm_base::time::parse_rfc3339("2026-12-01T01:00:00Z").unwrap();
    let to = homesm_base::time::parse_rfc3339("2027-02-28T01:00:00Z").unwrap();
    let school: Vec<String> = crate::automation::calendar::layer_items(
        c,
        &m,
        "p_home",
        &["holidays:DE-MV:bbs".to_owned()],
        from,
        to,
    )
    .into_iter()
    .map(|i| format!("{} {}", i.calendar, i.title.unwrap_or_default()))
    .collect();
    assert_eq!(
        school,
        [
            "holidays:DE-MV:bbs Weihnachtsferien",
            "holidays:DE-MV:bbs Winterferien"
        ]
    );
    let region =
        crate::automation::calendar::layer_items(c, &m, "p_home", &["holidays:DE-MV".to_owned()], from, to);
    assert!(
        !region.is_empty() && region.iter().all(|i| !i.event.starts_with("school_")),
        "{region:?}"
    );
}

/// A home that sets only a region (DE-MV) gets a school layer of its own
/// once it takes school holidays in (`holidays:DE-MV:school_holidays`,
/// "School holidays · …"), right after its region's, so that they are
/// shown or hidden apart from the public days, which the region's layer
/// holds alone: in the API, in a set, for rules. With its school type set
/// too, the school type's layer holds them and a set that named the
/// region's school layer names it (manager's decision 4 of C11).
#[tokio::test]
async fn a_region_alone_has_a_school_layer_of_its_own() {
    const LAYER: &str = "holidays:DE-MV:school_holidays";
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let layers = |j: &Json| -> Vec<Json> {
        j.as_array()
            .unwrap()
            .iter()
            .filter(|x| x["source"] == "holidays")
            .cloned()
            .collect()
    };
    // The home does not take school holidays in: no school layer.
    let r = req(c, &s, "GET", "/calendars", None).await;
    assert!(!layers(&r.json).iter().any(|x| x["id"] == LAYER), "{}", r.json);
    c.holidays.store.set_school(homesm_holidays::Document::parse(r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } },
             { "id": "DE-MV:bbs", "name": { "de": "Berufliche Schulen", "en": "Vocational Schools" }, "group": true } ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } },
    { "from": "2027-02-08", "until": "2027-02-19", "areas": ["DE-MV:bbs"], "kind": "school", "name": { "de": "Winterferien" } }
  ],
  "ahead": "2030-01-06"
}"#).unwrap());
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["school"], true, "{}", r.json);
    let r = req(c, &s, "GET", "/calendars", None).await;
    let l = layers(&r.json);
    let ids: Vec<&str> = l.iter().filter_map(|x| x["id"].as_str()).collect();
    assert_eq!(
        ids,
        ["holidays:DE-MV", LAYER],
        "right after its region's: {}",
        r.json
    );
    let (region, school) = (&l[0], &l[1]);
    assert_eq!(school["area"], "DE-MV", "{school}");
    assert_eq!(school["school"], true, "{school}");
    assert!(region.get("school").is_none(), "{region}");
    assert_eq!(school["name"], region["name"], "named by its region");
    // The region's layer holds the public days alone; the school layer the
    // region's school holidays (a school type's not set are not).
    let r = req(
        c,
        &s,
        "GET",
        "/calendar/items?from=2026-12-01T01:00:00Z&to=2027-02-28T01:00:00Z&layers=holidays",
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let on = |layer: &str| -> Vec<String> {
        r.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["calendar"] == layer)
            .map(|i| i["title"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert_eq!(on(LAYER), ["Weihnachtsferien"], "{}", r.json);
    let public = on("holidays:DE-MV");
    assert!(
        public.len() >= 3 && !public.iter().any(|t| t.ends_with("ferien")),
        "the region's layer holds the public days alone: {public:?}"
    );
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendar/items?from=2026-12-01T01:00:00Z&to=2027-02-28T01:00:00Z&calendars={LAYER}"),
        None,
    )
    .await;
    assert_eq!(r.json["items"].as_array().map(Vec::len), Some(1), "{}", r.json);
    // Rules know it and read it.
    {
        let m = lock(&c.model);
        let reader = homesm_rules::Reader::default();
        let info = crate::automation::calendar::info_as(c, &m, "p_home", &reader, LAYER)
            .unwrap_or_else(|| panic!("rules do not know the school layer"));
        assert!(info.layer, "{info:?}");
        assert!(
            crate::automation::calendar::list_as(c, &m, "p_home", &reader)
                .iter()
                .any(|i| i.id == LAYER)
        );
        let from = homesm_base::time::parse_rfc3339("2026-12-01T01:00:00Z").unwrap();
        let to = homesm_base::time::parse_rfc3339("2027-02-28T01:00:00Z").unwrap();
        let items = crate::automation::calendar::layer_items(c, &m, "p_home", &[LAYER.to_owned()], from, to);
        let titles: Vec<&str> = items.iter().filter_map(|i| i.title.as_deref()).collect();
        assert_eq!(titles, ["Weihnachtsferien"], "{items:?}");
        let region = crate::automation::calendar::layer_items(
            c,
            &m,
            "p_home",
            &["holidays:DE-MV".to_owned()],
            from,
            to,
        );
        assert!(
            !region.is_empty() && region.iter().all(|i| !i.event.starts_with("school_")),
            "{region:?}"
        );
    }
    // A set names it.
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut view = r.json.clone();
    view["sets"] = json!([{ "id": "school", "name": "School", "calendars": [LAYER] }]);
    let r = req(c, &s, "PUT", "/calendar/view", Some(view)).await;
    assert!(r.status.is_success(), "{}", r.json);
    // With its school type set too, the school type's layer holds them, the
    // region's own goes, and the set names the layer that took its place.
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV", "DE-MV:bbs"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/calendars", None).await;
    let ids: Vec<String> = layers(&r.json)
        .iter()
        .filter_map(|x| x["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(ids, ["holidays:DE-MV", "holidays:DE-MV:bbs"], "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    assert_eq!(
        r.json["sets"][0]["calendars"],
        json!(["holidays:DE-MV:bbs"]),
        "{}",
        r.json
    );
}

/// A region's school layer goes when the home no longer takes school
/// holidays in: a saved set
/// that named it no longer does, and a view a page still sends with it,
/// or with a calendar removed since, is saved without them, its other
/// changes kept.
#[tokio::test]
async fn a_view_is_saved_after_its_school_layer_went() {
    const LAYER: &str = "holidays:DE-MV:school_holidays";
    let (h, s, fam) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    c.holidays.store.set_school(homesm_holidays::Document::parse(r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } } ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } }
  ],
  "ahead": "2030-01-06"
}"#).unwrap());
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    let mut view = r.json.clone();
    view["sets"] = json!([{ "id": "school", "name": "School", "calendars": [LAYER, fam] }]);
    let r = req(c, &s, "PUT", "/calendar/view", Some(view.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Turned off: the set follows.
    let r = req(
        c,
        &s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["sets"][0]["calendars"], json!([fam]), "{}", r.json);
    // A page that still holds the layer, and a calendar gone since, saves
    // its new last view: kept, without them.
    view["sets"][0]["calendars"] = json!([LAYER, fam, "d_gone"]);
    view["last"] = json!({ "view": "month" });
    let r = req(c, &s, "PUT", "/calendar/view", Some(view)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["sets"][0]["calendars"], json!([fam]), "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    assert_eq!(r.json["last"], json!({ "view": "month" }), "{}", r.json);
    assert_eq!(r.json["sets"][0]["calendars"], json!([fam]), "{}", r.json);
}

/// The holiday layer's names follow the request's language (api.md's one
/// rule: Accept-Language first), as the page's other texts do.
#[tokio::test]
async fn holiday_names_follow_the_requests_language() {
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/Vienna").unwrap();
    let path = "/calendar/items?from=2026-12-24T01:00:00Z&to=2026-12-27T01:00:00Z&layers=holidays";
    let names = |lang: &'static str| {
        let s = s.clone();
        async move {
            let r = call(
                c,
                As::Cookie(&s),
                None,
                "GET",
                path,
                None,
                &[("accept-language", lang)],
            )
            .await;
            r.json["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["title"].as_str().unwrap_or_default().to_owned())
                .collect::<Vec<String>>()
        }
    };
    let de = names("de-DE,de;q=0.9").await;
    let en = names("en").await;
    assert!(de.iter().any(|n| n.contains("Christtag")), "{de:?}");
    assert!(en.iter().any(|n| n.contains("Christmas")), "{en:?}");
}

/// A calendar a Host makes for a child is the Host's, with the child in its
/// people: the home's Hosts and the child see it whole from the start,
/// everyone else at the home's personal level.
#[tokio::test]
async fn a_childs_calendar_is_whole_for_the_hosts() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let ben = person(c, "ben", Rights::administrator()).await;
    let lea = person(
        c,
        "lea",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let kim = person(
        c,
        "kim",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (sa, sb, sl, sk) = (
        session(c, &amy),
        session(c, &ben),
        session(c, &lea),
        session(c, &kim),
    );
    crate::groups::settle(c).await.unwrap();
    {
        let mut m = lock(&c.model);
        let scope = crate::groups::scope(&m, "p_home");
        let hosts = m.groups.hosts_id(&scope).expect("every home has its Hosts");
        for who in [&amy, &ben] {
            m.groups.set(&scope, who, std::slice::from_ref(&hosts));
        }
    }
    let r = req(
        c,
        &sa,
        "POST",
        "/calendars",
        Some(json!({ "name": "Mia", "owner": amy, "people": [lea] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    let level = |s: String| {
        let id = id.clone();
        async move { req(c, &s, "GET", &format!("/calendars/{id}"), None).await.json["level"].clone() }
    };
    assert_eq!(level(sb).await, "full", "Ben is a Host");
    assert_eq!(level(sl.clone()).await, "full", "the calendar is Lea's own");
    assert_eq!(level(sk.clone()).await, "busy", "Kim is neither");
    // Lea reads her own events whole, Kim their time alone.
    let starts = now_ms() + 60 * MINUTE;
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Piano", "starts": format_rfc3339(starts) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let week = format!(
        "/calendar/items?from={}&to={}",
        format_rfc3339(starts - 24 * 60 * MINUTE).replace('+', "%2B"),
        format_rfc3339(starts + 24 * 60 * MINUTE).replace('+', "%2B")
    );
    let items = |s: String| {
        let week = week.clone();
        async move { req(c, &s, "GET", &week, None).await.json["items"].clone() }
    };
    // The child's event, found by its calendar: the home's public holidays
    // are items too, and on and around one of them they come first.
    let of_mia = |items: &Json| {
        items
            .as_array()
            .and_then(|a| a.iter().find(|i| i["calendar"] == id.as_str()))
            .cloned()
            .unwrap_or_else(|| panic!("no item of Mia's calendar: {items}"))
    };
    let lea_items = items(sl).await;
    let piano = of_mia(&lea_items);
    assert_eq!(piano["title"], "Piano", "{lea_items}");
    assert_eq!(piano["detail"], "full", "{lea_items}");
    let kim_items = items(sk).await;
    assert_eq!(of_mia(&kim_items)["detail"], "busy", "{kim_items}");
    assert!(!kim_items.to_string().contains("Piano"), "{kim_items}");
}

/// The rules read a calendar at the level the API gives (one level
/// function): a person a home calendar is for, at `busy` by its levels,
/// reads it at `busy` in rules too, and may not write to it there, as the
/// API refuses it.
#[tokio::test]
async fn rules_read_and_write_at_the_apis_level() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let kid = person(
        c,
        "kid",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (sa, sk) = (session(c, &amy), session(c, &kid));
    let r = req(
        c,
        &sa,
        "POST",
        "/calendars",
        Some(json!({ "name": "School", "people": [kid] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let id = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &sa,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "levels": { "others": "full", "people": { kid.clone(): "busy" } } })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let api = req(c, &sk, "GET", &format!("/calendars/{id}"), None).await;
    assert_eq!(api.json["level"], "busy", "{}", api.json);
    let m = lock(&c.model);
    let info = crate::automation::calendar::info_as(
        c,
        &m,
        crate::model::FIRST_HOME,
        &homesm_rules::Reader::person(kid.clone()),
        &id,
    )
    .expect("the kid sees it");
    assert_eq!(info.level, Some(homesm_rules::calendar::Detail::Busy));
    assert!(!info.writable, "the API refuses the kid's writes: below full");
    let amy_info = crate::automation::calendar::info_as(
        c,
        &m,
        crate::model::FIRST_HOME,
        &homesm_rules::Reader::person(amy.clone()),
        &id,
    )
    .unwrap();
    assert_eq!(amy_info.level, Some(homesm_rules::calendar::Detail::Full));
    assert!(amy_info.writable);
}

/// Moving an event to another week announces the old range too: a board
/// or a panel that shows the old date reads it again.
#[tokio::test]
async fn a_moved_event_announces_its_old_range_and_its_new() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Dentist", "starts": "2026-12-01T10:00:00Z", "ends": "2026-12-01T11:00:00Z" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let mut bus = c.bus.subscribe();
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{ev}"),
        Some(json!({ "starts": "2026-12-15T10:00:00Z", "ends": "2026-12-15T11:00:00Z" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let mut ranges = Vec::new();
    while let Ok(x) = bus.try_recv() {
        if let (Some(f), Some(t)) = (x.data["from"].as_str(), x.data["to"].as_str()) {
            ranges.push((f.to_owned(), t.to_owned()));
        }
    }
    assert!(
        ranges
            .iter()
            .any(|(f, t)| f.as_str() <= "2026-12-01T09:00:00" && t.as_str() >= "2026-12-15T10:00:00"),
        "the old day and the new one: {ranges:?}"
    );
}

/// An import with `replace` into a home calendar removes only the events
/// the asker sees whole: another person's private event stays, and the
/// answer says how many stayed.
#[tokio::test]
async fn an_import_that_replaces_keeps_what_the_asker_does_not_see_whole() {
    let (h, sa, id) = one_calendar("Family").await;
    let c = &h.core;
    let ben = person(
        c,
        "ben",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &ben);
    for (who, title, private) in [(&sa, "Surprise party", true), (&sa, "Bins", false)] {
        let r = req(
            c,
            who,
            "POST",
            &format!("/calendars/{id}/events"),
            Some(json!({ "title": title, "starts": "2026-12-20T19:00:00Z", "ends": "2026-12-20T21:00:00Z", "private": private })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let file = ics(&[
        "BEGIN:VEVENT",
        "UID:one@test",
        "DTSTART:20261221T100000Z",
        "DTEND:20261221T110000Z",
        "SUMMARY:Dentist",
        "END:VEVENT",
    ]);
    let r = req(
        c,
        &sb,
        "POST",
        &format!("/calendars/{id}/import"),
        Some(json!({ "ics": file, "replace": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["added"], 1, "{}", r.json);
    assert_eq!(r.json["kept"], 1, "Amy's private event stayed: {}", r.json);
    let r = req(
        c,
        &sa,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2026-12-19T01:00:00Z&to=2026-12-23T01:00:00Z"),
        None,
    )
    .await;
    let titles: Vec<String> = r.json["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["title"].as_str().map(str::to_owned))
        .collect();
    assert!(titles.contains(&"Surprise party".to_owned()), "{titles:?}");
    assert!(
        titles.contains(&"Dentist".to_owned()) && !titles.contains(&"Bins".to_owned()),
        "{titles:?}"
    );
    // Without replace nothing is removed, and nothing counts as kept.
    let r = req(
        c,
        &sb,
        "POST",
        &format!("/calendars/{id}/import"),
        Some(json!({ "ics": file })),
    )
    .await;
    assert_eq!(r.json["kept"], 0, "{}", r.json);
}

/// Starting "Link a calendar" needs Control of the home, and is never open
/// to a guest whose rights hold only at some hours, or from away: through
/// Remote Link, or through a tunnel module's door (the WireGuard VPN,
/// Tailscale), whatever private address the tunnel gives the visitor.
#[tokio::test]
async fn linking_a_calendar_needs_control_all_hours_and_never_from_away() {
    let h = home().await;
    let c = &h.core;
    let see = person(
        c,
        "lea",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let tz = crate::core::lock(&c.model).meta.tz.clone();
    let today = tz.local_day(now_ms());
    let day = |d: i64| {
        let (y, m, dd) = homesm_base::time::civil_from_days(d);
        format!("{y:04}-{m:02}-{dd:02}")
    };
    let guest = person(
        c,
        "gus",
        Rights {
            home: Right::Control,
            valid: Some(crate::hours::Validity {
                from: Some(day(today - 1)),
                until: Some(day(today + 2)),
                ..Default::default()
            }),
            ..Rights::default()
        },
    )
    .await;
    let start = |s: String, from: Option<&'static str>| {
        let c = c.clone();
        async move {
            call(
                &c,
                As::Cookie(&s),
                from,
                "POST",
                "/modules/calsync/setup",
                Some(json!({ "flow": "link_calendar" })),
                &[],
            )
            .await
        }
    };
    let r = start(session(c, &see), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert!(r.json.to_string().contains("control"), "{}", r.json);
    let r = start(session(c, &guest), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert!(r.json.to_string().contains("hours"), "{}", r.json);
    let amy = person(c, "amy", Rights::administrator()).await;
    for from in [
        "relay:203.0.113.7",
        "tunnel:10.8.0.2",
        "tunnel:192.168.1.30",
        "tunnel:fd7a:115c:a1e0::5",
    ] {
        let r = start(session(c, &amy), Some(from)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{from}: {}", r.json);
        assert!(
            r.json.to_string().contains("Remote Link or a VPN"),
            "{from}: {}",
            r.json
        );
    }
}

/// A rule that names a region's own school layer ("the evening before
/// school holidays" on `holidays:DE-MV:school_holidays`, in its trigger and
/// in a `{calendars}` node) follows the school holidays to the school
/// type's layer when the home names the school type, and back when it no
/// longer does, as a saved set does, still running; one whose layer went
/// with none in its place no longer checks, and says so, instead of firing
/// no more without a word (rules.md, "Calendars in rules").
#[tokio::test]
async fn a_rule_follows_its_school_layer_to_the_school_type() {
    const REGION: &str = "holidays:DE-MV:school_holidays";
    const TYPE: &str = "holidays:DE-MV:bbs";
    let (h, s, _) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let areas = |a: Json| {
        let (c, s) = (c.clone(), s.clone());
        async move {
            let r = req(
                &c,
                &s,
                "PUT",
                "/holidays/settings/home",
                Some(json!({ "areas": a, "school": true })),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        }
    };
    areas(json!(["DE-MV"])).await;
    c.holidays.store.set_school(homesm_holidays::Document::parse(r#"{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": { "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" },
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ { "id": "DE-MV", "name": { "de": "Mecklenburg-Vorpommern" } },
             { "id": "DE-MV:bbs", "name": { "de": "Berufliche Schulen", "en": "Vocational Schools" }, "group": true } ],
  "days": [],
  "periods": [
    { "from": "2026-12-21", "until": "2027-01-02", "areas": ["DE-MV"], "kind": "school", "name": { "de": "Weihnachtsferien" } },
    { "from": "2027-02-08", "until": "2027-02-19", "areas": ["DE-MV:bbs"], "kind": "school", "name": { "de": "Winterferien" } }
  ],
  "ahead": "2030-01-06"
}"#).unwrap());
    let rule = json!({
        "format": 1, "type": "rule", "id": "school_eve", "name": "School eve", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "day", "day": -1, "at": "19:00", "calendars": [REGION] }],
        "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [
            { "expr": { "fn": "events", "args": [{ "calendars": [REGION, "holidays:DE-MV"] }, { "fn": "now" }, { "fn": "today_at", "args": [{ "time_of_day": "23:59" }] }] } }
        ] }],
    });
    let r = req(c, &s, "POST", "/automation/rules", Some(rule)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let named = |layer: &str| {
        let (c, s, layer) = (c.clone(), s.clone(), layer.to_owned());
        async move {
            let r = req(&c, &s, "GET", "/automation/rules/school_eve", None).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            let d = &r.json["document"];
            assert_eq!(d["when"][0]["calendars"], json!([layer]), "{}", r.json);
            assert_eq!(
                d["then"][0]["message"][0]["expr"]["args"][0]["calendars"],
                json!([layer, "holidays:DE-MV"]),
                "{}",
                r.json
            );
            r.json["state"].clone()
        }
    };
    // The home names the region's vocational schools: the region's school
    // holidays are on their layer now, and so is the rule.
    areas(json!(["DE-MV", "DE-MV:bbs"])).await;
    let st = named(TYPE).await;
    assert!(st.get("broken").is_none(), "{st}");
    // As the record keeps it, for the next start.
    let stored =
        c.db.call(|dbs| {
            Ok(dbs
                .home
                .query_row(
                    "SELECT document FROM automation WHERE id = 'school_eve'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap())
        })
        .await
        .unwrap();
    assert!(stored.contains(TYPE) && !stored.contains(REGION), "{stored}");
    // And back.
    areas(json!(["DE-MV"])).await;
    let st = named(REGION).await;
    assert!(st.get("broken").is_none(), "{st}");
    // London instead: the first region's school holidays have no layer in its place.
    areas(json!(["DE-BE"])).await;
    let st = named(REGION).await;
    assert_eq!(st["broken"], true, "{st}");
    assert!(st["problems"].to_string().contains(REGION), "{st}");
}

/// A saved set that names the home's holiday layer follows it to the new
/// area when the home's area changes (DE to DE-MV), a layer that went with
/// no new one in its place leaves the set, and layers are named by their
/// area in the asker's language, never by their code.
#[tokio::test]
async fn a_set_follows_its_holiday_layer_to_the_homes_new_area() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let put = |areas: Json| {
        req(
            c,
            &s,
            "PUT",
            "/holidays/settings/home",
            Some(json!({ "areas": areas })),
        )
    };
    let r = put(json!(["DE", "AT-9"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let view = json!({ "format": 1, "sets": [
        { "id": "kids", "name": "Kids", "calendars": [id, "holidays:DE", "holidays:AT-9"] },
        { "id": "family", "name": "Family", "calendars": [] },
        { "id": "vienna", "name": "Vienna", "calendars": ["holidays:AT-9"] },
    ] });
    let r = req(c, &s, "PUT", "/calendar/view", Some(view)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = put(json!(["DE-MV"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/view", None).await;
    assert_eq!(
        r.json["sets"][0]["calendars"],
        json!([id, "holidays:DE-MV"]),
        "DE became DE-MV and AT-9, gone with none in its place, left the set: {}",
        r.json
    );
    assert_eq!(
        r.json["sets"][1]["calendars"],
        json!([]),
        "a set of every calendar stays so"
    );
    assert_eq!(r.json["sets"][1].get("nothing"), None, "{}", r.json);
    assert_eq!(
        (&r.json["sets"][2]["calendars"], &r.json["sets"][2]["nothing"]),
        (&json!([]), &json!(true)),
        "one that named only the layer that went shows nothing, not every calendar: {}",
        r.json
    );
    // Saved again as the page holds it now: the new layer is one the person sees.
    let r = req(c, &s, "PUT", "/calendar/view", Some(r.json.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Named by the area, in the asker's language.
    let names = |lang: &'static str| {
        let s = s.clone();
        async move {
            let r = call(
                c,
                As::Cookie(&s),
                None,
                "GET",
                "/calendars",
                None,
                &[("accept-language", lang)],
            )
            .await;
            r.json
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["source"] == "holidays")
                .map(|x| {
                    (
                        x["id"].as_str().unwrap().to_owned(),
                        x["name"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        }
    };
    let de = names("de").await;
    assert_eq!(
        de,
        vec![("holidays:DE-MV".to_owned(), "Mecklenburg-Vorpommern".to_owned())],
        "{de:?}"
    );
    let r = put(json!(["DE"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let de = names("de").await;
    let en = names("en").await;
    assert_eq!(de[0].1, "Deutschland", "{de:?}");
    assert_eq!(en[0].1, "Germany", "{en:?}");
}

/// Places in events: a point keeps 5 decimals and finds its zone; the home's
/// places used before are the last 50, never a private event's, and listed
/// only to those who see their calendar at titles; an end in another zone
/// keeps its own TZID out and back in.
#[tokio::test]
async fn places_points_and_an_end_in_another_zone() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let ben = person(
        c,
        "ben",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (sa, sb) = (session(c, &amy), session(c, &ben));
    lock(&c.model).meta.location = Some((51.50862, -0.16382));
    let r = req(
        c,
        &sa,
        "PUT",
        "/zones",
        Some(json!({ "home_radius": 100, "zones": [
            { "name": "School", "icon": "school", "latitude": 51.51431, "longitude": -0.17446, "radius": 100 }
        ] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(c, &sa, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    let fam = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &sa,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy", "owner": amy })),
    )
    .await;
    let mine = r.json["id"].as_str().unwrap().to_owned();
    let now = now_ms();
    let at = |h: i64| format_rfc3339(now + h * 60 * MINUTE);
    // A point inside the school's circle finds its zone; 5 decimals kept.
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(
            json!({ "title": "School", "starts": at(1), "ends": at(2), "place": "Park School",
                     "place_point": { "latitude": 51.514311234, "longitude": -0.174459 } }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json["place_point"],
        json!({ "latitude": 51.51431, "longitude": -0.17446 })
    );
    assert_eq!(r.json["place_zone"], "z_school");
    let school = r.json["id"].as_str().unwrap().to_owned();
    // A new text alone has no point; the home's own circle by its id.
    let r = req(
        c,
        &sa,
        "PATCH",
        &format!("/calendars/{fam}/events/{school}"),
        Some(json!({ "place": "Elsewhere" })),
    )
    .await;
    assert!(
        r.json.get("place_point").is_none() && r.json.get("place_zone").is_none(),
        "{}",
        r.json
    );
    let r = req(
        c,
        &sa,
        "PATCH",
        &format!("/calendars/{fam}/events/{school}"),
        Some(json!({ "place": "Home", "place_point": { "latitude": 51.50862, "longitude": -0.16382 } })),
    )
    .await;
    assert_eq!(r.json["place_zone"], "p_home", "{}", r.json);
    // Refused at their place.
    for (body, field) in [
        (
            json!({ "place_point": { "latitude": 91, "longitude": 0 } }),
            "/place_point",
        ),
        (
            json!({ "place": null, "place_point": { "latitude": 1, "longitude": 1 } }),
            "/place",
        ),
        (json!({ "end_zone": "Mars/Base" }), "/end_zone"),
    ] {
        let r = req(
            c,
            &sa,
            "PATCH",
            &format!("/calendars/{fam}/events/{school}"),
            Some(body),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        assert_eq!(r.json["error"]["field"], field, "{}", r.json);
    }
    // A zone that is none of the home's (removed since) is taken as none:
    // the circle that holds the place's point.
    let r = req(
        c,
        &sa,
        "PATCH",
        &format!("/calendars/{fam}/events/{school}"),
        Some(json!({ "place_zone": "z_nowhere" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["place_zone"], "p_home", "{}", r.json);
    // A flight: London 10:00 to New York 13:00 local, out and back in.
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{mine}/events"),
        Some(json!({ "title": "Flight to New York", "starts": "2026-11-29T10:00:00Z", "ends": "2026-11-29T18:00:00Z",
                     "zone": "Europe/London", "end_zone": "America/New_York", "place": "London Airport",
                     "place_point": { "latitude": 51.47002, "longitude": -0.45428 } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["end_zone"], "America/New_York");
    let r = req(c, &sa, "GET", &format!("/calendars/{mine}/calendar.ics"), None).await;
    assert!(
        r.text.contains("DTEND;TZID=America/New_York:20261129T130000"),
        "{}",
        r.text
    );
    assert!(r.text.contains("GEO:51.47002;-0.45428"), "{}", r.text);
    let ics = r.text.clone();
    let r = req(c, &sa, "POST", "/calendars", Some(json!({ "name": "Trip" }))).await;
    let trip = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{trip}/import"),
        Some(json!({ "ics": ics })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &sa,
        "GET",
        "/calendar/items?from=2026-11-29T01:00:00Z&to=2026-11-30T01:00:00Z",
        None,
    )
    .await;
    let back = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["calendar"] == trip.as_str())
        .cloned()
        .unwrap();
    assert_eq!(back["end_zone"], "America/New_York", "{back}");
    assert_eq!(back["ends"], "2026-11-29T18:00:00.000Z", "{back}");
    assert_eq!(
        back["place_point"],
        json!({ "latitude": 51.47002, "longitude": -0.45428 })
    );
    // A private event's place is not remembered.
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(json!({ "title": "Therapy", "starts": at(3), "private": true, "place": "Secret clinic" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(c, &sa, "GET", "/calendar/places", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["home"]["id"], "p_home", "{}", r.json);
    assert_eq!(r.json["zones"][0]["id"], "z_school");
    let texts: Vec<&str> = r.json["used"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        ["London Airport", "Home", "Elsewhere", "Park School"],
        "{}",
        r.json
    );
    // Ben sees Amy's own calendar at busy: not its places.
    let r = req(
        c,
        &sa,
        "POST",
        &format!("/calendars/{mine}/events"),
        Some(json!({ "title": "Physio", "starts": at(3), "place": "Physio Parkside" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(c, &sb, "GET", "/calendar/places", None).await;
    assert!(
        !r.text.contains("Physio") && !r.text.contains("Secret"),
        "{}",
        r.json
    );
    // The flight's place came into the home's Trip calendar with the import.
    assert!(r.text.contains("Airport"), "{}", r.json);
    assert!(r.text.contains("Park School"), "{}", r.json);
    // A synced event's text matched against the zones and the places used.
    let pa = crate::api::Principal {
        person: amy.clone(),
        read_all: true,
        rights: Rights::administrator(),
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: "p_home".into(),
        installation: Right::None,
        building: false,
    };
    let p = crate::calendars::places::matched(c, &pa, "school").await;
    assert_eq!(p.and_then(|f| f.zone), Some("z_school".to_owned()));
    let p = crate::calendars::places::matched(c, &pa, "Flug ab London Airport.").await;
    assert_eq!(
        p.map(|f| f.point.to_string()),
        Some("51.47002;-0.45428".to_owned())
    );
    assert!(
        crate::calendars::places::matched(c, &pa, "Room 4")
            .await
            .is_none()
    );
    // At most 50 a home, the latest kept.
    for i in 0..55 {
        let r = req(
            c,
            &sa,
            "POST",
            &format!("/calendars/{fam}/events"),
            Some(json!({ "title": "Visit", "starts": at(4), "place": format!("Place {i}") })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let n: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM calendar_place", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(n, 50);
    let r = req(c, &sa, "GET", "/calendar/places", None).await;
    assert_eq!(r.json["used"][0]["text"], "Place 54", "{}", r.json);
    assert_eq!(r.json["used"].as_array().unwrap().len(), 50);
}

/// An event placed from an address that the core's own address search found,
/// answered by a stand-in for Photon on this machine (never the real one):
/// the place keeps the title the search gave, its point to 5 decimals and,
/// inside one of the home's circles, the zone.
#[tokio::test]
async fn an_event_placed_from_an_address_the_search_found() {
    use axum::routing::get as aget;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let a2 = asked.clone();
    let app = axum::Router::new().route(
        "/search",
        aget(move |q: axum::extract::Query<std::collections::HashMap<String, String>>| {
            let a = a2.clone();
            async move {
                a.lock().unwrap().push(q.get("q").cloned().unwrap_or_default());
                axum::Json(json!({ "features": [
                    { "geometry": { "coordinates": [-0.144289, 51.510868] },
                      "properties": { "name": "Museumstrasse 17", "postcode": "10178", "city": "London", "country": "Deutschland" } }
                ]}))
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    lock(&c.model).meta.location = Some((51.50862, -0.16382));
    let r = req(
        c,
        &s,
        "PUT",
        "/zones",
        Some(json!({ "home_radius": 100, "zones": [
            { "name": "Museum", "latitude": 51.51087, "longitude": -0.14429, "radius": 100 }
        ] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let photon = crate::maps::Maps::with_upstream(
        &h.dir.join("maps"),
        crate::maps::Upstream {
            search: format!("{base}/search"),
            hosts: vec!["127.0.0.1".into()],
            ..crate::maps::Upstream::default()
        },
    );
    let found = photon.search("Museumstr 17", "de").await.unwrap();
    assert_eq!(*asked.lock().unwrap(), ["Museumstr 17"], "the typed words, once");
    let first = &found[0];
    let r = req(c, &s, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    let fam = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(json!({ "title": "Piano", "starts": format_rfc3339(now_ms() + 60 * MINUTE),
                     "place": first["title"], "place_point": { "latitude": first["latitude"], "longitude": first["longitude"] } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert!(
        r.json["place"].as_str().unwrap().starts_with("Museumstrasse 17"),
        "{}",
        r.json
    );
    assert_eq!(
        r.json["place_point"],
        json!({ "latitude": 51.51087, "longitude": -0.14429 })
    );
    assert_eq!(r.json["place_zone"], "z_museum");
    let ev = r.json["id"].as_str().unwrap().to_owned();
    // An address picked in the sheet comes with its point and no zone of its
    // own: the core works out the circle that holds it.
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(json!({ "title": "Lesson", "starts": format_rfc3339(now_ms() + 60 * MINUTE),
                     "place": "Museumstrasse 17", "place_point": { "latitude": 51.51087, "longitude": -0.14429 }, "place_zone": null })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["place_zone"], "z_museum", "{}", r.json);
    // The zone is removed in Settings › Zones: a later save of the event, which
    // sends the zone it had, is not refused, and the places used before no
    // longer name it.
    let r = req(
        c,
        &s,
        "PUT",
        "/zones",
        Some(json!({ "home_radius": 100, "zones": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{fam}/events/{ev}"),
        Some(json!({ "title": "Piano lesson", "place": "Museumstrasse 17", "place_point": { "latitude": 51.51087, "longitude": -0.14429 }, "place_zone": "z_museum" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("place_zone").is_none_or(Json::is_null), "{}", r.json);
    let r = req(c, &s, "GET", "/calendar/places", None).await;
    assert!(!r.json["used"].to_string().contains("z_museum"), "{}", r.json);
}

/// "Only this" from the event's sheet: the body it sends for one
/// occurrence of a repeating event (its title, times, place, status and
/// notes) is taken, and the series keeps its icon, star, people and
/// reminders.
#[tokio::test]
async fn one_occurrence_saved_from_the_sheet_is_taken() {
    let (h, s, id) = one_calendar("Family").await;
    let c = &h.core;
    let r = req(
        c,
        &s,
        "POST",
        &format!("/calendars/{id}/events"),
        Some(json!({ "title": "Piano", "starts": "2027-01-04T17:00:00Z", "ends": "2027-01-04T18:00:00Z",
                     "repeat": "FREQ=WEEKLY;COUNT=4", "icon": "🎹", "star": true, "reminders": [15], "place": "School" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let occ = format!("{ev}~20270111T170000Z");
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/calendars/{id}/events/{ev}?occurrence={occ}&scope=this"),
        Some(json!({ "title": "Piano (concert)", "starts": "2027-01-11T18:00:00Z", "ends": "2027-01-11T19:30:00Z",
                     "place": "Hall", "status": "confirmed", "notes": null })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["icon"], "🎹", "{}", r.json);
    assert_eq!(r.json["star"], true, "{}", r.json);
    let r = req(
        c,
        &s,
        "GET",
        &format!("/calendars/{id}/occurrences?from=2027-01-10T01:00:00Z&to=2027-01-12T01:00:00Z"),
        None,
    )
    .await;
    assert!(r.text.contains("Piano (concert)"), "{}", r.json);
}

#[test]
fn a_change_wakes_the_calendars_task_for_its_calendar_only() {
    let mut next: std::collections::HashMap<String, i64> = [
        ("d_a".to_owned(), 10),
        ("d_b".to_owned(), 20),
        ("d_c".to_owned(), 30),
    ]
    .into();
    let mut t = super::Touched::default();
    t.ids.insert("d_a".into(), Some(15));
    t.ids.insert("d_b".into(), None);
    super::woken(&mut next, t);
    assert_eq!(
        next.get("d_a"),
        Some(&15),
        "its next instant, as its change worked it out"
    );
    assert_eq!(next.get("d_b"), None, "worked out again");
    assert_eq!(
        next.get("d_c"),
        Some(&30),
        "the other calendars stay as they were"
    );
    super::woken(
        &mut next,
        super::Touched {
            all: true,
            ..Default::default()
        },
    );
    assert!(next.is_empty(), "the home's time moved: every calendar again");
}
