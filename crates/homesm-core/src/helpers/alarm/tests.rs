//! The wake-up alarm in a real core, on the test clock (each step at an
//! instant of its own): the weekday's times; skipping a public holiday on a
//! weekday, the home's vacation, the person's own vacation calendar (not
//! another person's) and a school holiday only when chosen; earlier for an
//! early event, never before `earliest`, and only for an event of that
//! person that counts; `skip_next`; a summer-time day and midnight;
//! ringing, snooze and ringing again, stop, and the stop after
//! `ring_for`; the notification's answers; the rights; and the canary: no
//! value and no notification carries an event's title.
//!
//! Instants near the real clock are used only where the calendars' index
//! (a day back to 37 days ahead of it) must hold the events, and then in a
//! zone with no public holidays; the rest are a year or more ahead, so that
//! the helpers' own task, on the real clock, never meets them.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{
    DAY, HOUR, MINUTE, civil_from_days, days_from_civil, now_ms, parse_rfc3339, weekday,
};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{Answer, As, Home, call, home, person, session};
use crate::model::{FIRST_HOME, Right, Rights};

struct Family {
    h: Home,
    amy: String,
    amy_s: String,
    ben: String,
    ben_s: String,
}

/// Amy, an administrator, and Ben, who may control the home but not
/// configure it, in a home in `zone`.
async fn family(zone: &str) -> Family {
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
    {
        let mut m = lock(&c.model);
        m.meta.time_zone = zone.into();
        m.meta.tz = TimeZone::named(zone).unwrap();
    }
    let (amy_s, ben_s) = (session(c, &amy), session(c, &ben));
    Family {
        h,
        amy,
        amy_s,
        ben,
        ben_s,
    }
}

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn every_day(t: &str) -> Json {
    json!({ "mon": t, "tue": t, "wed": t, "thu": t, "fri": t, "sat": t, "sun": t })
}

/// Adds an alarm for `person` as the session `s`, with `extra` settings
/// over 07:00 every day.
async fn add(f: &Family, s: &str, person: &str, extra: Json) -> Answer {
    let mut body =
        json!({ "type": "alarm", "name": "Wake up", "person": person, "times": every_day("07:00") });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    req(&f.h.core, s, "POST", "/devices/helpers", Some(body)).await
}

