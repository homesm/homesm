//! Calendars for rules in a real core: day types from the home's holidays
//! (C4's data through `trait Holidays`), a time trigger on day types and a
//! schedule's variants on them, and a fired mark that survives `kill -9`.

use std::io::BufRead;
use std::sync::Arc;

use homesm_base::time::{DAY, MINUTE, days_from_civil, now_ms, parse_rfc3339};
use homesm_rules::calendar::{CalInfo, CalItem, Detail};
use homesm_rules::{DayType, DocKind, Engine, Home, Limits, Reader};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;
#[allow(unused_imports)]
use homesm_holidays::Holidays as _;

async fn a_home() -> (crate::api::tests::Home, String) {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let s = session(&h.core, &amy);
    // The home's holiday area is the country of its time zone until an
    // administrator chooses one. (PUT /holidays/settings/home answers 500 on
    // this base: `holidays.changed` has no version in changes.rs.)
    lock(&h.core.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    (h, s)
}

#[tokio::test]
async fn day_types_come_from_the_homes_holidays() {
    let (h, _) = a_home().await;
    let core = &h.core;
    let m = lock(&core.model);
    let home = crate::model::FIRST_HOME;
    let r = Reader::default();
    // 25 December 2026, a Friday: Christmas.
    let christmas = days_from_civil(2026, 12, 25);
    assert!(day_types(core, &m, home, &r, christmas, None).contains(&DayType::PublicHoliday));
    assert_eq!(
        homesm_rules::calendar::day_type_of(&day_types(core, &m, home, &r, christmas, None)),
        DayType::PublicHoliday
    );
    // Saturday 28 November 2026, and Monday 30 November, a workday.
    assert_eq!(
        day_types(core, &m, home, &r, days_from_civil(2026, 11, 28), None),
        vec![DayType::Weekend]
    );
    assert_eq!(
        day_types(core, &m, home, &r, days_from_civil(2026, 11, 30), None),
        vec![DayType::Workday]
    );
}

#[tokio::test]
async fn the_weekend_is_the_homes_countrys() {
    let (h, _) = a_home().await;
    let core = &h.core;
    let riyadh = homesm_base::tz::TimeZone::named("Asia/Riyadh").unwrap();
    lock(&core.model).meta.tz = riyadh.clone();
    let home = crate::model::FIRST_HOME;
    let friday = days_from_civil(2027, 2, 5);
    let m = lock(&core.model);
    let types: Vec<DayType> = (friday..friday + 3)
        .flat_map(|day| day_types(core, &m, home, &Reader::default(), day, None))
        .collect();
    assert_eq!(types, [DayType::Weekend, DayType::Weekend, DayType::Workday]);
    drop(m);
    // An event repeated on workdays only leaves out Friday, not Sunday.
    let at = |day: i64| riyadh.at_day_time(day, 0);
    let skips = crate::calendars::Skips::of(core, home, at(friday), at(friday + 3));
    assert!(skips.skips(Some("workdays_only"), friday));
    assert!(!skips.skips(Some("workdays_only"), friday + 2));
}

#[tokio::test]
async fn a_time_trigger_on_public_holidays_waits_for_the_next_one() {
    let (h, s) = a_home().await;
    let core = &h.core;
    let doc = json!({ "format": 1, "type": "rule", "id": "lie_in", "name": "Lie in", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "08:00", "days": ["public_holiday"] }],
        "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": "a free day" }] }] });
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/rules",
        Some(doc),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    let next = super::super::next_wake(core).expect("a wake");
    let m = lock(&core.model);
    let tz = m.tz_of(crate::model::FIRST_HOME).clone();
    let day = tz.local_day(next);
    let r = Reader::default();
    assert!(day_types(core, &m, crate::model::FIRST_HOME, &r, day, None).contains(&DayType::PublicHoliday));
    for d in tz.local_day(now_ms()) + 1..day {
        assert!(
            !day_types(core, &m, crate::model::FIRST_HOME, &r, d, None).contains(&DayType::PublicHoliday),
            "no public holiday before it"
        );
    }
    assert_eq!(tz.civil(next).hour, 8);
}

