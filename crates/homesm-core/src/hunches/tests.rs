//! Hunches: the finder against made-up history (a habit at about the same
//! time on most days, on weekdays only, too few or too scattered days; a
//! command after arriving, after dark only; a light usually off by a time,
//! one left on all night too often; locks never), and against a core of its
//! own: worked out from what its history holds, a light found still on at
//! its time and gone when it goes off, answers that hide one, and the rule
//! each would be.

use std::collections::BTreeSet;

use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::json;

use super::find::{self, Input, Kind};
use super::*;

fn tz() -> TimeZone {
    TimeZone::named("Europe/London").unwrap_or_else(TimeZone::utc)
}

/// Tuesday 24 November 2026, 03:30 in London (GMT, UTC).
fn now() -> i64 {
    parse_rfc3339("2026-11-24T03:30:00Z").unwrap_or_default()
}

/// Local midnight of the day `back` days before `now`, in milliseconds UTC.
fn midnight(back: i64) -> i64 {
    let tz = tz();
    tz.at_day_time(tz.local_day(now()) - back, 0)
}

fn cmd(device: &str, command: &str) -> Cmd {
    Cmd {
        device: device.into(),
        part: "main".into(),
        capability: "onoff".into(),
        command: command.into(),
    }
}

fn by_amy(device: &str, command: &str) -> Seen {
    Seen::Command {
        cmd: cmd(device, command),
        person: "u_amy".into(),
    }
}

fn run(entries: &mut [(i64, Seen)], lights: &[&str]) -> Vec<Found> {
    entries.sort_by_key(|(t, _)| *t);
    let lights: BTreeSet<(String, String)> = lights
        .iter()
        .map(|d| (d.to_string(), "main".to_owned()))
        .collect();
    let protected: BTreeSet<(String, String)> = [("d_door".to_owned(), "main".to_owned())].into();
    let tz = tz();
    find::find(&Input {
        entries,
        tz: &tz,
        location: Some((51.51, -0.13)),
        now: now(),
        lights: &lights,
        protected: &protected,
    })
}

#[test]
fn the_same_command_at_about_the_same_time() {
    // The kettle on at about 07:00 on 12 of the last 14 days, a minute or
    // ten either side; once at noon besides.
    let mut e: Vec<(i64, Seen)> = (1..=14)
        .filter(|d| *d != 3 && *d != 9)
        .map(|d| {
            (
                midnight(d) + 7 * HOUR + (d % 5 - 2) * 5 * MINUTE,
                by_amy("d_kettle", "turn_on"),
            )
        })
        .collect();
    e.push((midnight(4) + 12 * HOUR, by_amy("d_kettle", "turn_on")));
    let found = run(&mut e, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let f = &found[0];
    assert_eq!(f.kind, Kind::Daily);
    assert_eq!((f.seen, f.of), (12, 14));
    assert_eq!(f.at, Some(7 * 3600));
    assert!(!f.weekdays);
    assert_eq!(f.key(), "daily|d_kettle|main|onoff|turn_on");
}

#[test]
fn weekdays_only_too_few_days_and_too_scattered() {
    // The radio at 06:40 on every weekday of the last two weeks: weekdays.
    let mut e: Vec<(i64, Seen)> = (1..=14)
        .filter(|d| (1..=5).contains(&homesm_base::time::weekday(tz().local_day(now()) - d)))
        .map(|d| (midnight(d) + 6 * HOUR + 40 * MINUTE, by_amy("d_radio", "turn_on")))
        .collect();
    // The fan on 4 days only: too few.
    e.extend((1..=4).map(|d| (midnight(d) + 20 * HOUR, by_amy("d_fan", "turn_on"))));
    // The lamp every day, at a different hour each day: too scattered.
    e.extend((1..=14).map(|d| (midnight(d) + (8 + d) * HOUR, by_amy("d_lamp", "turn_on"))));
    let found = run(&mut e, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].weekdays);
    assert_eq!((found[0].seen, found[0].of), (10, 10));
    assert_eq!(found[0].at, Some(6 * 3600 + 40 * 60));
}

#[test]
fn a_command_soon_after_coming_home_after_dark() {
    let mut e = Vec::new();
    for d in 1..=10 {
        // Home at 18:30 (dark in November) on even days, at 12:00 on odd
        // days; the hall light on two minutes after the dark arrivals only.
        if d % 2 == 0 {
            let t = midnight(d) + 18 * HOUR + 30 * MINUTE;
            e.push((
                t,
                Seen::Arrival {
                    person: "u_amy".into(),
                },
            ));
            e.push((t + 2 * MINUTE, by_amy("d_hall", "turn_on")));
        } else {
            e.push((
                midnight(d) + 12 * HOUR,
                Seen::Arrival {
                    person: "u_amy".into(),
                },
            ));
        }
        // Bo turns on the hall light at noon: not Amy's habit.
        e.push((
            midnight(d) + 12 * HOUR + MINUTE,
            Seen::Command {
                cmd: cmd("d_hall", "turn_on"),
                person: "u_bo".into(),
            },
        ));
    }
    let found: Vec<Found> = run(&mut e, &[])
        .into_iter()
        .filter(|f| f.kind == Kind::AfterArrival)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    let f = &found[0];
    assert!(f.after_dark);
    assert_eq!(f.person.as_deref(), Some("u_amy"));
    assert_eq!((f.seen, f.of), (5, 5));
}