async fn alarm(f: &Family, extra: Json) -> String {
    let r = add(f, &f.amy_s, &f.amy, extra).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

fn value(c: &Core, id: &str, v: &str) -> Data {
    lock(&c.model)
        .values
        .get(&(id.to_owned(), "main".to_owned(), CAP.to_owned(), v.to_owned()))
        .map(|x| x.data.clone())
        .unwrap_or(Data::Null)
}

fn instant(c: &Core, id: &str, v: &str) -> Option<i64> {
    value(c, id, v).as_str().and_then(parse_rfc3339)
}

fn text(c: &Core, id: &str, v: &str) -> String {
    value(c, id, v).as_str().unwrap_or("").to_owned()
}

fn tz(c: &Core) -> TimeZone {
    c.home_time_zone(FIRST_HOME)
}

fn at(c: &Core, day: i64, h: u32, m: u32) -> i64 {
    tz(c).at_day_time(day, h * 3600 + m * 60)
}

/// A notification as a test reads it: (id, message, importance, the
/// actions' ids, the answer).
type Note = (String, String, String, Vec<String>, Option<String>);

/// The notifications of an alarm's person, oldest first.
fn notes(c: &Core, person: &str) -> Vec<Note> {
    lock(&c.notifications)
        .iter()
        .filter(|n| n.person == person)
        .map(|n| {
            (
                n.id.clone(),
                n.body["message"].as_str().unwrap_or("").to_owned(),
                n.body["importance"].as_str().unwrap_or("").to_owned(),
                n.body["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a["id"].as_str().map(str::to_owned))
                    .collect(),
                n.answered.clone(),
            )
        })
        .collect()
}

/// A device signed in as a person, a wall panel whose person they are as any other.
fn signed_in(c: &Core, person: &str) -> crate::api::Principal {
    let rights = lock(&c.model)
        .people
        .get(person)
        .map(|p| p.rights.clone())
        .unwrap_or_default();
    crate::api::Principal {
        person: person.into(),
        read_all: rights.is_admin(),
        rights,
        token: "t_test".into(),
        kind: "signed_in_device".into(),
        home: FIRST_HOME.into(),
        installation: Right::None,
        building: false,
    }
}

fn this_year() -> i64 {
    civil_from_days(now_ms().div_euclid(DAY)).0
}

/// The first day of a weekday (0 Sunday) on or after a date.
fn on_or_after(y: i64, m: u32, d: u32, wd: u32) -> i64 {
    let mut day = days_from_civil(y, m, d);
    while weekday(day) != wd {
        day += 1;
    }
    day
}

async fn day_events(f: &Family, cal: &str, events: &[Json]) {
    for e in events {
        let r = req(
            &f.h.core,
            &f.amy_s,
            "POST",
            &format!("/calendars/{cal}/events"),
            Some(e.clone()),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
}

/// A calendar made by the session `s`: the home's, or with `owner` theirs.
async fn calendar(f: &Family, s: &str, name: &str, owner: Option<&str>) -> String {
    let mut body = json!({ "name": name });
    if let Some(o) = owner {
        body["owner"] = json!(o);
    }
    let r = req(&f.h.core, s, "POST", "/calendars", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

fn iso(t: i64) -> String {
    homesm_base::time::format_rfc3339(t)
}

fn date(d: i64) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

// ------------------------------------------------------------------ the next ring

#[test]
fn a_day_rings_at_its_time_earlier_for_an_early_event_never_before_earliest() {
    let tz = TimeZone::utc();
    let mut s = Settings {
        kind: KIND.into(),
        person: Some("u_amy".into()),
        times: Some(Times {
            mon: Some("07:00".into()),
            ..Times::default()
        }),
        ..Settings::default()
    };
    normalise(&mut s);
    let monday = on_or_after(2030, 1, 7, 1);
    let day = |kind, first| Day {
        day: monday,
        kind,
        first,
    };
    let t = |h: u32, m: u32| tz.at_day_time(monday, h * 3600 + m * 60);
    let ring = |d: &Day| ring_on(&s, &tz, d);
    assert_eq!(
        ring(&day(DayType::Workday, None)),
        Some(Ring {
            at: t(7, 0),
            why: Why::Time
        })
    );
    // 45 minutes before the first event at 07:30.
    assert_eq!(
        ring(&day(DayType::Workday, Some(t(7, 30)))),
        Some(Ring {
            at: t(6, 45),
            why: Why::EarlyEvent
        })
    );
    // Never before 05:30.
    assert_eq!(
        ring(&day(DayType::Workday, Some(t(5, 50)))),
        Some(Ring {
            at: t(5, 30),
            why: Why::EarlyEvent
        })
    );
    // A later first event never makes it later.
    assert_eq!(
        ring(&day(DayType::Workday, Some(t(10, 0)))).map(|r| r.why),
        Some(Why::Time)
    );
    // The skipped types, and a weekday with no time.
    for k in SKIP {
        assert_eq!(ring(&day(k, None)), None, "{k:?}");
    }
    assert!(ring(&day(DayType::SchoolHoliday, None)).is_some());
    assert!(ring(&day(DayType::HalfDay, None)).is_some());
    let tuesday = Day {
        day: monday + 1,
        kind: DayType::Workday,
        first: None,
    };
    assert_eq!(ring(&tuesday), None);
    // Earlier for events off: the time.
    s.early = Some(None);
    assert_eq!(
        ring_on(&s, &tz, &day(DayType::Workday, Some(t(7, 30)))).map(|r| r.at),
        Some(t(7, 0))
    );
}

#[test]
fn skip_next_drops_the_next_ring_and_names_it() {
    let tz = TimeZone::utc();
    let mut s = Settings {
        kind: KIND.into(),
        person: Some("u_amy".into()),
        times: Some(Times {
            mon: Some("07:00".into()),
            tue: Some("07:00".into()),
            ..Times::default()
        }),
        ..Settings::default()
    };
    normalise(&mut s);
    let monday = on_or_after(2030, 1, 7, 1);
    let days: Vec<Day> = (monday..monday + DAYS_AHEAD)
        .map(|day| Day {
            day,
            kind: DayType::Workday,
            first: None,
        })
        .collect();
    let t = |d: i64| tz.at_day_time(d, 7 * 3600);
    let now = tz.at_day_time(monday, 6 * 3600);
    assert_eq!(plan(&s, &tz, &days, now, false).0.map(|r| r.at), Some(t(monday)));
    assert_eq!(
        plan(&s, &tz, &days, now, true),
        (
            Some(Ring {
                at: t(monday + 1),
                why: Why::Time
            }),
            Some(t(monday))
        )
    );
    // A ring already past today moves on.
    assert_eq!(
        plan(&s, &tz, &days, t(monday), false).0.map(|r| r.at),
        Some(t(monday + 1))
    );
}

#[tokio::test]
async fn it_rings_at_the_weekdays_times() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let id = alarm(
        &f,
        json!({ "times": { "mon": "06:30", "tue": "06:45", "sat": "09:00" } }),
    )
    .await;
    let monday = on_or_after(this_year() + 1, 3, 1, 1);
    refresh_at(c, &id, at(c, monday, 5, 0));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday, 6, 30)));
    assert_eq!(text(c, &id, "why"), "time");
    assert_eq!(
        instant(c, &id, "ahead"),
        Some(at(c, monday, 6, 0)),
        "30 minutes before"
    );
    assert_eq!(text(c, &id, "state"), "off");
    refresh_at(c, &id, at(c, monday, 6, 31));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 1, 6, 45)));
    // No time on Wednesday to Friday: Saturday at 09:00.
    refresh_at(c, &id, at(c, monday + 1, 7, 0));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 5, 9, 0)));
    // The settings say each value, defaults included.
    let s = lock(&c.helpers).settings.get(&id).cloned().unwrap();
    assert_eq!(s.skip.as_deref(), Some(&SKIP[..]));
    assert_eq!(s.early, Some(Some(Early::default())));
    assert_eq!(
        (s.ahead, s.snooze, s.ring_for, s.notify),
        (Some(30), Some(9), Some(30), Some(true))
    );
    // All days off: no next ring.
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "times": {} })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    refresh_at(c, &id, at(c, monday + 1, 8, 0));
    assert_eq!(value(c, &id, "next"), Data::Null);
    assert_eq!(value(c, &id, "why"), Data::Null);
}