#[tokio::test]
async fn a_schedules_variant_holds_on_its_day_type() {
    let (h, _) = a_home().await;
    let core = &h.core;
    let settings: crate::helpers::Settings = serde_json::from_value(json!({
        "type": "schedule",
        "weekly": [{ "days": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"], "from": "06:00", "to": "22:00" }],
        "variants": [
            { "day_type": "public_holiday", "weekly": [] },
            { "day_type": "weekend", "weekly": [{ "days": ["sat", "sun"], "from": "08:00", "to": "23:30" }] }
        ]
    }))
    .unwrap();
    let tz = core.device_time_zone("d_none");
    let at = |d: i64, h: u32| tz.at_day_time(d, h * 3600);
    let on = |t: i64| crate::helpers::schedule_on_for_tests(core, "d_none", &settings, t);
    let christmas = days_from_civil(2026, 12, 25);
    let friday = days_from_civil(2026, 12, 18);
    let saturday = days_from_civil(2026, 12, 19);
    assert!(on(at(friday, 10)), "a workday has its own periods");
    assert!(!on(at(christmas, 10)), "a public holiday keeps it off");
    assert!(
        !on(at(saturday, 7)) && on(at(saturday, 23)),
        "a weekend has its variant"
    );
    let next =
        crate::helpers::schedule_next_for_tests(core, "d_none", &settings, at(christmas - 1, 21)).unwrap();
    assert!(next <= at(christmas - 1, 22));
}

/// A home with one calendar and one event, for the engine alone.
struct OneEvent {
    tz: homesm_base::tz::TimeZone,
    starts: i64,
}

impl Home for OneEvent {
    fn device(&self, id: &str) -> Option<homesm_rules::DeviceInfo> {
        (id == "d_family").then(|| homesm_rules::DeviceInfo {
            id: id.into(),
            name: "Family".into(),
            kind: "calendar".into(),
            place: None,
            parts: vec![homesm_rules::PartInfo {
                id: "main".into(),
                kind: None,
                capabilities: vec![homesm_rules::PartCap {
                    capability: "calendar".into(),
                    values: vec!["event".into()],
                    features: vec!["write".into()],
                    limits: Default::default(),
                }],
            }],
            online: true,
            firmware_too_old: false,
        })
    }
    fn device_ids(&self) -> Vec<String> {
        vec!["d_family".into()]
    }
    fn place(&self, _: &str) -> Option<homesm_rules::PlaceInfo> {
        None
    }
    fn place_contains(&self, _: &str, _: &str) -> bool {
        false
    }
    fn value(&self, _: &str, _: &str, _: &str, _: &str) -> Option<homesm_rules::Current> {
        None
    }
    fn history(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: homesm_rules::Stat,
        _: i64,
        _: i64,
    ) -> Option<f64> {
        None
    }
    fn person(&self, id: &str) -> Option<homesm_rules::PersonInfo> {
        (id == "u_amy").then(|| homesm_rules::PersonInfo {
            id: id.into(),
            name: "Amy".into(),
            home: Some(true),
            asleep: false,
            role: homesm_rules::Role::Resident,
            tracked: true,
            signs_in: true,
            zone: None,
        })
    }
    fn person_ids(&self) -> Vec<String> {
        vec!["u_amy".into()]
    }
    fn time_zone(&self) -> homesm_base::tz::TimeZone {
        self.tz.clone()
    }
    fn location(&self) -> Option<(f64, f64)> {
        None
    }
    fn calendar_items(&self, _: &Reader, _: &[String], from: i64, to: i64) -> Vec<CalItem> {
        let i = CalItem {
            calendar: "d_family".into(),
            event: "piano".into(),
            occurrence: "piano".into(),
            starts: self.starts,
            ends: self.starts + 3_600_000,
            title: Some("Piano".into()),
            busy: true,
            detail: Detail::Full,
            ..CalItem::default()
        };
        if i.starts < to && i.ends > from {
            vec![i]
        } else {
            Vec::new()
        }
    }
    fn calendar_info(&self, _: &Reader, id: &str) -> Option<CalInfo> {
        (id == "d_family").then(|| CalInfo {
            id: id.into(),
            name: "Family".into(),
            level: Some(Detail::Full),
            writable: true,
            ..CalInfo::default()
        })
    }
    fn calendars(&self, r: &Reader) -> Vec<CalInfo> {
        self.calendar_info(r, "d_family").into_iter().collect()
    }
}

fn piano_rule() -> serde_json::Value {
    json!({ "format": 1, "type": "rule", "id": "piano", "name": "Piano", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "starts", "calendars": ["d_family"] }],
        "then": [{ "id": "tell", "do": "notify", "to": ["u_amy"], "message": [{ "text": "piano now" }] }] })
}