#[test]
fn a_light_usually_off_by_a_time() {
    let mut e = Vec::new();
    for d in 1..=10 {
        // On at 19:00; off at 22:50 to 23:10, but left on all night once.
        let on = midnight(d) + 19 * HOUR;
        e.push((
            on,
            Seen::Light {
                device: "d_porch".into(),
                part: "main".into(),
                on: true,
            },
        ));
        if d != 4 {
            let off = midnight(d) + 22 * HOUR + 50 * MINUTE + (d % 3) * 10 * MINUTE;
            e.push((
                off,
                Seen::Light {
                    device: "d_porch".into(),
                    part: "main".into(),
                    on: false,
                },
            ));
        } else {
            let off = midnight(d - 1) + 7 * HOUR;
            e.push((
                off,
                Seen::Light {
                    device: "d_porch".into(),
                    part: "main".into(),
                    on: false,
                },
            ));
        }
        // A light that stays on until 02:00 most nights is not usually off.
        e.push((
            on,
            Seen::Light {
                device: "d_garden".into(),
                part: "main".into(),
                on: true,
            },
        ));
        if d % 3 == 0 {
            e.push((
                midnight(d) + 21 * HOUR,
                Seen::Light {
                    device: "d_garden".into(),
                    part: "main".into(),
                    on: false,
                },
            ));
        } else {
            e.push((
                midnight(d - 1) + 7 * HOUR,
                Seen::Light {
                    device: "d_garden".into(),
                    part: "main".into(),
                    on: false,
                },
            ));
        }
    }
    let found = run(&mut e, &["d_porch", "d_garden"]);
    let porch: Vec<&Found> = found.iter().filter(|f| f.cmd.device == "d_porch").collect();
    assert_eq!(porch.len(), 1, "{found:?}");
    let f = porch[0];
    assert_eq!(f.kind, Kind::LeftOn);
    assert_eq!(
        f.at,
        Some(23 * 3600 + 10 * 60),
        "off by 23:10 on 80 % of the evenings"
    );
    assert_eq!(f.check_at, Some(23 * 3600 + 40 * 60));
    assert_eq!(f.of, 10);
    assert!(f.seen >= 8);
    assert!(
        !found
            .iter()
            .any(|f| f.cmd.device == "d_garden" && f.kind == Kind::LeftOn),
        "{found:?}"
    );
}

#[test]
fn locks_are_never_suggested() {
    let mut e: Vec<(i64, Seen)> = (1..=14)
        .map(|d| {
            (
                midnight(d) + 22 * HOUR,
                Seen::Command {
                    cmd: Cmd {
                        device: "d_lock".into(),
                        part: "main".into(),
                        capability: "lock".into(),
                        command: "lock".into(),
                    },
                    person: "u_amy".into(),
                },
            )
        })
        .collect();
    e.extend((1..=14).map(|d| (midnight(d) + 22 * HOUR, by_amy("d_door", "turn_on"))));
    assert!(run(&mut e, &[]).is_empty());
}

// ------------------------------------------------------------------ a core of its own

use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;
use axum::http::StatusCode;
use homesm_protocol as proto;

/// A device of the simulated module with on and off, of a kind.
fn device(core: &Arc<Core>, id: &str, kind: &str) -> String {
    core.module_devices(
        "sim",
        vec![
            proto::Device::new(
                id,
                vec![proto::Identifier::new("mac", id)],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("onoff")],
                )],
            )
            .kind(kind),
        ],
        false,
    );
    lock(&core.model).by_module[&("sim".to_owned(), id.to_owned())].clone()
}

fn report(core: &Arc<Core>, id: &str, on: bool) {
    core.module_readings(
        "sim",
        vec![proto::Reading::new(id, "main", "onoff", "on", Data::Bool(on))],
    );
}