#[tokio::test]
async fn a_public_holiday_on_a_weekday_skips_by_its_type_not_by_workday() {
    let f = family("Europe/London").await;
    let c = &f.h.core;
    // A year whose Christmas, a public holiday in Germany, is on a Tuesday
    // to a Thursday, after a working Christmas Eve.
    let y = (this_year() + 1..)
        .find(|y| (2..=4).contains(&weekday(days_from_civil(*y, 12, 25))))
        .unwrap();
    let christmas = days_from_civil(y, 12, 25);
    let types = {
        let m = lock(&c.model);
        cal::day_types(
            c,
            &m,
            FIRST_HOME,
            &Reader::person(f.amy.clone()),
            christmas,
            Some(&f.amy),
        )
    };
    assert!(
        types.contains(&DayType::Workday) && types.contains(&DayType::PublicHoliday),
        "a weekday's public holiday still holds workday: {types:?}"
    );
    let id = alarm(&f, json!({})).await;
    refresh_at(c, &id, at(c, christmas - 1, 12, 0));
    let next = instant(c, &id, "next").unwrap();
    assert!(
        next > at(c, christmas, 23, 59),
        "Christmas skipped, at {}",
        iso(next)
    );
    // The 26th is a public holiday too: the 27th at 07:00.
    assert_eq!(next, at(c, christmas + 2, 7, 0));
    // With nothing skipped it rings on Christmas.
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "skip": [] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    refresh_at(c, &id, at(c, christmas - 1, 12, 0));
    assert_eq!(instant(c, &id, "next"), Some(at(c, christmas, 7, 0)));
}