const CHILD: &str = "HOMESM_TEST_MARKS_CHILD";
/// The moment the child's event starts, in milliseconds, as the parent worked
/// it out: the marks store keeps a mark 48 h by the real clock, so the moment
/// stands a little before now, once, and the child takes the parent's.
const STARTS: &str = "HOMESM_TEST_MARKS_STARTS";

/// The child half of [`a_kill_9_right_after_a_run_does_not_run_it_twice`]:
/// it runs only when the parent starts it. Fires the moment, says so, and
/// waits to be killed.
#[test]
fn marks_child_process() {
    let Ok(dir) = std::env::var(CHILD) else { return };
    let dir = std::path::PathBuf::from(dir);
    let starts: i64 = std::env::var(STARTS)
        .ok()
        .and_then(|s| s.parse().ok())
        .expect("the parent gives the moment");
    let home = OneEvent {
        tz: homesm_base::tz::TimeZone::named("Europe/London").unwrap(),
        starts,
    };
    let store = open_marks(&dir).unwrap();
    let mut e = Engine::new(Limits::default());
    e.set_marks(Box::new(MarksDb::new("p_home", store.clone())));
    e.set_saver(DocKind::Rule, "piano", Some("u_amy".into()));
    e.put(piano_rule(), &home, starts - MINUTE).unwrap();
    e.tick(&home, starts);
    let outputs = e.take_outputs();
    // As the core does once the engine's call let go of its locks: the
    // marks first, then the runs' steps go out.
    store.flush();
    let fired = outputs
        .iter()
        .filter(|o| matches!(o, homesm_rules::Output::Notify { .. }))
        .count();
    println!("FIRED {fired}");
    // Waits to be killed, as a core that crashes in the middle of its run.
    std::thread::sleep(std::time::Duration::from_secs(120));
}