#[tokio::test]
async fn worked_out_from_the_history_shown_and_answered() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    // Two weeks of the kettle at 07:00, by Amy, in the activity log.
    let kettle = device(core, "kettle", "plug");
    let tz = lock(&core.model).tz_of(crate::model::FIRST_HOME).clone();
    let today = tz.local_day(now_ms());
    {
        let mut hist = lock(&core.history);
        for d in 1..=14 {
            let t = tz.at_day_time(today - d, 7 * 3600);
            let cause = homesm_base::Cause::new(homesm_base::CauseBy::Person, &amy);
            hist.activity(
                t,
                "command",
                (Some(&kettle), Some("main"), Some("onoff"), Some("turn_on")),
                Some(&json!({ "command": "turn_on", "args": {} })),
                Some("confirmed"),
                Some(&cause),
                None,
                crate::model::FIRST_HOME,
            );
        }
    }
    core.flush(true).await;
    let r = call(core, As::Cookie(&s), None, "POST", "/hunches/look", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let list = r.json["hunches"].as_array().cloned().unwrap_or_default();
    assert_eq!(list.len(), 1, "{}", r.json);
    let hunch = &list[0];
    assert_eq!(hunch["kind"], "daily");
    assert_eq!(hunch["at"], "07:00");
    assert_eq!(hunch["seen"], 14);
    assert_eq!(hunch["rule"]["when"][0]["at"], "07:00");
    assert_eq!(hunch["rule"]["then"][0]["command"], "turn_on");
    // The rule it would be passes the core's check.
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/check",
        Some(hunch["rule"].clone()),
        &[],
    )
    .await;
    assert!(
        r.json["problems"].as_array().is_none_or(|p| p.is_empty()),
        "{}",
        r.json
    );
    // What Amy uses most in the morning, worked out with them.
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/people/{amy}/often-used"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["days"], 14, "{}", r.json);
    assert_eq!(
        r.json["morning"],
        json!([{ "device": kettle, "part": "main", "uses": 14 }]),
        "{}",
        r.json
    );
    assert_eq!(r.json["evening"], json!([]), "{}", r.json);
    assert!(r.json["worked_out"].is_string(), "{}", r.json);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        "/people/u_nobody/often-used",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Again within a minute: refused.
    let r = call(core, As::Cookie(&s), None, "POST", "/hunches/look", None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Not now hides it.
    let id = hunch["id"].as_str().unwrap_or_default().to_owned();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/hunches/{id}/answer"),
        Some(json!({ "answer": "not_now" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = call(core, As::Cookie(&s), None, "GET", "/hunches", None, &[]).await;
    assert_eq!(r.json["hunches"], json!([]), "{}", r.json);
    // A person who may not configure the home does not see them.
    let mut look = Rights::administrator();
    look.home = crate::model::Right::Control;
    let bo = person(core, "bo", look).await;
    let r = call(
        core,
        As::Cookie(&session(core, &bo)),
        None,
        "GET",
        "/hunches",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Bo reads his own, with nothing yet.
    let r = call(
        core,
        As::Cookie(&session(core, &bo)),
        None,
        "GET",
        &format!("/people/{bo}/often-used"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["days"], 0, "{}", r.json);
}

#[tokio::test]
async fn a_light_still_on_at_its_time() {
    let h = home().await;
    let core = &h.core;
    let lamp = device(core, "porch", "light");
    let key = format!("left_on|{lamp}|main");
    // Its time ten minutes ago, home time.
    let at = lock(&core.model)
        .tz_of(crate::model::FIRST_HOME)
        .civil(now_ms() - 10 * MINUTE)
        .seconds_of_day();
    {
        let mut m = lock(&core.model);
        let hh = m
            .hunches
            .homes
            .entry(crate::model::FIRST_HOME.to_owned())
            .or_default();
        hh.worked_out = Some(now_ms() - HOUR);
        hh.kept = vec![Kept {
            kind: "left_on".into(),
            device: lamp.clone(),
            part: "main".into(),
            capability: "onoff".into(),
            command: "turn_off".into(),
            at: Some(at),
            weekdays: false,
            person: None,
            after_dark: false,
            seen: 9,
            of: 10,
            check_at: Some(at),
            key: key.clone(),
        }];
    }
    // Off at its time: nothing.
    report(core, "porch", false);
    look_at_lights(core, now_ms());
    assert!(
        lock(&core.model).hunches.homes[crate::model::FIRST_HOME]
            .live
            .is_empty()
    );
    // On at its time (as the next day): a hunch, gone when the light goes off.
    {
        let mut m = lock(&core.model);
        if let Some(hh) = m.hunches.homes.get_mut(crate::model::FIRST_HOME) {
            hh.looked.clear();
        }
    }
    report(core, "porch", true);
    look_at_lights(core, now_ms());
    let json = list_json(&lock(&core.model), crate::model::FIRST_HOME, now_ms());
    assert_eq!(json["hunches"][0]["kind"], "left_on", "{json}");
    assert!(json["hunches"][0]["since"].is_string());
    assert_eq!(json["hunches"][0]["rule"]["if"]["args"][1]["bool"], true);
    report(core, "porch", false);
    assert!(
        lock(&core.model).hunches.homes[crate::model::FIRST_HOME]
            .live
            .is_empty()
    );
    let _ = key;
}