#[tokio::test]
async fn a_school_holiday_skips_only_when_chosen() {
    let f = family("Europe/London").await;
    let c = &f.h.core;
    let r = req(
        c,
        &f.amy_s,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"], "school": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let y = this_year() + 1;
    let monday = on_or_after(y, 10, 5, 1);
    c.holidays.store.set_school(homesm_holidays::Document::parse(&format!(
            r#"{{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "{y}-01-01",
  "source": {{ "path": "items/homesm.holidays_school_de/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }},
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ {{ "id": "DE-MV", "name": {{ "de": "Mecklenburg-Vorpommern" }} }} ],
  "days": [],
  "periods": [
    {{ "from": "{}", "until": "{}", "areas": ["DE-MV"], "kind": "school", "name": {{ "de": "Herbstferien" }} }}
  ],
  "ahead": "{}-01-06"
}}"#,
            date(monday),
            date(monday + 11),
            y + 1
        )).unwrap());
    let id = alarm(&f, json!({})).await;
    refresh_at(c, &id, at(c, monday, 5, 0));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, monday, 7, 0)),
        "school holidays ring by default"
    );
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "skip": ["vacation", "day_off", "public_holiday", "school_holiday"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    refresh_at(c, &id, at(c, monday, 5, 0));
    // Within the 8 days every day is a school holiday: no ring.
    assert_eq!(value(c, &id, "next"), Data::Null);
    refresh_at(c, &id, at(c, monday + 5, 5, 0));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, monday + 12, 7, 0)),
        "the day after them"
    );
    // A day type other than those five is refused.
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "skip": ["weekend"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}

#[tokio::test]
async fn the_homes_vacation_and_the_persons_own_vacation_calendar_skip_and_anothers_does_not() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let today = tz(c).local_day(now_ms());
    let d1 = today + 1;
    // Amy's vacation calendar holds the third day; Ben's the fourth.
    let amy_away = calendar(&f, &f.amy_s, "Amy away", Some(&f.amy)).await;
    let ben_away = calendar(&f, &f.ben_s, "Ben away", Some(&f.ben)).await;
    for (s, cal, day) in [(&f.amy_s, &amy_away, d1 + 2), (&f.ben_s, &ben_away, d1 + 3)] {
        let r = req(
            c,
            s,
            "PATCH",
            &format!("/calendars/{cal}"),
            Some(json!({ "mark": "vacation" })),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        let r = req(
            c,
            s,
            "POST",
            &format!("/calendars/{cal}/events"),
            Some(json!({ "title": "Away", "all_day": true, "starts": date(day), "ends": date(day) })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    // The home is on holiday the first day.
    crate::presence::set_holiday(
        c,
        FIRST_HOME,
        Some(crate::presence::Holiday {
            from: Some(date(d1)),
            until: date(d1),
            end_on_return: false,
            event: None,
        }),
        None,
    )
    .await
    .unwrap();
    let id = alarm(&f, json!({})).await;
    refresh_at(c, &id, at(c, d1, 0, 1));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 1, 7, 0)),
        "the home's holiday skips"
    );
    refresh_at(c, &id, at(c, d1 + 1, 8, 0));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 3, 7, 0)),
        "her own vacation skips"
    );
    refresh_at(c, &id, at(c, d1 + 3, 6, 0));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 3, 7, 0)),
        "Ben's vacation is not hers"
    );
}