#[test]
fn a_kill_9_right_after_a_run_does_not_run_it_twice() {
    if std::env::var(CHILD).is_ok() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("homesm-kill9-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    // Two hours before now, on a whole minute: well inside the 48 h the marks
    // store keeps by the real clock. Worked out once here and given to the child.
    let starts = (now_ms() - 2 * 60 * MINUTE).div_euclid(MINUTE) * MINUTE;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "automation::calendar::core_tests::marks_child_process",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(CHILD, &dir)
        .env(STARTS, starts.to_string())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let mut lines = std::io::BufReader::new(out).lines();
    let said = lines
        .by_ref()
        .map_while(Result::ok)
        .find_map(|l| l.split("FIRED ").nth(1).map(str::to_owned))
        .expect("the child fired");
    assert_eq!(said.trim(), "1", "the child's run started");
    // kill -9: SIGKILL, no shutdown, nothing saved but what was on disk.
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert!(!status.success(), "killed: {status:?}");
    // The core starts again a minute after the run, with the default
    // catch-up of 15 minutes: the moment is in its window.
    let back = starts + MINUTE;
    let home = OneEvent {
        tz: homesm_base::tz::TimeZone::named("Europe/London").unwrap(),
        starts,
    };
    let store = open_marks(&dir).unwrap();
    let kept = store.read("p_home", back);
    assert_eq!(kept.len(), 1, "the mark was on disk before the run's first step");
    let mut e = Engine::new(Limits::default());
    e.restore_marks(kept, back);
    e.set_marks(Box::new(MarksDb::new("p_home", store)));
    e.set_saver(DocKind::Rule, "piano", Some("u_amy".into()));
    e.load(piano_rule(), &home, back);
    e.recheck_all(&home, back);
    e.on_system(&home, back, homesm_rules::SystemEvent::Started);
    e.tick(&home, back);
    e.tick(&home, back + 20 * MINUTE);
    let again = e
        .take_outputs()
        .iter()
        .filter(|o| matches!(o, homesm_rules::Output::Notify { .. }))
        .count();
    assert_eq!(again, 0, "no second run");
    // Without the mark, the same start would have run it late: the control.
    let mut fresh = Engine::new(Limits::default());
    fresh.set_saver(DocKind::Rule, "piano", Some("u_amy".into()));
    fresh.load(piano_rule(), &home, back);
    fresh.recheck_all(&home, back);
    fresh.on_system(&home, back, homesm_rules::SystemEvent::Started);
    fresh.tick(&home, back);
    let late = fresh
        .take_outputs()
        .iter()
        .filter(|o| matches!(o, homesm_rules::Output::Notify { .. }))
        .count();
    assert_eq!(late, 1, "without the mark it runs late");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = (DAY, Arc::new(()));
}

/// Offsets and day-relative moments across the summer-time change of 28
/// March 2027 in a real core: the events are kept in `home.db` through the
/// API, the index is filled from them by the core's own expansion for a
/// window around that day, and the home's engine plans and runs with the
/// clock moved there. An offset is a stretch of absolute time; a day moment
/// keeps to the clock.
#[tokio::test]
async fn offsets_and_day_moments_across_a_summer_time_change() {
    let (h, s) = a_home().await;
    let core = &h.core;
    let home = crate::model::FIRST_HOME;
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Family" })),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    let cal = r.json["id"].as_str().unwrap().to_owned();
    // Monday 29 March 2027, 09:00 in London: the first day of summer time.
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/calendars/{cal}/events"),
        Some(json!({ "title": "Swim", "starts": "2027-03-29T08:00:00Z", "ends": "2027-03-29T09:00:00Z" })),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    let tz = core.home_time_zone(home);
    let swim = parse_rfc3339("2027-03-29T08:00:00Z").unwrap();
    // Three days before, at noon (winter time): the clock of this run.
    let fake_now = parse_rfc3339("2027-03-26T12:00:00Z").unwrap();
    for (id, trigger) in [
        (
            "two_days_before",
            json!({ "id": "t", "kind": "calendar", "moment": "starts", "offset": "-P2D", "calendars": [cal] }),
        ),
        (
            "evening_before",
            json!({ "id": "t", "kind": "calendar", "moment": "day", "day": -1, "at": "19:00", "calendars": [cal] }),
        ),
    ] {
        let doc = json!({ "format": 1, "type": "rule", "id": id, "name": id, "enabled": true, "when": [trigger],
            "then": [{ "id": "tell", "do": "notify", "to": "everyone", "message": [{ "text": id }] }] });
        let r = call(
            core,
            As::Cookie(&s),
            None,
            "POST",
            "/automation/rules",
            Some(doc),
            &[],
        )
        .await;
        assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    }
    // The index for a window around that day, from home.db, as the core
    // expands it.
    let (from, to) = (fake_now - DAY, fake_now + 37 * DAY);
    let cal2 = cal.clone();
    let rows = core
        .db
        .call(move |dbs| crate::calendars::store::of_calendar(&dbs.home, &cal2, Some((from, to)), false))
        .await
        .unwrap();
    let skips = crate::calendars::Skips::of(core, home, from, to);
    let (list, _) = crate::calendars::expand_rows(&rows, &[], &tz, &skips, from, to);
    assert_eq!(list.len(), 1);
    {
        let mut c = lock(&core.calendars);
        let idx = c.index.entry(home.to_owned()).or_default();
        idx.from = from;
        idx.to = to;
        idx.set_calendar(&cal, list, 0);
    }
    let planned = |at: i64| {
        let mut a = lock(&core.auto);
        let e = a.engine_mut(home);
        let m = lock(&core.model);
        let view = crate::automation::View {
            m: &m,
            core,
            home,
            savers: None,
            causes: None,
        };
        e.calendars_changed(&view, at, std::slice::from_ref(&cal));
        (
            e.calendar_next("two_days_before"),
            e.calendar_next("evening_before"),
        )
    };
    let (offset, day_moment) = planned(fake_now);
    // Two days of absolute time before 09:00 summer time is 08:00 winter time.
    assert_eq!(offset, Some(swim - 2 * DAY));
    let c = tz.civil(swim - 2 * DAY);
    assert_eq!((c.day, c.hour), (27, 8), "08:00 on Saturday, winter time");
    // The day before at 19:00 keeps to the clock: 19:00 on the 28th, the day
    // the clocks went forward, is 17:00 UTC.
    let d = day_moment.expect("the day moment");
    let c = tz.civil(d);
    assert_eq!(
        (c.month, c.day, c.hour, c.minute),
        (3, 28, 19, 0),
        "19:00 on the day of the change"
    );
    assert_eq!(d, parse_rfc3339("2027-03-28T18:00:00Z").unwrap(), "UTC+2 by then");
    // They run at their instants, not before.
    let run_at = |at: i64| {
        let mut a = lock(&core.auto);
        let e = a.engine_mut(home);
        let m = lock(&core.model);
        let view = crate::automation::View {
            m: &m,
            core,
            home,
            savers: None,
            causes: None,
        };
        e.tick(&view, at);
        e.take_outputs()
            .into_iter()
            .filter_map(|o| match o {
                homesm_rules::Output::Notify { message, .. } => Some(message),
                _ => None,
            })
            .collect::<Vec<String>>()
    };
    assert!(run_at(swim - 2 * DAY - 1).is_empty());
    assert_eq!(run_at(swim - 2 * DAY), vec!["two_days_before".to_owned()]);
    assert!(run_at(d - 1).is_empty());
    assert_eq!(run_at(d), vec!["evening_before".to_owned()]);
}

/// `/calendar/days` for 400 days with a person named: what the day types
/// need is copied with the model held, and the days are worked out with it
/// let go. The same day types as one day at a time under the model's lock,
/// which held it for every day: the timing of both is printed.
#[tokio::test]
async fn a_years_day_types_are_worked_out_with_the_model_let_go() {
    let (h, s) = a_home().await;
    let core = &h.core;
    let amy = lock(&core.model)
        .people
        .keys()
        .find(|p| p.starts_with("u_amy"))
        .cloned()
        .unwrap();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy away", "owner": amy })),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    let cal = r.json["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/calendars/{cal}"),
        Some(json!({ "mark": "days_off" })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let tz = core.home_time_zone(crate::model::FIRST_HOME);
    let today = tz.local_day(now_ms());
    for d in [3, 10, 17, 24, 31] {
        let (y, m, dd) = homesm_base::time::civil_from_days(today + d);
        let date = format!("{y:04}-{m:02}-{dd:02}");
        let r = call(
            core,
            As::Cookie(&s),
            None,
            "POST",
            &format!("/calendars/{cal}/events"),
            Some(json!({ "title": "Off", "all_day": true, "starts": date, "ends": date, "people": [amy] })),
            &[],
        )
        .await;
        assert_eq!(r.status, axum::http::StatusCode::CREATED, "{}", r.json);
    }
    let home = crate::model::FIRST_HOME;
    let reader = Reader::person(amy.clone());
    let (a, b) = (today, today + 399);
    let (from, to) = (tz.at_day_time(a, 0), tz.at_day_time(b + 1, 0));
    // One day at a time with the model held throughout.
    let t = std::time::Instant::now();
    let one_by_one: Vec<Vec<DayType>> = {
        let m = lock(&core.model);
        (a..=b)
            .map(|d| day_types(core, &m, home, &reader, d, Some(&amy)))
            .collect()
    };
    let held_before = t.elapsed();
    // Copied with the model held, then worked out with it let go.
    let t = std::time::Instant::now();
    let facts = {
        let m = lock(&core.model);
        DayFacts::of(core, &m, home, &reader, Some(&amy), from, to)
    };
    let held_after = t.elapsed();
    let at_once: Vec<Vec<DayType>> = (a..=b).map(|d| facts.types(core, d)).collect();
    let all_after = t.elapsed();
    assert_eq!(one_by_one, at_once, "the same day types");
    assert!(
        at_once[3].contains(&DayType::DayOff) && at_once[31].contains(&DayType::DayOff),
        "the marked days: {:?}",
        &at_once[..4]
    );
    assert!(at_once.iter().any(|t| t.contains(&DayType::PublicHoliday)));
    println!(
        "TIMING 400 days, a person named: model held {held_before:?} one day at a time; {held_after:?} copying the facts, {all_after:?} in all"
    );
    assert!(held_after < held_before, "{held_after:?} < {held_before:?}");
    // The route gives the same.
    let (y, m, d) = homesm_base::time::civil_from_days(a);
    let (y2, m2, d2) = homesm_base::time::civil_from_days(b);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/calendar/days?from={y:04}-{m:02}-{d:02}&to={y2:04}-{m2:02}-{d2:02}&people={amy}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.json);
    let days = r.json["days"].as_array().unwrap();
    assert_eq!(days.len(), 400);
    assert_eq!(days[3]["day_type"], "day_off", "{}", days[3]);
}

/// The editor's check of a draft reads calendars as saving it would: the
/// asker's own personal calendar is known to them, someone else's they see
/// hidden is not (`unknown_id`, as for none).
#[tokio::test]
async fn a_draft_is_checked_with_the_askers_calendars() {
    let (h, s) = a_home().await;
    let core = &h.core;
    let ben = person(
        core,
        "ben",
        Rights {
            home: crate::model::Right::Control,
            ..Rights::administrator()
        },
    )
    .await;
    let sb = session(core, &ben);
    let mine = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy", "owner": "u_amy" })),
        &[],
    )
    .await;
    assert_eq!(mine.status, axum::http::StatusCode::CREATED, "{}", mine.json);
    let id = mine.json["id"].as_str().unwrap().to_owned();
    let draft = json!({ "format": 1, "type": "rule", "id": "draft", "name": "Draft", "enabled": true,
        "when": [{ "id": "c", "kind": "calendar", "moment": "starts", "offset": "-PT15M", "calendars": [id] }],
        "then": [{ "id": "n", "do": "notify", "to": "everyone", "message": [{ "text": "Soon" }] }] });
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/automation/check",
        Some(draft.clone()),
        &[],
    )
    .await;
    assert_eq!(
        r.json["problems"],
        json!([]),
        "Amy sees her own calendar: {}",
        r.json
    );
    // Amy's calendar shows Ben busy times: not hidden, so known to him too.
    let hide = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "levels": { "others": "hidden" } })),
        &[],
    )
    .await;
    assert_eq!(hide.status, axum::http::StatusCode::OK, "{}", hide.json);
    let r = call(
        core,
        As::Cookie(&sb),
        None,
        "POST",
        "/automation/check",
        Some(draft),
        &[],
    )
    .await;
    assert_eq!(
        r.json["problems"][0]["code"], "unknown_id",
        "Ben sees it hidden: {}",
        r.json
    );
}

