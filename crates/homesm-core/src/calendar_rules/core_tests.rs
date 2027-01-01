//! The home's Holiday from a calendar in a real core, through the API:
//! suggested to each person who may configure the home in their language,
//! confirmed, moved with its event and ended when it is removed; asked once
//! more the day before; No remembered until the dates change; set by itself
//! from a trusted calendar and undone; the days each resident's own
//! vacation calendar covers; the title in `GET /presence` at each reader's
//! level.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};

use super::holiday;
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

async fn req(
    c: &Arc<Core>,
    s: &str,
    method: &str,
    path: &str,
    body: Option<Json>,
) -> crate::api::tests::Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

fn date(d: i64) -> String {
    let (y, m, dd) = homesm_base::time::civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// The notifications about the holiday a person was given, newest last:
/// (id, title, message, the first action).
fn asked(c: &Core, person: &str) -> Vec<(String, String, String, String)> {
    lock(&c.notifications)
        .iter()
        .filter(|n| {
            n.person == person
                && n.body["actions"][0]["id"]
                    .as_str()
                    .is_some_and(|a| a.starts_with("holiday_"))
        })
        .map(|n| {
            (
                n.id.clone(),
                n.body["title"].as_str().unwrap_or("").to_owned(),
                n.body["message"].as_str().unwrap_or("").to_owned(),
                n.body["actions"][0]["id"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

fn holiday_now(c: &Core) -> Option<crate::presence::Holiday> {
    crate::presence::holiday_of(&lock(&c.model), crate::model::FIRST_HOME).0
}

/// Waits for a spawned write of the holiday to land.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

struct Family {
    h: crate::api::tests::Home,
    amy: String,
    ben: String,
    cal: String,
    today: i64,
}

/// A home of Amy (an administrator who reads German) and Ben (an
/// administrator who reads English), both living here, with a home
/// calendar "Family".
async fn family() -> Family {
    let h = home().await;
    let c = &h.core;
    let a = person(c, "amy", Rights::administrator()).await;
    let b = person(c, "ben", Rights::administrator()).await;
    {
        let mut m = lock(&c.model);
        m.meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        if let Some(p) = m.people.get_mut(&a) {
            p.region.language = Some("de".into());
        }
        if let Some(p) = m.people.get_mut(&b) {
            p.region.language = Some("en".into());
        }
    }
    let amy = session(c, &a);
    let ben = session(c, &b);
    let r = req(c, &amy, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cal = r.json["id"].as_str().unwrap().to_owned();
    let today = c.home_time_zone(crate::model::FIRST_HOME).local_day(now_ms());
    Family {
        h,
        amy,
        ben,
        cal,
        today,
    }
}

async fn trip(f: &Family, title: &str, first: i64, last: i64, people: &[&str]) -> String {
    let r = req(
        &f.h.core,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.cal),
        Some(json!({ "title": title, "all_day": true, "starts": date(first), "ends": date(last), "people": people })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn the_holiday_suggested_confirmed_moved_with_its_event_and_ended() {
    let f = family().await;
    let c = &f.h.core;
    let (first, last) = (f.today + 10, f.today + 17);
    let ev = trip(&f, "Italy", first, last, &["u_amy", "u_ben"]).await;
    // Asked of both, each in their language.
    let a = asked(c, "u_amy");
    let b = asked(c, "u_ben");
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(a[0].1, "Urlaub");
    assert!(
        a[0].2.starts_with("Italy, ") && a[0].2.contains("betrifft alle"),
        "{}",
        a[0].2
    );
    assert_eq!(b[0].1, "Holiday");
    assert!(
        b[0].2.ends_with("Put the home on Holiday for those days?"),
        "{}",
        b[0].2
    );
    assert_eq!(b[0].3, "holiday_on");
    // Kept in home.db, to be asked once more the day before.
    let q = holiday::questions_of(c, crate::model::FIRST_HOME);
    assert_eq!(q.len(), 1);
    let tz = c.home_time_zone(crate::model::FIRST_HOME);
    assert_eq!(q[0].again, Some(tz.at_day_time(first - 1, holiday::AGAIN_AT)));
    let rows: i64 =
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM holiday_question", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 1);
    // Ben puts it on: as by hand, with its event.
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/notifications/{}/answer", b[0].0),
        Some(json!({ "action": "holiday_on" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    settle().await;
    let h = holiday_now(c).expect("on holiday");
    assert_eq!(
        (h.from.as_deref(), h.until.as_str()),
        (Some(date(first).as_str()), date(last).as_str())
    );
    assert!(h.end_on_return);
    assert_eq!(h.event.as_ref().map(|e| e.event.as_str()), Some(ev.as_str()));
    assert!(holiday::questions_of(c, crate::model::FIRST_HOME).is_empty());
    // GET /presence names the event and its title to who sees it in full.
    let r = req(c, &f.amy, "GET", "/presence", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["holiday"]["event"]["title"], "Italy", "{}", r.json);
    assert_eq!(r.json["holiday"]["event"]["calendar"], json!(f.cal));
    // The event moves a day: asked to move the holiday too.
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/calendars/{}/events/{ev}", f.cal),
        Some(json!({ "starts": date(first + 1), "ends": date(last + 1) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let b = asked(c, "u_ben");
    assert_eq!(b.len(), 2, "{b:?}");
    assert_eq!(b[1].3, "holiday_move");
    assert!(b[1].2.starts_with("Italy moved to "), "{}", b[1].2);
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/notifications/{}/answer", b[1].0),
        Some(json!({ "action": "holiday_move" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    settle().await;
    let h = holiday_now(c).expect("still on holiday");
    assert_eq!(h.until, date(last + 1));
    // The event is removed: asked to end the holiday.
    let r = req(
        c,
        &f.amy,
        "DELETE",
        &format!("/calendars/{}/events/{ev}", f.cal),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let a = asked(c, "u_amy");
    let end = a.last().unwrap();
    assert_eq!(end.3, "holiday_end");
    assert!(end.2.ends_with("Den Urlaub beenden?"), "{}", end.2);
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/notifications/{}/answer", end.0),
        Some(json!({ "action": "holiday_end" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    settle().await;
    assert!(holiday_now(c).is_none(), "the holiday ended with its event");
}

#[tokio::test]
async fn asked_once_more_the_day_before_and_no_until_the_dates_change() {
    let f = family().await;
    let c = &f.h.core;
    let (first, last) = (f.today + 5, f.today + 8);
    let ev = trip(&f, "Alps", first, last, &["u_amy", "u_ben"]).await;
    assert_eq!(asked(c, "u_ben").len(), 1);
    // Nobody answers: the day before at 09:00 it comes once more, and then
    // not again.
    let again = holiday::questions_of(c, crate::model::FIRST_HOME)[0]
        .again
        .unwrap();
    holiday::ask_again(c, again - 1);
    assert_eq!(asked(c, "u_ben").len(), 1, "not before its time");
    holiday::ask_again(c, again);
    assert_eq!(asked(c, "u_ben").len(), 2, "once more");
    holiday::ask_again(c, again + 3_600_000);
    assert_eq!(asked(c, "u_ben").len(), 2, "only once more");
    // No: a change of its title asks nothing, a change of its dates asks again.
    let last_q = asked(c, "u_ben").pop().unwrap();
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/notifications/{}/answer", last_q.0),
        Some(json!({ "action": "holiday_no" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let q = holiday::questions_of(c, crate::model::FIRST_HOME);
    assert!(q[0].no && q[0].again.is_none(), "{q:?}");
    let patch = |body: Json| {
        let (c, s, cal, ev) = (c.clone(), f.amy.clone(), f.cal.clone(), ev.clone());
        async move {
            req(
                &c,
                &s,
                "PATCH",
                &format!("/calendars/{cal}/events/{ev}"),
                Some(body),
            )
            .await
        }
    };
    assert_eq!(patch(json!({ "title": "The Alps" })).await.status, StatusCode::OK);
    assert_eq!(asked(c, "u_ben").len(), 2, "No holds while the dates stay");
    assert_eq!(
        patch(json!({ "starts": date(first + 2), "ends": date(last + 2) }))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(asked(c, "u_ben").len(), 3, "new dates ask again");
    // An event for one of them only asks nothing.
    trip(&f, "Amy's course", f.today + 20, f.today + 22, &["u_amy"]).await;
    assert_eq!(asked(c, "u_ben").len(), 3);
}

#[tokio::test]
async fn set_by_itself_from_a_trusted_calendar_and_undone() {
    let f = family().await;
    let c = &f.h.core;
    let r = req(
        c,
        &f.amy,
        "PATCH",
        "/presence",
        Some(json!({ "holiday_from_calendars": "automatic" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    // An untrusted calendar only ever suggests.
    trip(&f, "Coast", f.today + 30, f.today + 33, &["u_amy", "u_ben"]).await;
    settle().await;
    assert!(holiday_now(c).is_none());
    assert_eq!(asked(c, "u_ben").last().unwrap().3, "holiday_on");
    // Trusted: the holiday is set as the event is saved, with a notice.
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/calendars/{}", f.cal),
        Some(json!({ "trusted": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let (first, last) = (f.today + 3, f.today + 6);
    let ev = trip(&f, "Lakes", first, last, &["u_amy", "u_ben"]).await;
    settle().await;
    let h = holiday_now(c).expect("set by itself");
    assert_eq!(h.until, date(last));
    assert!(h.event.as_ref().is_some_and(|e| e.automatic && e.event == ev));
    let undo = asked(c, "u_ben")
        .into_iter()
        .find(|n| n.3 == "holiday_undo")
        .expect("the notice");
    assert!(undo.2.starts_with("The home is on Holiday "), "{}", undo.2);
    // The event moves: the holiday follows by itself.
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/calendars/{}/events/{ev}", f.cal),
        Some(json!({ "starts": date(first + 1), "ends": date(last + 1) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    settle().await;
    assert_eq!(holiday_now(c).map(|h| h.until), Some(date(last + 1)));
    // Undo ends it.
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/notifications/{}/answer", undo.0),
        Some(json!({ "action": "holiday_undo" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    settle().await;
    assert!(holiday_now(c).is_none(), "undone");
}

#[tokio::test]
async fn the_days_each_residents_own_vacation_calendar_covers() {
    let f = family().await;
    let c = &f.h.core;
    let mut own = Vec::new();
    for (s, me) in [(&f.amy, "u_amy"), (&f.ben, "u_ben")] {
        let r = req(
            c,
            s,
            "POST",
            "/calendars",
            Some(json!({ "name": format!("{me} away"), "owner": me })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        let id = r.json["id"].as_str().unwrap().to_owned();
        let r = req(
            c,
            s,
            "PATCH",
            &format!("/calendars/{id}"),
            Some(json!({ "mark": "vacation" })),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        own.push((s.clone(), id));
    }
    let add = |s: String, id: String, first: i64, last: i64| {
        let c = c.clone();
        async move {
            let r = req(
                &c,
                &s,
                "POST",
                &format!("/calendars/{id}/events"),
                Some(json!({ "title": "Away", "all_day": true, "starts": date(first), "ends": date(last) })),
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        }
    };
    // Amy away from day 12 to 18, Ben from 14 to 20: both are away 14 to 18.
    add(own[0].0.clone(), own[0].1.clone(), f.today + 12, f.today + 18).await;
    settle().await;
    assert!(
        holiday::questions_of(c, crate::model::FIRST_HOME).is_empty(),
        "Ben is home"
    );
    add(own[1].0.clone(), own[1].1.clone(), f.today + 14, f.today + 20).await;
    settle().await;
    let q = holiday::questions_of(c, crate::model::FIRST_HOME);
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!((q[0].first, q[0].last), (f.today + 14, f.today + 18));
    // Amy sees Ben's calendar at busy (a personal calendar's default): the
    // event reads as one covering everyone.
    let a = asked(c, "u_amy");
    assert!(
        a.last().unwrap().2.starts_with("Ein Termin, der alle betrifft"),
        "{a:?}"
    );
}

#[tokio::test]
async fn reminders_in_quiet_hours_and_none_to_who_takes_them_from_the_phone() {
    let f = family().await;
    let c = &f.h.core;
    let now = now_ms();
    // An hour within one of the home's days: run after 22:30, one that went
    // on past midnight would be an event of two days, which the home's
    // Holiday suggestion names too; then it is tomorrow at 10:00.
    let soon = (now + 30 * 60_000) / 60_000 * 60_000;
    let home_tz = c.home_time_zone(crate::model::FIRST_HOME);
    let starts = if home_tz.local_day(soon) == home_tz.local_day(soon + 3_600_000 - 1) {
        soon
    } else {
        home_tz.at_day_time(home_tz.local_day(soon) + 1, 10 * 3_600)
    };
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.cal),
        Some(json!({ "title": "Piano", "starts": homesm_base::time::format_rfc3339(starts),
            "ends": homesm_base::time::format_rfc3339(starts + 3_600_000), "people": ["u_amy", "u_ben"], "reminders": [10] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // The home's one reminder timer is set for it: nothing polls.
    let at = starts - 10 * 60_000;
    assert_eq!(
        lock(&c.auto)
            .reminders
            .get(crate::model::FIRST_HOME)
            .map(|(t, _)| *t),
        Some(at)
    );
    // Ben takes his from his phone's calendar app.
    let r = req(c, &f.ben, "GET", "/calendar/view", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut view = r.json.clone();
    view["settings"]["reminders_from"] = json!("phone");
    let r = req(c, &f.ben, "PUT", "/calendar/view", Some(view)).await;
    assert!(r.status.is_success(), "{}", r.json);
    // Quiet hours are on now, and silence notifications.
    let tz = c.home_time_zone(crate::model::FIRST_HOME);
    let h = tz.civil(now).hour;
    let hm = |h: u32| format!("{:02}:00", h % 24);
    let r = req(
        c,
        &f.amy,
        "PUT",
        "/quiet-hours",
        Some(json!({ "on": true, "from": hm(h + 23), "until": hm(h + 2), "silent_notifications": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let mut bus = c.bus.subscribe();
    super::send_reminders(c, crate::model::FIRST_HOME, at - 1, at).await;
    // The topic names the item, with no text, for a wall panel's board.
    let mut said = None;
    while let Ok(x) = bus.try_recv() {
        if x.data.get("reminder").is_some() {
            said = Some(x.data.clone());
        }
    }
    let said = said.expect("the topic calendar says the reminder fell due");
    assert_eq!(said["reminder"]["calendar"], json!(f.cal), "{said}");
    assert!(
        !said.to_string().contains("Piano"),
        "no text in the topic: {said}"
    );
    let to = |p: &str| -> Vec<(String, String)> {
        lock(&c.notifications)
            .iter()
            .filter(|n| n.person == p && n.body["message"].as_str().is_some_and(|m| m.starts_with("Piano")))
            .map(|n| {
                (
                    n.body["message"].as_str().unwrap_or("").to_owned(),
                    n.body["importance"].as_str().unwrap_or("").to_owned(),
                )
            })
            .collect()
    };
    let amy = to("u_amy");
    assert_eq!(amy.len(), 1, "{amy:?}");
    let t = tz.civil(starts);
    assert_eq!(amy[0].0, format!("Piano um {:02}:{:02}", t.hour, t.minute));
    assert_eq!(amy[0].1, "low", "silent in quiet hours");
    assert!(
        to("u_ben").is_empty(),
        "none from HomeSM to who takes them from the phone"
    );
}

#[tokio::test]
async fn a_schedule_from_a_calendar_reads_at_the_level_of_who_saved_it() {
    let f = family().await;
    let c = &f.h.core;
    // Amy's own calendar, which others see at busy: an office day runs now.
    let r = req(
        c,
        &f.amy,
        "POST",
        "/calendars",
        Some(json!({ "name": "Amy work", "owner": "u_amy" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let work = r.json["id"].as_str().unwrap().to_owned();
    let now = now_ms();
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{work}/events"),
        Some(json!({ "title": "Office day", "tags": ["office"],
            "starts": homesm_base::time::format_rfc3339(now - 3_600_000),
            "ends": homesm_base::time::format_rfc3339(now + 3_600_000) })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let helper = |s: String, name: &'static str| {
        let (c, work) = (c.clone(), work.clone());
        async move {
            let r = req(
                &c,
                &s,
                "POST",
                "/devices/helpers",
                Some(json!({ "name": name, "type": "calendar_schedule", "calendars": [work], "tags": ["office"],
                    "values": { "unit": "°C", "on": 21, "off": 18 } })),
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            r.json["id"].as_str().unwrap().to_owned()
        }
    };
    let value = |id: &str| {
        lock(&c.model)
            .values
            .get(&(id.into(), "main".into(), "number".into(), "value".into()))
            .map(|x| x.data.clone())
    };
    // Saved by Amy, who sees her calendar whole: 21 while the office day runs.
    let hers = helper(f.amy.clone(), "Office heat").await;
    assert_eq!(value(&hers), Some(homesm_base::Data::Number(21.0)));
    assert_eq!(
        lock(&c.helpers).settings[&hers].saved_by.as_deref(),
        Some("u_amy"),
        "the core records who saved it"
    );
    // Saved by Ben, who sees it at busy: no tags reach him, so 18.
    let his = helper(f.ben.clone(), "Office heat 2").await;
    assert_eq!(value(&his), Some(homesm_base::Data::Number(18.0)));
}

#[tokio::test]
async fn a_rules_calendar_steps_stop_when_who_saved_it_leaves() {
    let f = family().await;
    let c = &f.h.core;
    // Ben saves a rule that writes into the family calendar.
    let doc = json!({ "format": 1, "type": "rule", "id": "bins", "name": "Bins", "enabled": true,
        "when": [{ "id": "t", "kind": "time", "at": "07:00" }],
        "then": [{ "id": "add", "do": "command", "target": { "device": f.cal, "part": "main" },
            "capability": "calendar", "command": "add_event",
            "args": { "title": { "text": "Bins out" }, "starts": { "fn": "now" } } }] });
    let r = req(c, &f.ben, "POST", "/automation/rules", Some(doc)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let issues = |c: &Arc<Core>| {
        let c = c.clone();
        async move {
            let r = req(&c, &f_session(&c).await, "GET", "/automation/health", None).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json.to_string()
        }
    };
    assert!(!issues(c).await.contains("calendar_steps_stopped"));
    // Ben leaves the home.
    let r = req(c, &f.amy, "DELETE", "/people/u_ben", None).await;
    assert!(r.status.is_success(), "{}", r.json);
    let health = issues(c).await;
    assert!(health.contains("calendar_steps_stopped"), "{health}");
    // A run's calendar step fails with that reason, and writes nothing.
    let r = req(c, &f.amy, "POST", "/automation/rules/bins/run", Some(json!({}))).await;
    assert!(r.status.is_success(), "{}", r.json);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = req(c, &f.amy, "GET", "/automation/rules/bins/traces", None).await;
    assert!(
        r.json.to_string().contains("calendar_steps_stopped"),
        "{}",
        r.json
    );
    let (from, to) = (
        homesm_base::time::format_rfc3339(now_ms() - 3_600_000),
        homesm_base::time::format_rfc3339(now_ms() + 3_600_000),
    );
    let r = req(
        c,
        &f.amy,
        "GET",
        &format!("/calendars/{}/occurrences?from={from}&to={to}", f.cal),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["occurrences"].as_array().map(Vec::len),
        Some(0),
        "{}",
        r.json
    );
}

/// A fresh session of Amy's, the administrator.
async fn f_session(c: &Arc<Core>) -> String {
    session(c, "u_amy")
}

#[tokio::test]
async fn an_action_attached_to_an_event_by_its_uid_runs_with_the_rights_of_who_attached_it() {
    let f = family().await;
    let c = &f.h.core;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let fan = crate::helpers::add(c, "p_home", "Fan", None, toggle)
        .await
        .unwrap();
    // A lock, a protected kind, from a module of its own.
    let door = homesm_protocol::Device::new(
        "door1".to_owned(),
        vec![homesm_protocol::Identifier::new("vendor", "test:door1")],
        homesm_protocol::Availability::Online,
        vec![
            homesm_protocol::Part::new("main", vec![homesm_protocol::PartCapability::new("lock")])
                .kind("lock"),
        ],
    )
    .kind("lock")
    .suggested_name(Some("Front door"));
    c.module_devices("w34test", vec![door], false);
    let lock_id = lock(&c.model)
        .device_id_for("w34test", "door1")
        .cloned()
        .expect("the lock");
    // Cid configures the home's rules, but may not command its protected kinds.
    let rights: Rights =
        serde_json::from_value(json!({ "home": "configure", "protected_kinds": false })).unwrap();
    let cid = person(c, "cid", rights).await;
    let cid_s = session(c, &cid);
    // The family calendar is trusted, as a rule with a lock needs.
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/calendars/{}", f.cal),
        Some(json!({ "trusted": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    // Two events of one title at one time; the action is attached to one.
    let starts = (now_ms() / 1000 + 3) * 1000;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let r = req(
            c,
            &f.amy,
            "POST",
            &format!("/calendars/{}/events", f.cal),
            Some(
                json!({ "title": "Piano", "starts": homesm_base::time::format_rfc3339(starts),
                "ends": homesm_base::time::format_rfc3339(starts + 3_600_000) }),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        ids.push(r.json["id"].as_str().unwrap().to_owned());
    }
    let doc = json!({ "format": 1, "type": "rule", "id": "piano_door", "name": "Open for the piano teacher", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "starts", "calendars": [f.cal], "events": [ids[0]] }],
        "then": [
            { "id": "fan", "do": "command", "target": { "device": fan, "part": "main" }, "capability": "onoff", "command": "turn_on" },
            { "id": "door", "do": "command", "target": { "device": lock_id, "part": "main" }, "capability": "lock", "command": "unlock" }
        ] });
    let r = req(c, &cid_s, "POST", "/automation/rules", Some(doc)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    tokio::time::sleep(Duration::from_millis((starts - now_ms()).max(0) as u64 + 300)).await;
    crate::automation::tick(c);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let on = lock(&c.model)
        .values
        .get(&(fan.clone(), "main".into(), "onoff".into(), "on".into()))
        .map(|x| x.data.clone());
    assert_eq!(on, Some(homesm_base::Data::Bool(true)), "Cid may command the fan");
    let r = req(c, &f.amy, "GET", "/automation/rules/piano_door/traces", None).await;
    let traces = r.json.as_array().cloned().unwrap_or_default();
    assert_eq!(
        traces.len(),
        1,
        "one run: the other event's text is the same, its UID is not: {}",
        r.json
    );
    let text = r.json.to_string();
    assert!(
        text.contains("u_cid, who attached it to its events: this kind of device needs the right to command protected kinds"),
        "the lock is refused with the rights of who attached it: {text}"
    );
}

/// Reminders are never lost when they are planned again: a timer whose
/// instant has come is not stopped by a new plan, and a reminder whose
/// instant passed after the last one sent (while it was being sent) still
/// goes, once.
#[tokio::test]
async fn reminders_are_never_lost_when_planned_again() {
    let f = family().await;
    let c = &f.h.core;
    let home = crate::model::FIRST_HOME;
    let now = now_ms();
    // Piano starts in 9 minutes, its reminder of 10 minutes passed a
    // minute ago: after the last reminder sent (two minutes ago), while
    // that one was being sent.
    let starts = (now + 9 * 60_000) / 1000 * 1000;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.cal),
        Some(json!({ "title": "Piano", "starts": homesm_base::time::format_rfc3339(starts),
            "ends": homesm_base::time::format_rfc3339(starts + 3_600_000), "people": ["u_amy"], "reminders": [10] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let piano = |c: &Core| {
        lock(&c.notifications)
            .iter()
            .filter(|n| {
                n.person == "u_amy" && n.body["message"].as_str().is_some_and(|m| m.starts_with("Piano"))
            })
            .count()
    };
    assert_eq!(piano(c), 0, "its time had passed when it was made: not sent late");
    // As if the last reminder went two minutes ago and a timer was due then.
    {
        let mut a = lock(&c.auto);
        if let Some((_, h)) = a.reminders.remove(home) {
            h.abort();
        }
        a.reminders_sent.insert(home.to_owned(), now - 2 * 60_000);
    }
    // A timer whose instant has come (it may be sending): a new plan leaves it.
    let sending = tokio::spawn(async { tokio::time::sleep(Duration::from_secs(3600)).await });
    lock(&c.auto)
        .reminders
        .insert(home.to_owned(), (now - 1000, sending.abort_handle()));
    super::plan_reminders(c, home);
    assert!(!sending.is_finished(), "a due timer is not stopped");
    assert_eq!(
        lock(&c.auto).reminders.get(home).map(|(t, _)| *t),
        Some(now - 1000)
    );
    // It ends; the plan after it starts where the reminders were dealt
    // with, and Piano's reminder, passed since, goes now.
    sending.abort();
    lock(&c.auto).reminders.remove(home);
    super::plan_reminders(c, home);
    for _ in 0..50 {
        if piano(c) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(piano(c), 1, "the passed reminder went");
    tokio::time::sleep(Duration::from_millis(300)).await;
    super::plan_reminders(c, home);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(piano(c), 1, "once");
    assert!(
        lock(&c.auto).reminders_sent.get(home).copied() >= Some(starts - 10 * 60_000),
        "dealt with up to it"
    );
}

/// A run of a rule attached to calendar events that has a person behind it
/// (one who answered it, say) goes only as far as that person and whoever
/// attached it may: the one who attached it may not command a protected kind
/// without the right to, nor a device they may not control, also when the
/// person behind the run may.
#[tokio::test]
async fn who_attached_an_action_still_limits_a_run_that_has_a_person_behind_it() {
    let f = family().await;
    let c = &f.h.core;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let fan = crate::helpers::add(c, "p_home", "Fan", None, toggle)
        .await
        .unwrap();
    let door = homesm_protocol::Device::new(
        "door2".to_owned(),
        vec![homesm_protocol::Identifier::new("vendor", "test:door2")],
        homesm_protocol::Availability::Online,
        vec![
            homesm_protocol::Part::new("main", vec![homesm_protocol::PartCapability::new("lock")])
                .kind("lock"),
        ],
    )
    .kind("lock")
    .suggested_name(Some("Front door"));
    c.module_devices("w34test2", vec![door], false);
    let lock_id = lock(&c.model)
        .device_id_for("w34test2", "door2")
        .cloned()
        .expect("the lock");
    let rights: Rights =
        serde_json::from_value(json!({ "home": "configure", "protected_kinds": false })).unwrap();
    let cid = person(c, "cid", rights.clone()).await;
    let may = |who: &str, r: &Rights, device: &str| {
        let (cap, cmd) = if device == lock_id {
            ("lock", "unlock")
        } else {
            ("onoff", "turn_on")
        };
        crate::automation::attacher_may(c, "p_home", who, r, device, "main", cap, cmd)
    };
    assert_eq!(may(&cid, &rights, &fan), Ok(()), "Cid may command the fan");
    let why = may(&cid, &rights, &lock_id).unwrap_err();
    assert!(
        why.starts_with("not_allowed: u_cid, who attached it to its events, may not control Front door"),
        "a protected kind needs their right to command protected kinds: {why}"
    );
    let none: Rights = serde_json::from_value(json!({ "home": "none" })).unwrap();
    assert!(
        may(&cid, &none, &fan).is_err(),
        "nor a device they may not control"
    );
    // An administrator who attached it limits nothing.
    assert_eq!(may("u_amy", &Rights::administrator(), &lock_id), Ok(()));
}

/// A lock from a module of its own, a protected kind: its device id.
fn a_lock(c: &Arc<Core>, module: &str) -> String {
    let door = homesm_protocol::Device::new(
        "door".to_owned(),
        vec![homesm_protocol::Identifier::new(
            "vendor",
            format!("test:{module}"),
        )],
        homesm_protocol::Availability::Online,
        vec![
            homesm_protocol::Part::new("main", vec![homesm_protocol::PartCapability::new("lock")])
                .kind("lock"),
        ],
    )
    .kind("lock")
    .suggested_name(Some("Front door"));
    c.module_devices(module, vec![door], false);
    lock(&c.model)
        .device_id_for(module, "door")
        .cloned()
        .expect("the lock")
}

/// A whole run of a rule attached to calendar events (rules.md, "Protected
/// devices") that gets a person behind it: Cid attached it, and may not
/// command protected kinds; it asks Ben, who answers, and Ben may command
/// the lock. The run then goes only as far as both Ben and Cid may: the
/// lock is left out, `not_allowed` naming who attached it, and never sent.
#[tokio::test]
async fn an_attached_run_with_a_person_behind_it_goes_only_as_far_as_who_attached_it() {
    let f = family().await;
    let c = &f.h.core;
    let lock_id = a_lock(c, "w34both");
    let rights: Rights =
        serde_json::from_value(json!({ "home": "configure", "protected_kinds": false })).unwrap();
    let cid = person(c, "cid", rights).await;
    let cid_s = session(c, &cid);
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/calendars/{}", f.cal),
        Some(json!({ "trusted": true })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let starts = (now_ms() / 1000 + 3) * 1000;
    let r = req(
        c,
        &f.amy,
        "POST",
        &format!("/calendars/{}/events", f.cal),
        Some(
            json!({ "title": "Piano", "starts": homesm_base::time::format_rfc3339(starts),
            "ends": homesm_base::time::format_rfc3339(starts + 3_600_000) }),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let event = r.json["id"].as_str().unwrap().to_owned();
    let doc = json!({ "format": 1, "type": "rule", "id": "ask_door", "name": "Ask before the piano lesson", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "starts", "calendars": [f.cal], "events": [event] }],
        "then": [
            { "id": "ask", "do": "notify", "to": ["u_ben"], "message": [{ "text": "Open the door for the teacher?" }],
              "actions": [{ "label": "Open", "answer": "open" }], "wait": "PT5M", "answer_into": "a" },
            { "id": "door", "do": "command", "target": { "device": lock_id, "part": "main" }, "capability": "lock", "command": "unlock" }
        ] });
    let r = req(c, &cid_s, "POST", "/automation/rules", Some(doc)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    tokio::time::sleep(Duration::from_millis((starts - now_ms()).max(0) as u64 + 300)).await;
    crate::automation::tick(c);
    // Ben is asked, and answers.
    let mut note = None;
    for _ in 0..100 {
        note = lock(&c.notifications)
            .iter()
            .find(|n| n.person == "u_ben" && n.body["actions"][0]["id"] == "open")
            .map(|n| n.id.clone());
        if note.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let note = note.expect("Ben is asked");
    let r = req(
        c,
        &f.ben,
        "POST",
        &format!("/notifications/{note}/answer"),
        Some(json!({ "action": "open" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    // The run goes on with Ben behind it, and leaves the lock out for Cid.
    let mut text = String::new();
    for _ in 0..100 {
        let r = req(c, &f.amy, "GET", "/automation/rules/ask_door/traces", None).await;
        text = r.json.to_string();
        if r.json[0]["ended"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        text.contains("not_allowed: u_cid, who attached it to its events, may not control Front door"),
        "the lock is left out for who attached it, though Ben may command it: {text}"
    );
    let ops: Vec<Option<String>> = lock(&c.ops)
        .iter()
        .filter(|o| o.device.as_deref() == Some(lock_id.as_str()))
        .map(|o| o.command.clone())
        .collect();
    assert!(ops.is_empty(), "nothing was sent to the lock: {ops:?}");
}

/// Whoever attached a rule to calendar events limits a run of it that has
/// a person behind it by all a command of theirs is judged by, as when it
/// runs with their rights alone: their hours, and as a child of the home,
/// the events of a calendar that is not their own.
#[tokio::test]
async fn who_attached_an_action_limits_a_run_with_a_person_behind_it_by_their_hours_and_as_a_child() {
    let f = family().await;
    let c = &f.h.core;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let fan = crate::helpers::add(c, "p_home", "Fan", None, toggle)
        .await
        .unwrap();
    // Cid may command everything, from the day after tomorrow on.
    let later: Rights = serde_json::from_value(json!({ "home": "control", "protected_kinds": true,
        "valid": { "from": date(f.today + 2) } }))
    .unwrap();
    let cid = person(c, "cid", later.clone()).await;
    let why = crate::automation::attacher_may(c, "p_home", &cid, &later, &fan, "main", "onoff", "turn_on")
        .unwrap_err();
    assert_eq!(
        why,
        "not_allowed: u_cid, who attached it to its events: their rights do not apply now"
    );
    // Mia, a child of the home, may control the family's calendar, but
    // changes none of its events.
    let control: Rights = serde_json::from_value(json!({ "home": "control" })).unwrap();
    let mia = person(c, "mia", control.clone()).await;
    crate::groups::settle(c).await.unwrap();
    let r = req(
        c,
        &f.amy,
        "PATCH",
        &format!("/people/{mia}"),
        Some(json!({ "groups": ["g_young_ones"] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let may = |command: &str| {
        crate::automation::attacher_may(c, "p_home", &mia, &control, &f.cal, "main", "calendar", command)
    };
    let why = may("add_event").unwrap_err();
    assert!(
        why.starts_with("not_allowed: u_mia, who attached it to its events: a child of the home"),
        "{why}"
    );
    assert_eq!(may("next"), Ok(()), "what changes no event is hers to give");
    assert_eq!(
        crate::automation::attacher_may(c, "p_home", &mia, &control, &fan, "main", "onoff", "turn_on"),
        Ok(()),
        "and the fan too"
    );
}

/// A notification to a group of people that says the family calendar's
/// title is saved when every one of the group's people sees that calendar,
/// as each run judges the group by its people (rules.md, "Levels").
#[tokio::test]
async fn a_notification_to_a_group_of_people_who_see_the_calendar_is_saved() {
    let f = family().await;
    let c = &f.h.core;
    let r = req(
        c,
        &f.amy,
        "POST",
        "/people/groups",
        Some(json!({ "name": "Parents", "rights": { "home": "none" }, "role": "resident" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let g = r.json["id"].as_str().unwrap().to_owned();
    for p in ["u_amy", "u_ben"] {
        let r = req(
            c,
            &f.amy,
            "PATCH",
            &format!("/people/{p}"),
            Some(json!({ "groups": [g] })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let doc = json!({ "format": 1, "type": "rule", "id": "tell_parents", "name": "Tell the parents", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "starts", "calendars": [f.cal] }],
        "then": [{ "id": "tell", "do": "notify", "to": [g], "message": [{ "expr": { "trigger": "event_title" } }] }] });
    let r = req(c, &f.amy, "POST", "/automation/rules", Some(doc)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}