#[tokio::test]
async fn an_early_event_of_hers_that_counts_moves_the_ring_never_before_earliest() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let today = tz(c).local_day(now_ms());
    let d1 = today + 1;
    let amy_cal = calendar(&f, &f.amy_s, "Amy", Some(&f.amy)).await;
    let family_cal = calendar(&f, &f.amy_s, "Family", None).await;
    let ev = |title: &str, day: i64, h: u32, m: u32| json!({ "title": title, "starts": iso(at(c, day, h, m)), "ends": iso(at(c, day, h, m) + HOUR) });
    day_events(
        &f,
        &amy_cal,
        &[
            // The first day: CANARY at 07:30, and another later.
            ev("CANARY-Dentist", d1, 7, 30),
            ev("CANARY-Later", d1, 9, 0),
            // The second: at 06:00, so 05:15, kept to 05:30.
            ev("CANARY-Train", d1 + 1, 6, 0),
            // The fourth: cancelled, free, all day: none counts.
            {
                let mut e = ev("CANARY-Cancelled", d1 + 3, 6, 0);
                e["status"] = json!("cancelled");
                e
            },
            {
                let mut e = ev("CANARY-Free", d1 + 3, 6, 15);
                e["busy"] = json!(false);
                e
            },
            json!({ "title": "CANARY-All-day", "all_day": true, "starts": date(d1 + 3), "ends": date(d1 + 3) }),
        ],
    )
    .await;
    // The third: an event of Ben's alone in the family's calendar.
    let mut bens = ev("CANARY-Ben", d1 + 2, 6, 0);
    bens["people"] = json!([f.ben]);
    day_events(&f, &family_cal, &[bens]).await;
    let id = alarm(&f, json!({})).await;
    refresh_at(c, &id, at(c, d1, 0, 1));
    assert_eq!(instant(c, &id, "next"), Some(at(c, d1, 6, 45)));
    assert_eq!(text(c, &id, "why"), "early_event");
    assert_eq!(instant(c, &id, "ahead"), Some(at(c, d1, 6, 15)));
    // It rings then, and its notification says the time alone.
    refresh_at(c, &id, at(c, d1, 6, 45));
    assert_eq!(text(c, &id, "state"), "ringing");
    let n = notes(c, &f.amy);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].1, "Time to get up: 06:45");
    refresh_at(c, &id, at(c, d1, 6, 50));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 1, 5, 30)),
        "never before 05:30"
    );
    assert_eq!(text(c, &id, "why"), "early_event");
    refresh_at(c, &id, at(c, d1 + 2, 0, 1));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 2, 7, 0)),
        "Ben's event is not hers"
    );
    assert_eq!(text(c, &id, "why"), "time");
    refresh_at(c, &id, at(c, d1 + 3, 0, 1));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, d1 + 3, 7, 0)),
        "cancelled, free and all-day events do not count"
    );
    // Earlier for events off: her own time.
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "early": null })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["helper"]["early"], Json::Null, "{}", r.json);
    refresh_at(c, &id, at(c, d1 + 1, 0, 1));
    assert_eq!(instant(c, &id, "next"), Some(at(c, d1 + 1, 7, 0)));
    // The canary: no value, no notification and nothing of the device
    // carries an event's title.
    let values = format!(
        "{:?}",
        lock(&c.model)
            .values
            .iter()
            .filter(|(k, _)| k.0 == id)
            .collect::<Vec<_>>()
    );
    assert!(!values.contains("CANARY"), "{values}");
    let all: String = lock(&c.notifications)
        .iter()
        .map(|n| n.body.to_string())
        .collect();
    assert!(!all.contains("CANARY"), "{all}");
    for s in [&f.amy_s, &f.ben_s] {
        let r = req(c, s, "GET", &format!("/devices/{id}"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert!(!r.json.to_string().contains("CANARY"), "{}", r.json);
    }
}

#[tokio::test]
async fn skip_next_drops_one_ring_and_clears_itself() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let id = alarm(&f, json!({})).await;
    let monday = on_or_after(this_year() + 1, 4, 1, 1);
    refresh_at(c, &id, at(c, monday, 5, 0));
    let cause = Cause::system();
    let skip = |on: bool| BTreeMap::from([("skip_next".to_owned(), Data::Bool(on))]);
    command_at(c, &id, "skip", &skip(true), &cause, at(c, monday, 5, 1)).unwrap();
    assert_eq!(value(c, &id, "skip_next"), Data::Bool(true));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 1, 7, 0)));
    // Its time passes without a ring, and it clears.
    refresh_at(c, &id, at(c, monday, 7, 0));
    assert_eq!(text(c, &id, "state"), "off");
    assert_eq!(value(c, &id, "skip_next"), Data::Bool(false));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 1, 7, 0)));
    assert!(notes(c, &f.amy).is_empty());
    // Set and taken back.
    command_at(c, &id, "skip", &skip(true), &cause, at(c, monday, 8, 0)).unwrap();
    command_at(c, &id, "skip", &skip(false), &cause, at(c, monday, 8, 1)).unwrap();
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 1, 7, 0)));
    assert!(command_at(c, &id, "skip", &BTreeMap::new(), &cause, at(c, monday, 8, 2)).is_err());
}