/// A draft is the document of the person it is drafted for, and reads
/// calendars as theirs: drafted for Amy, a rule on her own calendar, which
/// the household sees hidden, is put, and stays hers when she approves it
/// by switching it on (rules.md, "Levels"; mcp.md, "Drafts").
#[tokio::test]
async fn a_draft_reads_calendars_as_the_person_it_is_drafted_for() {
    let (h, s) = a_home().await;
    let core = &h.core;
    let mine = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy", "owner": "u_amy" })),
        &[],
    )
    .await;
    assert_eq!(mine.status, axum::http::StatusCode::CREATED, "{}", mine.json);
    let id = mine.json["id"].as_str().unwrap().to_owned();
    let hide = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "levels": { "others": "hidden" } })),
        &[],
    )
    .await;
    assert_eq!(hide.status, axum::http::StatusCode::OK, "{}", hide.json);
    let assistant = crate::mcp::Caller {
        conn: "t_assistant".into(),
        conn_name: "Assistant".into(),
        person: "u_amy".into(),
        person_name: "Amy".into(),
        level: crate::model::Right::Control,
        rights: Rights::administrator(),
        read_all: false,
        peer: None,
        building: false,
        home: "p_home".into(),
        away: false,
    };
    let mut draft = json!({ "format": 1, "type": "rule", "id": "soon", "name": "Soon", "enabled": false,
        "when": [{ "id": "c", "kind": "calendar", "moment": "starts", "offset": "-PT15M", "calendars": [id] }],
        "then": [{ "id": "n", "do": "notify", "to": ["u_amy"], "message": [{ "text": "Soon" }] }] });
    let put = crate::drafts::put(core, &assistant, draft.clone(), Some("A reminder"), None).await;
    assert!(
        put.is_ok(),
        "drafted for Amy, it reads her calendar: {:?}",
        put.err()
    );
    // Amy approves it by switching it on: it is still hers, and checks.
    draft["enabled"] = json!(true);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/automation/rules/soon",
        Some(draft),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.json);
    let broken = lock(&core.auto)
        .engine("p_home")
        .and_then(|e| e.state(DocKind::Rule, "soon"))
        .map(|s| s.problems.clone());
    assert_eq!(broken, Some(Vec::new()), "it reads Amy's calendar as hers");
}