#[tokio::test]
async fn a_summer_time_day_rings_at_its_local_time_and_is_worked_out_at_the_change() {
    let f = family("Europe/London").await;
    let c = &f.h.core;
    let y = this_year() + 1;
    // The last Sunday of March: 01:00 becomes 02:00, at 01:00 UTC.
    let mut sunday = days_from_civil(y, 3, 31);
    while weekday(sunday) != 0 {
        sunday -= 1;
    }
    let change = tz(c).at_day_time(sunday, 0) + HOUR;
    assert_eq!(tz(c).offset_at(change - 1), 0);
    assert_eq!(tz(c).offset_at(change), 3600);
    // Nothing skipped: Easter may fall on that Sunday.
    let id = alarm(
        &f,
        json!({ "times": { "sun": "01:30", "mon": "07:00" }, "skip": [] }),
    )
    .await;
    refresh_at(c, &id, at(c, sunday - 1, 12, 0));
    // 01:30 does not exist that day: 02:30 summer time.
    assert_eq!(instant(c, &id, "next"), Some(change + 30 * MINUTE));
    refresh_at(c, &id, at(c, sunday, 0, 30));
    assert_eq!(
        lock(&c.helpers).due.get(&id).copied(),
        Some(change),
        "worked out at the change"
    );
    refresh_at(c, &id, change);
    refresh_at(c, &id, change + 31 * MINUTE);
    let next = instant(c, &id, "next").unwrap();
    assert_eq!(
        next,
        parse_rfc3339(&format!("{}T06:00:00Z", date(sunday + 1))).unwrap(),
        "07:00 summer time"
    );
}

#[tokio::test]
async fn it_is_worked_out_at_midnight() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let id = alarm(&f, json!({ "times": { "mon": "07:00" } })).await;
    let monday = on_or_after(this_year() + 1, 5, 1, 1);
    refresh_at(c, &id, at(c, monday - 1, 23, 0));
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday, 7, 0)));
    assert_eq!(lock(&c.helpers).due.get(&id).copied(), Some(at(c, monday, 0, 0)));
    refresh_at(c, &id, at(c, monday, 0, 0));
    assert_eq!(lock(&c.helpers).due.get(&id).copied(), Some(at(c, monday, 7, 0)));
    // After its ring, a week on: the eighth day is looked at.
    refresh_at(c, &id, at(c, monday, 7, 0));
    let cause = Cause::system();
    command_at(c, &id, "stop", &BTreeMap::new(), &cause, at(c, monday, 7, 1)).unwrap();
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 7, 7, 0)));
}

// ------------------------------------------------------------------ ringing

#[tokio::test]
async fn it_rings_snoozes_rings_again_stops_and_stops_by_itself() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let id = alarm(&f, json!({})).await;
    let monday = on_or_after(this_year() + 1, 6, 1, 1);
    let cause = Cause::system();
    let none = BTreeMap::new();
    refresh_at(c, &id, at(c, monday, 6, 0));
    assert_eq!(
        command_at(c, &id, "snooze", &none, &cause, at(c, monday, 6, 1))
            .unwrap_err()
            .status,
        StatusCode::CONFLICT,
        "nothing rings to snooze"
    );
    let mut bus = c.bus.subscribe();
    refresh_at(c, &id, at(c, monday, 7, 0));
    assert_eq!(text(c, &id, "state"), "ringing");
    // Every device signed in as Amy gets it, a wall panel whose person she is too; Ben's none.
    let topics = std::collections::BTreeSet::new();
    let (mut to_amy, mut to_ben) = (0, 0);
    while let Ok(ev) = bus.try_recv() {
        if !matches!(ev.topic, crate::events::Topic::Notification { .. }) {
            continue;
        }
        to_amy += usize::from(crate::ws::route(c, &signed_in(c, &f.amy), &topics, &ev).is_some());
        to_ben += usize::from(crate::ws::route(c, &signed_in(c, &f.ben), &topics, &ev).is_some());
    }
    assert_eq!((to_amy, to_ben), (1, 0));
    assert_eq!(
        instant(c, &id, "next"),
        Some(at(c, monday + 1, 7, 0)),
        "the next one is tomorrow's"
    );
    let n = notes(c, &f.amy);
    assert_eq!(n.len(), 1);
    let (first, message, importance, actions, answered) = n[0].clone();
    assert_eq!(message, "Time to get up: 07:00");
    assert_eq!(importance, "high", "never quieted by quiet hours");
    assert_eq!(actions, vec!["snooze", "stop"]);
    assert_eq!(answered, None);
    assert!(notes(c, &f.ben).is_empty(), "the alarm's person alone");
    command_at(c, &id, "snooze", &none, &cause, at(c, monday, 7, 1)).unwrap();
    assert_eq!(text(c, &id, "state"), "snoozed");
    assert_eq!(instant(c, &id, "snoozed_until"), Some(at(c, monday, 7, 10)));
    assert_eq!(notes(c, &f.amy)[0].4.as_deref(), Some("snooze"));
    // Rings again with a new notification in place of the old.
    refresh_at(c, &id, at(c, monday, 7, 9));
    assert_eq!(text(c, &id, "state"), "snoozed");
    refresh_at(c, &id, at(c, monday, 7, 10));
    assert_eq!(text(c, &id, "state"), "ringing");
    assert_eq!(value(c, &id, "snoozed_until"), Data::Null);
    let n = notes(c, &f.amy);
    assert_eq!(n.len(), 2);
    assert_ne!(n[1].0, first);
    assert_eq!(n[1].4, None);
    command_at(c, &id, "stop", &none, &cause, at(c, monday, 7, 11)).unwrap();
    assert_eq!(text(c, &id, "state"), "off");
    assert_eq!(notes(c, &f.amy)[1].4.as_deref(), Some("stop"), "marked done");
    assert_eq!(instant(c, &id, "next"), Some(at(c, monday + 1, 7, 0)));
    // Tried out: a real ring, which stops by itself after 30 minutes.
    command_at(c, &id, "ring", &none, &cause, at(c, monday, 12, 0)).unwrap();
    assert_eq!(text(c, &id, "state"), "ringing");
    assert_eq!(notes(c, &f.amy).len(), 3);
    refresh_at(c, &id, at(c, monday, 12, 29));
    assert_eq!(text(c, &id, "state"), "ringing");
    assert_eq!(
        lock(&c.helpers).due.get(&id).copied(),
        Some(at(c, monday, 12, 30))
    );
    refresh_at(c, &id, at(c, monday, 12, 30));
    assert_eq!(text(c, &id, "state"), "off");
    assert_eq!(notes(c, &f.amy)[2].4.as_deref(), Some("dismissed"));
    // Kept in home.db as it runs.
    command_at(c, &id, "ring", &none, &cause, at(c, monday, 13, 0)).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let id2 = id.clone();
    let kept: String =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT state FROM helper WHERE device = ?1", params![id2], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let run: Run = serde_json::from_str(&kept).unwrap();
    assert_eq!(run.state, State::Ringing);
    assert_eq!(run.since, Some(at(c, monday, 13, 0)));
    // With notify off it rings without a notification.
    let r = req(
        c,
        &f.amy_s,
        "PATCH",
        &format!("/devices/{id}/helper"),
        Some(json!({ "notify": false })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    command_at(c, &id, "stop", &none, &cause, at(c, monday, 13, 1)).unwrap();
    refresh_at(c, &id, at(c, monday + 1, 7, 0));
    assert_eq!(text(c, &id, "state"), "ringing");
    assert_eq!(notes(c, &f.amy).len(), 4);
}

#[tokio::test]
async fn its_notification_is_answered_through_answer_by() {
    let f = family("UTC").await;
    let c = &f.h.core;
    let id = alarm(&f, json!({})).await;
    let monday = on_or_after(this_year() + 1, 7, 1, 1);
    refresh_at(c, &id, at(c, monday, 6, 0));
    refresh_at(c, &id, at(c, monday, 7, 0));
    let note = notes(c, &f.amy)[0].0.clone();
    // Ben cannot answer Amy's notification.
    let r = req(
        c,
        &f.ben_s,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": "stop" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    let r = req(
        c,
        &f.amy_s,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": "snooze" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(text(c, &id, "state"), "snoozed");
    assert_eq!(notes(c, &f.amy)[0].4.as_deref(), Some("snooze"));
    refresh_at(c, &id, now_ms() + 10 * MINUTE);
    assert_eq!(text(c, &id, "state"), "ringing");
    let note = notes(c, &f.amy)[1].0.clone();
    let r = req(
        c,
        &f.amy_s,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": "stop" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(text(c, &id, "state"), "off");
    // Dismissing it stops it too. (The answers were on the real clock.)
    refresh_at(c, &id, at(c, monday + 1, 6, 0));
    refresh_at(c, &id, at(c, monday + 1, 7, 0));
    let note = notes(c, &f.amy)[2].0.clone();
    let r = req(
        c,
        &f.amy_s,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({})),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(text(c, &id, "state"), "off");
    // A removed alarm's ring is marked done.
    refresh_at(c, &id, at(c, monday + 2, 6, 0));
    refresh_at(c, &id, at(c, monday + 2, 7, 0));
    let r = req(c, &f.amy_s, "DELETE", &format!("/devices/{id}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(notes(c, &f.amy)[3].4.as_deref(), Some("dismissed"));
}

// ------------------------------------------------------------------ rights

#[tokio::test]
async fn a_person_sets_their_own_alarm_an_administrator_anyones_and_others_only_see_it() {
    let f = family("UTC").await;
    let c = &f.h.core;
    // Ben may not configure the home: his own alarm only.
    let r = add(&f, &f.ben_s, &f.amy, json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = add(&f, &f.ben_s, &f.ben, json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let bens = r.json["id"].as_str().unwrap().to_owned();
    let anas = alarm(&f, json!({})).await;
    let patch = |s: &str, id: &str, body: Json| {
        let (s, id) = (s.to_owned(), id.to_owned());
        async move { req(c, &s, "PATCH", &format!("/devices/{id}/helper"), Some(body)).await }
    };
    let snooze = |s: &str, id: &str| {
        let (s, id) = (s.to_owned(), id.to_owned());
        async move {
            req(
                c,
                &s,
                "POST",
                &format!("/devices/{id}/command"),
                Some(json!({ "part": "main", "capability": "alarm", "command": "skip", "args": { "skip_next": true } })),
            )
            .await
        }
    };
    // His own: he changes and commands it.
    assert_eq!(
        patch(&f.ben_s, &bens, json!({ "snooze": 5 })).await.status,
        StatusCode::OK
    );
    let r = snooze(&f.ben_s, &bens).await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(value(c, &bens, "skip_next"), Data::Bool(true));
    // Amy's: he sees it, and changes or commands nothing of it.
    let r = req(c, &f.ben_s, "GET", &format!("/devices/{anas}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = patch(&f.ben_s, &anas, json!({ "snooze": 5 })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = snooze(&f.ben_s, &anas).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert_eq!(value(c, &anas, "skip_next"), Data::Bool(false));
    // The administrator changes and commands his.
    assert_eq!(
        patch(&f.amy_s, &bens, json!({ "snooze": 15 })).await.status,
        StatusCode::OK
    );
    let r = snooze(&f.amy_s, &bens).await;
    assert!(r.status.is_success(), "{}", r.json);
    // Its person stays; at most four a person.
    let r = patch(&f.amy_s, &bens, json!({ "person": f.amy })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    for _ in 0..3 {
        assert_eq!(
            add(&f, &f.ben_s, &f.ben, json!({})).await.status,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        add(&f, &f.ben_s, &f.ben, json!({})).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // A person of the home only.
    let r = add(&f, &f.amy_s, "u_nobody", json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
}
