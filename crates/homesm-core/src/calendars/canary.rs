//! The privacy canary (architecture.md, A94; api.md, "Owners, levels and
//! rights"): a canary text in a personal calendar, and in a private event
//! of a home calendar, must not reach anyone on any path the calendars'
//! levels forbid. [`setup`] makes the home; each `canary_*` test reads one
//! group of paths as everyone who may not see the text, and
//! [`assert_clean`] says where it leaked. Later pieces add their own paths
//! here, as tests named `canary_*` on the same [`setup`]: the panel and the
//! card, traces, MCP and chat, CalDAV and feeds.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, format_rfc3339, now_ms};
use serde_json::{Value as Json, json};

use crate::api::Principal;
use crate::api::tests::{As, Home, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

/// The text that must not leak: in titles, notes and places.
pub(crate) const CANARY: &str = "Canary7f3q";

/// A home with a canary: Amy's personal calendar (others see it `busy`, the
/// default) with an event whose title, notes and place carry the canary;
/// the home's Family calendar with Amy's private event, the same; Ben who
/// lives there with Control of the home, Carl an administrator. Neither
/// Ben nor Carl may see the canary anywhere.
pub(crate) struct Canary {
    pub h: Home,
    pub amy: String,
    pub ben: String,
    pub carl: String,
    pub sa: String,
    pub sb: String,
    pub sc: String,
    /// Amy's personal calendar and its event.
    pub mine: String,
    pub mine_event: String,
    /// The Family calendar and Amy's private event in it.
    pub family: String,
    pub private_event: String,
    /// An event of the Family calendar everyone sees whole.
    pub open_event: String,
}

impl Canary {
    pub fn core(&self) -> &Arc<Core> {
        &self.h.core
    }
    pub async fn get(&self, s: &str, path: &str) -> crate::api::tests::Answer {
        call(self.core(), As::Cookie(s), None, "GET", path, None, &[]).await
    }
    /// The people who may not see the canary, with their sessions.
    pub fn others(&self) -> [(&str, &str); 2] {
        [
            ("ben", self.sb.as_str()),
            ("carl (administrator)", self.sc.as_str()),
        ]
    }
    /// A principal of a person, as a connection of theirs has it.
    pub fn principal(&self, person: &str) -> Principal {
        let rights = lock(&self.core().model)
            .people
            .get(person)
            .map(|p| p.rights.clone())
            .unwrap_or_default();
        Principal {
            person: person.into(),
            read_all: rights.is_admin(),
            rights,
            token: "t_test".into(),
            kind: "signed_in_device".into(),
            home: "p_home".into(),
            installation: Right::None,
            building: false,
        }
    }
}

/// Fails where the canary shows in `text`.
pub(crate) fn assert_clean(path: &str, who: &str, text: &str) {
    assert!(
        !text.contains(CANARY),
        "the canary reached {who} on {path}: {text}"
    );
}

pub(crate) async fn setup() -> Canary {
    setup_on(home().await).await
}

/// [`setup`] in a home made otherwise (one whose core connects to modules
/// the service manager runs).
pub(crate) async fn setup_on(h: Home) -> Canary {
    let c = h.core.clone();
    let amy = person(&c, "amy", Rights::administrator()).await;
    let ben = person(
        &c,
        "ben",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let carl = person(&c, "carl", Rights::administrator()).await;
    let (sa, sb, sc) = (session(&c, &amy), session(&c, &ben), session(&c, &carl));
    let post = |s: String, path: String, body: Json| {
        let c = c.clone();
        async move { call(&c, As::Cookie(&s), None, "POST", &path, Some(body), &[]).await }
    };
    let r = post(
        sa.clone(),
        "/calendars".into(),
        json!({ "name": "Amy's", "owner": amy }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let mine = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["owner"], amy.as_str());
    let r = post(sa.clone(), "/calendars".into(), json!({ "name": "Family" })).await;
    let family = r.json["id"].as_str().unwrap().to_owned();
    let now = now_ms();
    let ev = |title: &str, private: bool| {
        json!({
            "title": title, "starts": format_rfc3339(now + MINUTE), "ends": format_rfc3339(now + HOUR),
            "notes": format!("{CANARY} notes"), "place": format!("{CANARY} place"), "private": private,
            "tags": ["canary"],
        })
    };
    let r = post(
        sa.clone(),
        format!("/calendars/{mine}/events"),
        ev(&format!("{CANARY} dentist"), false),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let mine_event = r.json["id"].as_str().unwrap().to_owned();
    let r = post(
        sa.clone(),
        format!("/calendars/{family}/events"),
        ev(&format!("{CANARY} surprise"), true),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let private_event = r.json["id"].as_str().unwrap().to_owned();
    let r = post(
        sa.clone(),
        format!("/calendars/{family}/events"),
        json!({ "title": "Swimming", "starts": format_rfc3339(now + MINUTE), "ends": format_rfc3339(now + HOUR) }),
    )
    .await;
    let open_event = r.json["id"].as_str().unwrap().to_owned();
    Canary {
        h,
        amy,
        ben,
        carl,
        sa,
        sb,
        sc,
        mine,
        mine_event,
        family,
        private_event,
        open_event,
    }
}

/// Lets every calendar's moments happen up to `at`, each at its own time
/// (started, reminders, ended), as the calendars' task does.
pub(crate) fn moments_until(c: &Arc<Core>, at: i64) {
    let (ids, mut times): (Vec<String>, Vec<i64>) = {
        let k = lock(&c.calendars);
        let ids = k.cals.keys().cloned().collect();
        let times = k
            .index
            .values()
            .flat_map(|h| {
                h.calendars()
                    .into_iter()
                    .flat_map(|cal| {
                        h.of_calendar(&cal)
                            .flat_map(|o| [o.occurrence.starts, o.occurrence.ends])
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|t| *t <= at)
            .collect();
        (ids, times)
    };
    times.push(at);
    times.sort_unstable();
    times.dedup();
    for t in times {
        for id in &ids {
            super::publish(c, id, t + 1);
        }
    }
}

/// The weather at an event's place: the level gate comes first. Ben and
/// Carl see Amy's event and her private one at `busy`: 404, and the module
/// is never asked; for Amy it is, for the event's time alone, never with a
/// title or a place's text; the open event is told to everyone.
#[tokio::test]
async fn canary_the_weather_of_an_event() {
    let k = setup_on(crate::api::tests::home_with(vec!["online".into()]).await).await;
    lock(&k.core().model).meta.location = Some((51.50862, -0.16382));
    let asked = super::forecast_tests::weather_module(k.core()).await;
    let path = |cal: &str, ev: &str| format!("/calendar/forecast?calendar={cal}&event={ev}");
    for (who, s) in k.others() {
        for p in [path(&k.mine, &k.mine_event), path(&k.family, &k.private_event)] {
            let r = k.get(s, &p).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{who} {p}: {}", r.json);
            assert_clean(&p, who, &r.text);
        }
        assert!(asked.lock().unwrap().is_empty(), "{who}: the module was asked");
    }
    let r = k.get(&k.sa, &path(&k.mine, &k.mine_event)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["place"], "home",
        "a place's text alone, without a point: the home's"
    );
    assert_clean("/calendar/forecast", "the answer", &r.text);
    {
        let a = asked.lock().unwrap();
        assert_eq!(a.len(), 1);
        assert_clean("weather.forecast", "the module", &a[0].to_string());
    }
    for (who, s) in k.others() {
        let r = k.get(s, &path(&k.family, &k.open_event)).await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
    }
}

#[tokio::test]
async fn canary_the_api_at_each_level() {
    let k = setup().await;
    let now = now_ms();
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 2 * HOUR)
    );
    // Amy sees her own whole.
    let r = k.get(&k.sa, &format!("/calendar/items?{range}")).await;
    assert!(r.text.contains(CANARY), "{}", r.json);
    for (who, s) in k.others() {
        // Busy, the default for others: the time, never the text.
        for path in [
            "/calendars".to_owned(),
            format!("/calendar/items?{range}"),
            format!(
                "/calendar/days?from={}&to={}",
                &format_rfc3339(now)[..10],
                &format_rfc3339(now + 2 * 86_400_000)[..10]
            ),
            format!("/calendars/{}", k.mine),
            format!("/calendars/{}/occurrences?{range}", k.mine),
            format!("/calendars/{}/events/{}", k.mine, k.mine_event),
            format!("/calendars/{}/calendar.ics", k.mine),
            format!("/calendars/{}", k.family),
            format!("/calendars/{}/occurrences?{range}", k.family),
            format!("/calendars/{}/events/{}", k.family, k.private_event),
            format!("/calendars/{}/calendar.ics", k.family),
            "/calendar/view".to_owned(),
        ] {
            let r = k.get(s, &path).await;
            assert_eq!(r.status, StatusCode::OK, "{who} {path}: {}", r.json);
            assert_clean(&path, who, &r.text);
        }
        let r = k.get(s, &format!("/calendar/items?{range}")).await;
        let busy: Vec<&Json> = r.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["detail"] == "busy")
            .collect();
        assert_eq!(busy.len(), 2, "{who}: {}", r.json);
        assert!(
            busy.iter()
                .all(|i| i.get("title").is_none() && i["can"] == json!([]))
        );
        // The open event comes whole.
        assert!(r.text.contains("Swimming"));
        let r = k
            .get(s, &format!("/calendars/{}/events/{}", k.family, k.open_event))
            .await;
        assert_eq!(r.json["detail"], "full", "{who}: {}", r.json);
    }
    // Amy gives Ben titles: the title and place, never the notes.
    let r = call(
        k.core(),
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "levels": { "others": "busy", "people": { k.ben.clone(): "titles" } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = k
        .get(&k.sb, &format!("/calendars/{}/events/{}", k.mine, k.mine_event))
        .await;
    assert_eq!(r.json["detail"], "titles", "{}", r.json);
    assert!(r.json["title"].as_str().unwrap().contains(CANARY));
    assert!(r.json.get("notes").is_none() && r.json.get("tags").is_none());
    let r = k
        .get(&k.sc, &format!("/calendars/{}/events/{}", k.mine, k.mine_event))
        .await;
    assert_clean("an event at busy", "carl", &r.text);
    // Hidden from others: the calendar does not exist for them, administrators included.
    let r = call(
        k.core(),
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "levels": { "others": "hidden" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for (who, s) in k.others() {
        for path in [
            format!("/calendars/{}", k.mine),
            format!("/calendars/{}/events/{}", k.mine, k.mine_event),
            format!("/devices/{}", k.mine),
        ] {
            let r = k.get(s, &path).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{who} {path}: {}", r.json);
        }
        let r = k.get(s, "/calendars").await;
        assert!(!r.text.contains(&k.mine), "{who}: {}", r.json);
        let r = k.get(s, "/devices").await;
        assert!(!r.text.contains(&k.mine), "{who}: {}", r.json);
        // Nor can they write into it.
        let r = call(
            k.core(),
            As::Cookie(s),
            None,
            "POST",
            &format!("/calendars/{}/events", k.mine),
            Some(json!({ "title": "x", "starts": format_rfc3339(now) })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{who}: {}", r.json);
    }
    // Ben may not change Amy's private event in the Family calendar, though he controls it.
    let r = call(
        k.core(),
        As::Cookie(&k.sb),
        None,
        "PATCH",
        &format!("/calendars/{}/events/{}", k.family, k.private_event),
        Some(json!({ "title": "Mine now" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
}

#[tokio::test]
async fn canary_values_activity_and_history() {
    let k = setup().await;
    let c = k.core().clone();
    // Every moment of both events happens: started, soon, ended.
    moments_until(&c, now_ms() + 2 * HOUR);
    for id in [&k.mine, &k.family] {
        let vals: Vec<String> = lock(&c.model)
            .values
            .iter()
            .filter(|(key, _)| &key.0 == id)
            .map(|(_, v)| format!("{:?}", v.data))
            .collect();
        for v in &vals {
            assert_clean("values", "anyone", v);
        }
        for (who, s) in [
            ("amy", k.sa.as_str()),
            ("ben", k.sb.as_str()),
            ("carl", k.sc.as_str()),
        ] {
            for path in [
                format!("/devices/{id}"),
                format!("/history/activity?device={id}"),
                "/history/activity".into(),
            ] {
                let r = k.get(s, &path).await;
                // The log and the values carry no calendar text that is not
                // full for the whole household, for its owner too.
                assert_clean(&path, who, &r.text);
            }
        }
    }
    // The activity log has the moments, as "(private event)".
    let r = k
        .get(&k.sc, &format!("/history/activity?device={}", k.family))
        .await;
    assert!(r.text.contains(crate::calendar::PRIVATE_TEXT), "{}", r.json);
    // The open event's title is in the log: full for the whole household.
    assert!(r.text.contains("Swimming"), "{}", r.json);
    // A command's activity entry keeps times and ids alone.
    let cmd = crate::commands::command(
        &c,
        &crate::commands::Who::home("p_home"),
        &k.family,
        "main",
        "calendar",
        "add_event",
        &serde_json::from_value(
            json!({ "title": format!("{CANARY} by a rule"), "starts": format_rfc3339(now_ms() + 3 * HOUR), "private": true }),
        )
        .unwrap(),
        5_000,
        homesm_base::Cause {
            by: homesm_base::CauseBy::Rule,
            id: Some("r_canary".into()),
            parent: None,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(cmd["state"], "confirmed", "{cmd}");
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let r = k
        .get(&k.sc, &format!("/history/activity?device={}", k.family))
        .await;
    assert!(r.text.contains("add_event"), "{}", r.json);
    assert_clean("a command's activity entry", "carl", &r.text);
}

#[tokio::test]
async fn canary_topics() {
    let k = setup().await;
    let c = k.core().clone();
    let mut rx = c.bus.subscribe_shown();
    moments_until(&c, now_ms() + 2 * HOUR);
    // A change of the calendar sends its range, and its id only to who sees it.
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}/events/{}", k.mine, k.mine_event),
        Some(json!({ "notes": format!("{CANARY} more") })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let topics: BTreeSet<String> = [
        "values:all".to_owned(),
        format!("values:{}", k.mine),
        format!("values:{}", k.family),
        "activity".into(),
        "devices".into(),
        "calendar".into(),
    ]
    .into_iter()
    .collect();
    let mut sent = 0;
    while let Ok(ev) = rx.try_recv() {
        for who in [&k.ben, &k.carl, &k.amy] {
            let p = k.principal(who);
            if let Some(out) = crate::ws::route(&c, &p, &topics, &ev) {
                sent += 1;
                assert_clean("a topic", who, &out.to_string());
            }
        }
    }
    assert!(sent > 0);
    // Hidden from others: its id never reaches them on the topic calendar.
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "levels": { "others": "hidden" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut rx = c.bus.subscribe_shown();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}/events/{}", k.mine, k.mine_event),
        Some(json!({ "title": "Still mine" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    while let Ok(ev) = rx.try_recv() {
        for who in [&k.ben, &k.carl] {
            if let Some(out) = crate::ws::route(&c, &k.principal(who), &topics, &ev) {
                assert!(!out.to_string().contains(&k.mine), "{who}: {out}");
            }
        }
    }
}

#[tokio::test]
async fn canary_backups_and_the_package() {
    let k = setup().await;
    // The package carries a personal calendar only with its owner's package.
    let r = k.get(&k.sc, "/package").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        !r.text.contains(&k.mine),
        "the personal calendar went in the package"
    );
    assert!(!r.text.contains(&format!("{CANARY} dentist")));
    // The Family calendar's private event goes with its privacy.
    let line = r
        .text
        .lines()
        .filter_map(|l| serde_json::from_str::<Json>(l).ok())
        .find(|l| l["calendar_event"]["id"] == k.private_event.as_str())
        .unwrap();
    assert_eq!(line["calendar_event"]["private"], true, "{line}");
    let cal = r
        .text
        .lines()
        .filter_map(|l| serde_json::from_str::<Json>(l).ok())
        .find(|l| l["calendar"]["device"] == k.family.as_str())
        .unwrap();
    assert!(cal["calendar"].get("trusted").is_none(), "{cal}");
    // With the owner's package, it goes, with its owner.
    let r = call(
        k.core(),
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "package": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = k.get(&k.sc, "/package").await;
    let cal = r
        .text
        .lines()
        .filter_map(|l| serde_json::from_str::<Json>(l).ok())
        .find(|l| l["calendar"]["device"] == k.mine.as_str())
        .unwrap();
    assert_eq!(cal["calendar"]["owner"], k.amy.as_str(), "{cal}");
}

#[tokio::test]
async fn canary_a_person_who_leaves() {
    let k = setup().await;
    let c = k.core().clone();
    let id = k.mine.clone();
    super::person_left(&c, Some("p_home"), &k.amy).await;
    // Hidden at once: Ben does not find it; an administrator sees that it
    // is there, at busy, to keep it.
    let r = k.get(&k.sb, &format!("/calendars/{id}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    let r = k.get(&k.sc, &format!("/calendars/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["level"], "busy", "{}", r.json);
    assert_clean("a calendar whose owner left", "carl", &r.text);
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "owner": "home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    // Carl keeps it: a home calendar at the level Amy gave others (busy),
    // and every event keeps its privacy.
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "PATCH",
        &format!("/calendars/{id}"),
        Some(json!({ "owner": "home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["owner"], "home", "{}", r.json);
    assert_eq!(r.json["levels"]["others"], "busy", "{}", r.json);
    let r = k.get(&k.sb, &format!("/calendars/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_clean("a kept calendar", "ben", &r.text);
    // Ben's own calendar, nobody keeps: thirty days later it is gone.
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Ben's", "owner": k.ben })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let bens = r.json["id"].as_str().unwrap().to_owned();
    super::person_left(&c, Some("p_home"), &k.ben).await;
    super::sweep_left(&c, now_ms() + 29 * 86_400_000).await;
    assert!(lock(&c.calendars).cals.contains_key(&bens));
    super::sweep_left(&c, now_ms() + 31 * 86_400_000).await;
    assert!(!lock(&c.calendars).cals.contains_key(&bens));
    assert!(!lock(&c.model).devices.contains_key(&bens));
    let _ = &k.carl;
}

/// A wall panel and an agenda card (architecture.md, A94, "Surfaces"):
/// both read the calendars as the panel's person, a person of the panel's
/// own in no group, through the same routes the board and the card use.
/// Others' personal calendars and private events reach it at `busy`: the
/// time, never a title, place, person or tag.
#[tokio::test]
async fn canary_the_panel_and_the_card() {
    let k = setup().await;
    let c = k.core().clone();
    let kitchen = crate::api::tests::person(
        &c,
        "kitchen",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let sk = session(&c, &kitchen);
    let admin = |method: &'static str, path: String, body: Json| {
        let (c, s) = (c.clone(), k.sa.clone());
        async move { call(&c, As::Cookie(&s), None, method, &path, Some(body), &[]).await }
    };
    // The panel starts on the family board; its layer has an agenda card
    // that names Amy's personal calendar and the Family calendar.
    let r = admin(
        "POST",
        "/panels".into(),
        json!({ "name": "Kitchen", "start": "calendar", "calendar": { "days": 7, "chores": true } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let panel = r.json["id"].as_str().unwrap().to_owned();
    let card = json!({ "id": "c_agenda", "type": "agenda", "options": { "days": 2, "calendars": [k.mine, k.family] } });
    let r = admin(
        "PUT",
        format!("/panels/{panel}/screen"),
        json!({ "format": 2, "places": { "p_home": { "add": [card] } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let now = now_ms();
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 2 * HOUR)
    );
    let day = |d: i64| format_rfc3339(now + d * 86_400_000)[..10].to_owned();
    for path in [
        "/calendars".to_owned(),
        format!("/calendar/items?{range}"),
        format!("/calendar/items?{range}&calendars={},{}", k.mine, k.family),
        format!("/calendar/items?{range}&people={}", k.amy),
        format!("/calendar/days?from={}&to={}", day(0), day(7)),
        "/calendar/view".to_owned(),
        format!("/panels/{panel}"),
        format!("/panels/{panel}/screen"),
        "/lists/today".to_owned(),
    ] {
        let r = k.get(&sk, &path).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
        assert_clean(&path, "the kitchen panel", &r.text);
    }
    // What the card and the board draw: Amy's event and her private one as
    // busy, with nothing but their times; the open event whole.
    let r = k
        .get(
            &sk,
            &format!("/calendar/items?{range}&calendars={},{}", k.mine, k.family),
        )
        .await;
    let items = r.json["items"].as_array().unwrap();
    let busy: Vec<&Json> = items.iter().filter(|i| i["detail"] == "busy").collect();
    assert_eq!(busy.len(), 2, "{}", r.json);
    for i in &busy {
        for f in ["title", "place", "people", "tags", "origin"] {
            assert!(i.get(f).is_none(), "{f} at busy: {i}");
        }
        assert_eq!(i["can"], json!([]), "{i}");
    }
    let open: Vec<&Json> = items
        .iter()
        .filter(|i| i["event"] == k.open_event.as_str())
        .collect();
    assert_eq!(open.len(), 1, "{}", r.json);
    assert_eq!(open[0]["title"], "Swimming");
    // Amy's calendar is listed for the panel at busy, never as writable.
    let r = k.get(&sk, "/calendars").await;
    let mine = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == k.mine.as_str())
        .unwrap();
    assert_eq!(
        (mine["level"].as_str(), mine["writable"].as_bool()),
        (Some("busy"), Some(false)),
        "{mine}"
    );
    // The panel may not read her events whole, nor change them.
    let r = k
        .get(&sk, &format!("/calendars/{}/events/{}", k.mine, k.mine_event))
        .await;
    assert_clean("an event of Amy's", "the kitchen panel", &r.text);
    let r = call(
        &c,
        As::Cookie(&sk),
        None,
        "DELETE",
        &format!("/calendars/{}/events/{}", k.family, k.private_event),
        None,
        &[],
    )
    .await;
    assert!(
        r.status == StatusCode::FORBIDDEN || r.status == StatusCode::NOT_FOUND,
        "{}",
        r.json
    );
}

/// An MCP `tools/call` with a connection's secret, as an assistant sends it.
async fn mcp_tool(c: &Arc<Core>, secret: &str, name: &str, args: Json) -> Json {
    mcp_tool_from(c, secret, name, args, None).await
}

/// As [`mcp_tool`], from an address on the home's listener.
async fn mcp_tool_from(
    c: &Arc<Core>,
    secret: &str,
    name: &str,
    args: Json,
    from: Option<std::net::IpAddr>,
) -> Json {
    use axum::http::{HeaderMap, HeaderValue};
    let mut h = HeaderMap::new();
    h.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {secret}")).unwrap(),
    );
    h.insert("content-type", HeaderValue::from_static("application/json"));
    h.insert(
        "accept",
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    h.insert(
        "mcp-protocol-version",
        HeaderValue::from_static(crate::mcp::MODERN),
    );
    h.insert("mcp-method", HeaderValue::from_static("tools/call"));
    h.insert("mcp-name", HeaderValue::from_str(name).unwrap());
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": name, "arguments": args,
        "_meta": { "io.modelcontextprotocol/protocolVersion": crate::mcp::MODERN,
            "io.modelcontextprotocol/clientInfo": { "name": "canary", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {} } } });
    let r = crate::mcp::handle(
        c,
        &h,
        axum::body::Bytes::from(body.to_string()),
        crate::mcp::Via::Listener(from),
    )
    .await;
    let b = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&b).unwrap_or(Json::Null)
}

/// An assistant's connection of a person, as `POST /tokens/assistants` makes it.
async fn assistant(c: &Arc<Core>, session: &str, name: &str, level: &str) -> String {
    let r = call(
        c,
        As::Cookie(session),
        None,
        "POST",
        "/tokens/assistants",
        Some(json!({ "name": name, "level": level })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["secret"].as_str().unwrap().to_owned()
}

/// Traces: a rule Amy saved reads her calendars at her level; its trace
/// keeps a reference to the event, filled in at each reader's level, so the
/// administrator and Ben read "(private event)" where Amy reads the title,
/// in the API and in MCP `read_traces`.
#[tokio::test]
async fn canary_traces() {
    let k = setup().await;
    let c = k.core().clone();
    let doc = json!({ "format": 1, "type": "rule", "id": "canary_trace", "name": "Canary trace", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "added", "calendars": [k.mine, k.family] }],
        "then": [{ "id": "tell", "do": "notify", "to": [k.amy], "message": [{ "text": "added" }] }] });
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        "/automation/rules",
        Some(doc),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let now = now_ms();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        &format!("/calendars/{}/events", k.mine),
        Some(
            json!({ "title": format!("{CANARY} again"), "place": format!("{CANARY} place"),
            "starts": format_rfc3339(now + HOUR), "ends": format_rfc3339(now + 2 * HOUR) }),
        ),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let path = "/automation/rules/canary_trace/traces";
    // Amy, who saved it and owns the calendar, reads the title: the trace
    // holds the event, filled in when read.
    let mine = k.get(&k.sa, path).await;
    assert!(mine.json.to_string().contains(CANARY), "{}", mine.json);
    for (who, s) in k.others() {
        let r = k.get(s, path).await;
        assert_clean(path, who, &r.json.to_string());
    }
    // MCP read_traces, by an assistant of the administrator's.
    let secret = assistant(&c, &k.sc, "Carl's assistant", "see").await;
    let t = mcp_tool(
        &c,
        &secret,
        "read_traces",
        json!({ "type": "rule", "id": "canary_trace" }),
    )
    .await;
    assert!(t["result"].is_object(), "{t}");
    assert_clean("MCP read_traces", "carl's assistant", &t.to_string());
}

/// MCP: `read_calendar` and `describe_device` at the caller's level, the AI
/// surface's: Ben's and the administrator's assistants read neither Amy's
/// personal calendar nor her private event, and Amy's own reads her
/// personal calendar only once she lets assistants read it.
#[tokio::test]
async fn canary_mcp() {
    let k = setup().await;
    let c = k.core().clone();
    let now = now_ms();
    let (from, to) = (format_rfc3339(now - HOUR), format_rfc3339(now + 2 * HOUR));
    let all = json!({ "from": from, "to": to });
    let others = [
        ("ben", assistant(&c, &k.sb, "Ben's assistant", "control").await),
        (
            "carl (administrator)",
            assistant(&c, &k.sc, "Carl's assistant", "control").await,
        ),
    ];
    for (who, secret) in &others {
        let t = mcp_tool(&c, secret, "read_calendar", all.clone()).await;
        assert!(t["result"]["structuredContent"].is_object(), "{t}");
        assert!(
            t.to_string().contains("Swimming"),
            "{who} reads the open event: {t}"
        );
        assert_clean("MCP read_calendar", who, &t.to_string());
        let t = mcp_tool(&c, secret, "describe_device", json!({ "device": k.mine })).await;
        assert_clean("MCP describe_device", who, &t.to_string());
    }
    // Amy's own assistant: her personal calendar only with her `ai` on.
    let amy = assistant(&c, &k.sa, "Amy's assistant", "control").await;
    let hers = json!({ "from": from, "to": to, "calendars": [k.mine] });
    let t = mcp_tool(&c, &amy, "read_calendar", hers.clone()).await;
    assert!(!t.to_string().contains(CANARY), "{t}");
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "ai": true })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let t = mcp_tool(&c, &amy, "read_calendar", hers).await;
    assert!(t.to_string().contains(CANARY), "her own, once she lets it: {t}");
    for (who, secret) in &others {
        let t = mcp_tool(&c, secret, "read_calendar", all.clone()).await;
        assert_clean("MCP read_calendar after Amy's ai", who, &t.to_string());
    }
}

/// Chats: `/today` reads at the level of the chat's one person, and a chat
/// of several people as a group chat does: nothing of a personal calendar,
/// a private event at busy.
#[tokio::test]
async fn canary_chat() {
    let k = setup().await;
    let c = k.core().clone();
    let now = now_ms();
    let end = now + 2 * HOUR;
    let text_for = |reader: homesm_rules::Reader, surface: crate::calendar::Surface| {
        let m = lock(&c.model);
        let tz = m.tz_of("p_home").clone();
        let items = crate::automation::calendar::items_as(&c, &m, "p_home", &reader, surface, &[], now, end);
        crate::calendar_rules::today_text_for_tests("en", &items, &tz)
    };
    // A chat of Ben alone, and one of Carl alone.
    for (who, p) in [("ben", &k.ben), ("carl (administrator)", &k.carl)] {
        let t = text_for(
            homesm_rules::Reader::person(p.clone()),
            crate::calendar::Surface::App,
        );
        assert!(t.contains("Swimming"), "{who}: {t}");
        assert_clean("/today in a chat of one", who, &t);
    }
    // A chat of several people, Amy among them: as a group chat.
    let t = text_for(
        homesm_rules::Reader::default(),
        crate::calendar::Surface::GroupChat,
    );
    assert!(t.contains("Swimming"), "{t}");
    assert_clean("/today in a group chat", "the group", &t);
}

/// The command path (`POST /devices/{id}/command`, MCP's send_command,
/// rules) never touches an event its asker sees below full: by its id
/// refused, by its title not matched, with the same words as for a title
/// that is not there; a rule reads with its saver's eyes.
#[tokio::test]
async fn canary_the_command_path() {
    let k = setup().await;
    let c = &k.h.core;
    let who = |p: &str| crate::commands::Who {
        person: Some(p.to_owned()),
        rights: crate::model::Rights {
            home: crate::model::Right::Control,
            ..crate::model::Rights::default()
        },
        home: Some("p_home".into()),
        ignores_quiet_hours: false,
        by_hand: false,
        words: Vec::new(),
    };
    let cause = |p: &str| homesm_base::Cause {
        by: homesm_base::CauseBy::Person,
        id: Some(p.to_owned()),
        parent: None,
    };
    let run = |w: crate::commands::Who, command: &'static str, args: Json, by: homesm_base::Cause| {
        let c = c.clone();
        let fam = k.family.clone();
        async move {
            crate::commands::command(
                &c,
                &w,
                &fam,
                "main",
                "calendar",
                command,
                &serde_json::from_value(args).unwrap(),
                5_000,
                by,
                None,
            )
            .await
        }
    };
    let title = format!("{CANARY} surprise");
    // By its id: refused.
    let r = run(
        who(&k.ben),
        "remove_event",
        json!({ "title": "", "event": k.private_event }),
        cause(&k.ben),
    )
    .await;
    assert_eq!(r.err().map(|e| e.code), Some("forbidden"));
    let r = run(
        who(&k.ben),
        "change_event",
        json!({ "event": k.private_event, "title": "x" }),
        cause(&k.ben),
    )
    .await;
    assert_eq!(r.err().map(|e| e.code), Some("forbidden"));
    // By its title: as if it were not there.
    let gone = run(
        who(&k.ben),
        "remove_event",
        json!({ "title": "no such event at all" }),
        cause(&k.ben),
    )
    .await
    .unwrap();
    let r = run(
        who(&k.ben),
        "remove_event",
        json!({ "title": title }),
        cause(&k.ben),
    )
    .await
    .unwrap();
    assert_eq!(r["evidence"], gone["evidence"], "{r}");
    let r = run(
        who(&k.ben),
        "change_event",
        json!({ "find": title, "place": "x" }),
        cause(&k.ben),
    )
    .await
    .unwrap();
    assert_eq!(r["evidence"], "nothing to change: no event has this title", "{r}");
    // The same command by the system (an Also in copy, an undo) reads it whole.
    let r = run(
        crate::commands::Who::system(),
        "change_event",
        json!({ "find": title, "place": "Kitchen" }),
        homesm_base::Cause::system(),
    )
    .await
    .unwrap();
    assert_eq!(r["evidence"], "the event was changed", "{r}");
    // Amy's event is still hers, whole.
    let r = call(
        c,
        As::Cookie(&k.sa),
        None,
        "GET",
        &format!("/calendars/{}/events/{}", k.family, k.private_event),
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["title"], title.as_str(), "{}", r.json);
}

/// A synced calendar's private event, which everyone sees at busy: its
/// change, removal and restore through the API are refused before anything
/// reaches its module.
#[tokio::test]
async fn canary_a_synced_private_event_is_not_changed() {
    use homesm_protocol as proto;
    let k = setup().await;
    let c = &k.h.core;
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
            .kind("calendar"),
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
    let now = now_ms();
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g1", 1, now - 86_400_000, now + 37 * 86_400_000)
            .full(true)
            .upsert(vec![
                proto::CalendarOccurrence::new("p1", "p1", now + HOUR, now + 2 * HOUR)
                    .title(format!("{CANARY} synced"))
                    .private(true),
            ]),
    );
    for (method, path, body) in [
        (
            "PATCH",
            format!("/calendars/{g}/events/p1"),
            Some(json!({ "title": "x" })),
        ),
        ("DELETE", format!("/calendars/{g}/events/p1"), None),
        ("POST", format!("/calendars/{g}/events/p1/restore"), None),
    ] {
        let r = call(c, As::Cookie(&k.sb), None, method, &path, body, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}: {}", r.json);
        assert!(!r.json.to_string().contains(CANARY), "{}", r.json);
    }
}

/// A visitor (a guest who sees the home) learns no one's id, which is made
/// of a name, from any calendar answer: Amy's calendar's owner, the
/// creator and the people of the Family calendar's events come as
/// stand-ins (owner's decision 9; api.md, "People").
#[tokio::test]
async fn canary_a_visitor_learns_no_ones_id() {
    let k = setup().await;
    let c = k.core().clone();
    crate::groups::settle(&c).await.unwrap();
    let gus = person(
        &c,
        "gus",
        Rights {
            home: Right::See,
            ..Rights::default()
        },
    )
    .await;
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/people/{gus}"),
        Some(json!({ "groups": ["g_guests"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let sg = session(&c, &gus);
    let now = now_ms();
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 2 * HOUR)
    );
    for path in [
        "/calendars".to_owned(),
        format!("/calendar/items?{range}"),
        format!("/calendars/{}", k.mine),
        format!("/calendars/{}", k.family),
        format!("/calendars/{}/events/{}", k.family, k.open_event),
        format!("/calendars/{}/events/{}", k.family, k.private_event),
    ] {
        // A guest uses the home from its own network.
        let r = call(&c, As::Cookie(&sg), Some("192.168.1.20"), "GET", &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
        assert_clean(&path, "gus (a guest)", &r.text);
        for id in [&k.amy, &k.ben, &k.carl] {
            assert!(
                !r.text.contains(id.as_str()),
                "{id} reached gus on {path}: {}",
                r.json
            );
        }
    }
    // Ben, who lives here, gets them as they are.
    let r = k.get(&k.sb, "/calendars").await;
    assert!(r.text.contains(k.amy.as_str()), "{}", r.json);
}

/// A visitor, at home, on every path joined since the calendars' first
/// canary: Gus (a guest) and Oma (the inner circle) read the calendars, the
/// items, an event, the assistants' `read_calendar`, the answer of a wish
/// they send, a shopping list while Ben shops and Amy was told, a child's
/// four wishes and the people. Nowhere do they learn who Amy is: neither
/// her id (made of her name), nor her name, nor what the children call
/// her ("Mum"), nor the canary (owner's decision 9; api.md, "People").
#[tokio::test]
async fn canary_a_visitor_on_every_path() {
    let k = setup().await;
    let c = k.core().clone();
    crate::groups::settle(&c).await.unwrap();
    let see = || Rights {
        home: Right::See,
        ..Rights::default()
    };
    let gus = person(&c, "gus", see()).await;
    let oma = person(&c, "oma", see()).await;
    let mia = person(&c, "mia", Rights::default()).await;
    let ask = |s: String, from: &'static str, method: &'static str, path: String, body: Option<Json>| {
        let c = c.clone();
        async move { call(&c, As::Cookie(&s), Some(from), method, &path, body, &[]).await }
    };
    // A guest uses the home from its own network.
    const HOME: &str = "192.168.1.20";
    for (who, body) in [
        (&gus, json!({ "groups": ["g_guests"] })),
        (&oma, json!({ "groups": ["g_inner_circle"] })),
        (&mia, json!({ "groups": ["g_young_ones"] })),
        (&k.amy, json!({ "kids_name": "Mum" })),
    ] {
        let r = ask(k.sa.clone(), HOME, "PATCH", format!("/people/{who}"), Some(body)).await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
    }
    let r = ask(
        k.sa.clone(),
        HOME,
        "PUT",
        format!("/people/{mia}/wishes"),
        Some(json!({ "wishes": [
            { "icon": "🦁", "text": "Zoo" }, { "icon": "🍕", "text": "Pizza" },
            { "icon": "🎬", "text": "Film" }, { "icon": "🏊", "text": "Swimming" },
        ] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Amy's shopping list: Ben shops, and everyone who lives here is told, Amy too.
    let r = ask(
        k.sa.clone(),
        HOME,
        "POST",
        "/lists".into(),
        Some(json!({ "name": "Shopping", "kind": "shopping" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    let r = ask(
        k.sb.clone(),
        HOME,
        "POST",
        format!("/lists/{list}/trip"),
        Some(json!({ "family": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(
        r.text.contains(k.amy.as_str()),
        "the shopper's own answer says whom it told: {}",
        r.json
    );
    let now = now_ms();
    let (from, to) = (format_rfc3339(now - HOUR), format_rfc3339(now + 2 * HOUR));
    let range = format!("from={}&to={}", from.replace('+', "%2B"), to.replace('+', "%2B"));
    let leaks = |who: &str, path: &str, text: &str| {
        assert_clean(path, who, text);
        for x in [k.amy.as_str(), "\"amy\"", "Mum"] {
            assert!(!text.contains(x), "{x} reached {who} on {path}: {text}");
        }
    };
    for (who, id) in [("gus (a guest)", &gus), ("oma (the inner circle)", &oma)] {
        let s = session(&c, id);
        for path in [
            "/calendars".to_owned(),
            format!("/calendar/items?{range}"),
            format!("/calendars/{}", k.mine),
            format!("/calendars/{}/events/{}", k.family, k.open_event),
            format!("/calendars/{}/events/{}", k.family, k.private_event),
            format!("/lists/{list}"),
            "/lists".to_owned(),
            format!("/people/{mia}/wishes"),
            "/people".to_owned(),
        ] {
            let r = ask(s.clone(), HOME, "GET", path.clone(), None).await;
            assert!(
                r.status == StatusCode::OK
                    || r.status == StatusCode::NOT_FOUND
                    || r.status == StatusCode::FORBIDDEN,
                "{who} {path}: {}",
                r.json
            );
            leaks(who, &path, &r.text);
            // The list as they see it, while Ben shops.
            if path == format!("/lists/{list}") {
                assert_eq!(r.status, StatusCode::OK, "{who} sees the list: {}", r.json);
                assert!(r.json["trip"].is_object(), "{who}: {}", r.json);
            }
        }
        let r = ask(
            s.clone(),
            HOME,
            "POST",
            "/calendar/wish".into(),
            Some(json!({ "calendar": k.family, "title": "Zoo", "icon": "🦁" })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
        assert!(r.json["count"].as_u64().unwrap_or(0) >= 2, "{who}: {}", r.json);
        leaks(who, "POST /calendar/wish", &r.text);
        let r = ask(
            s.clone(),
            HOME,
            "POST",
            "/tokens/assistants".into(),
            Some(json!({ "name": format!("{who}'s assistant"), "level": "see" })),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{who}: {}", r.json);
        let secret = r.json["secret"].as_str().unwrap().to_owned();
        let t = mcp_tool_from(
            &c,
            &secret,
            "read_calendar",
            json!({ "from": from, "to": to }),
            HOME.parse().ok(),
        )
        .await;
        assert!(t["result"]["structuredContent"].is_object(), "{who}: {t}");
        assert!(
            t.to_string().contains("Swimming"),
            "{who} reads the open event: {t}"
        );
        leaks(who, "MCP read_calendar", &t.to_string());
    }
}

/// After a restore `calsync` still holds a calendar linked on this machine
/// after the backup was made: announced with no set-up conversation, and
/// the home's settings hold nothing of it.
/// Its account was given for other settings, so it is nobody's: Ben, who
/// lives here, sees nothing of it; the administrators see it at `busy` as
/// `link_again`, to remove it, and may not keep it as a home calendar; its
/// values and the log carry no title. A calendar of the home the module
/// no longer lists is `link_again` too. Once a while has passed, it goes
/// with the module's account.
#[tokio::test]
async fn canary_a_calendar_calsync_holds_that_the_home_does_not_know() {
    use homesm_protocol as proto;
    let k = setup().await;
    let c = &k.h.core;
    let device = |mid: &str| {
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
        .suggested_name(Some("Amy's Google"))
    };
    let id_of = |mid: &str| {
        lock(&c.model)
            .device_id_for(super::SYNC_MODULE, mid)
            .cloned()
            .unwrap()
    };
    // Linked before the backup: the home holds it.
    c.module_devices(super::SYNC_MODULE, vec![device("g_old")], false);
    let old = id_of("g_old");
    super::known(c, &old).await;
    super::adopt(c, &old).await;
    // The module after the restore: the one linked since, not the old one.
    c.module_devices(super::SYNC_MODULE, vec![device("g_new")], true);
    let new = id_of("g_new");
    let now = now_ms();
    // As the module sends it: its state, then its horizon.
    super::on_state(
        c,
        super::SYNC_MODULE,
        proto::CalendarState::new(
            "g_new",
            proto::SyncState::Ok,
            proto::CalendarAccountState::new("acc1", "google", proto::AccountWrite::Granted).own(true),
        )
        .synced_at(Some(now)),
    );
    for _ in 0..100 {
        if lock(&c.calendars).cals.contains_key(&new) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g_new", 1, now - 86_400_000, now + 37 * 86_400_000)
            .full(true)
            .upsert(vec![
                proto::CalendarOccurrence::new("r1", "r1", now - MINUTE, now + HOUR)
                    .title(format!("{CANARY} restored"))
                    .place(format!("{CANARY} clinic")),
            ]),
    );
    moments_until(c, now + 2 * HOUR);
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 2 * HOUR)
    );
    // Ben, who lives here: nothing of it.
    let r = k.get(&k.sb, "/calendars").await;
    assert!(!r.text.contains(&new), "{}", r.json);
    for path in [format!("/calendars/{new}"), format!("/devices/{new}")] {
        let r = k.get(&k.sb, &path).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}: {}", r.json);
    }
    let r = k.get(&k.sb, &format!("/calendar/items?{range}")).await;
    assert!(!r.text.contains(&new), "{}", r.json);
    // Amy and Carl, the administrators: at busy, to remove it.
    for (who, s) in [("amy", k.sa.as_str()), ("carl", k.sc.as_str())] {
        let r = k.get(s, "/calendars").await;
        let it = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == new.as_str())
            .cloned();
        assert!(it.is_some(), "{who}: {}", r.json);
        let it = it.unwrap();
        assert_eq!(
            (it["level"].as_str(), it["state"].as_str(), it["owner"].as_str()),
            (Some("busy"), Some("link_again"), Some("home")),
            "{who}: {it}"
        );
        assert_eq!(it["writable"], false, "{who}: {it}");
        for path in [
            format!("/calendar/items?{range}"),
            format!("/calendars/{new}/occurrences?{range}"),
            format!("/devices/{new}"),
            format!("/history/activity?device={new}"),
        ] {
            let r = k.get(s, &path).await;
            assert!(
                !r.text.contains("restored") && !r.text.contains("clinic"),
                "{who} {path}: {}",
                r.json
            );
        }
    }
    let vals: Vec<String> = lock(&c.model)
        .values
        .iter()
        .filter(|(key, _)| key.0 == new)
        .map(|(_, v)| format!("{:?}", v.data))
        .collect();
    assert!(!vals.is_empty());
    for v in &vals {
        assert_clean("values", "anyone", v);
    }
    // Not kept as a home calendar: its account was given for other settings.
    let r = call(
        c,
        As::Cookie(&k.sc),
        None,
        "PATCH",
        &format!("/calendars/{new}"),
        Some(json!({ "owner": "home" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/owner", "{}", r.json);
    // The old one, which the module no longer lists, says so.
    let r = k.get(&k.sa, &format!("/calendars/{old}")).await;
    assert_eq!(r.json["state"], "link_again", "{}", r.json);
    assert_eq!(r.json["level"], "full", "{}", r.json);
    // Not removed early; after 30 days it goes (its module, stopped here,
    // removes its account when it runs).
    super::sweep_left(c, now_ms() + 29 * 86_400_000).await;
    assert!(lock(&c.calendars).cals.contains_key(&new));
}

/// A place's point (iCalendar's GEO) and an end's own zone go with the
/// place: at `titles` and above, never at `busy`, on the API, the old
/// routes, an export and the places suggested; a point found for a synced
/// event too.
#[tokio::test]
async fn canary_places_and_points() {
    use homesm_protocol as proto;
    const POINT: &str = "51.12579";
    let k = setup().await;
    let c = &k.h.core;
    let now = now_ms();
    let ev = |private: bool| {
        json!({
            "title": format!("{CANARY} trip"), "starts": format_rfc3339(now + MINUTE), "ends": format_rfc3339(now + HOUR),
            "zone": "Europe/London", "end_zone": "America/New_York", "place": format!("{CANARY} airport"),
            "place_point": { "latitude": 51.12579, "longitude": -0.2932 }, "private": private,
        })
    };
    let sa = k.sa.clone();
    let post = |cal: String, body: Json| {
        let (c, sa) = (c.clone(), sa.clone());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "POST",
                &format!("/calendars/{cal}/events"),
                Some(body),
                &[],
            )
            .await
        }
    };
    let r = post(k.mine.clone(), ev(false)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let mine_trip = r.json["id"].as_str().unwrap().to_owned();
    let r = post(k.family.clone(), ev(true)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let family_trip = r.json["id"].as_str().unwrap().to_owned();
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 2 * HOUR)
    );
    // Amy sees both whole, with their points.
    let r = k.get(&k.sa, &format!("/calendar/items?{range}")).await;
    assert!(
        r.text.contains(POINT) && r.text.contains("America/New_York"),
        "{}",
        r.json
    );
    for (who, s) in k.others() {
        for path in [
            format!("/calendar/items?{range}"),
            format!("/calendars/{}/occurrences?{range}", k.mine),
            format!("/calendars/{}/events/{mine_trip}", k.mine),
            format!("/calendars/{}/calendar.ics", k.mine),
            format!("/calendars/{}/occurrences?{range}", k.family),
            format!("/calendars/{}/events/{family_trip}", k.family),
            format!("/calendars/{}/calendar.ics", k.family),
            "/calendar/places".to_owned(),
        ] {
            let r = k.get(s, &path).await;
            assert_eq!(r.status, StatusCode::OK, "{who} {path}: {}", r.json);
            assert_clean(&path, who, &r.text);
            assert!(
                !r.text.contains(POINT) && !r.text.contains("New_York") && !r.text.contains("GEO"),
                "a point or the other zone reached {who} on {path}: {}",
                r.text
            );
        }
    }
    // With titles, Ben sees the place, its point and the other zone.
    let r = call(
        c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "levels": { "others": "busy", "people": { k.ben.clone(): "titles" } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = k
        .get(&k.sb, &format!("/calendars/{}/events/{mine_trip}", k.mine))
        .await;
    assert_eq!(r.json["place_point"]["latitude"], 51.12579, "{}", r.json);
    assert_eq!(r.json["end_zone"], "America/New_York", "{}", r.json);
    let r = k.get(&k.sb, "/calendar/places").await;
    assert!(r.text.contains(POINT), "{}", r.json);
    // A point found for a synced event: kept by the core, never at busy.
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
            .kind("calendar"),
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
    super::on_horizon(
        c,
        super::SYNC_MODULE,
        proto::CalendarHorizon::new("g1", 1, now - 86_400_000, now + 37 * 86_400_000)
            .full(true)
            .upsert(vec![
                proto::CalendarOccurrence::new("p1", "p1", now + MINUTE, now + HOUR)
                    .title(format!("{CANARY} synced"))
                    .place(format!("{CANARY} cafe")),
            ]),
    );
    let r = call(
        c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{g}"),
        Some(json!({ "levels": { "others": "full", "people": { k.ben.clone(): "busy" } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{g}/events/p1"),
        Some(json!({ "place_point": { "latitude": 51.12579, "longitude": -0.2932 } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = k
        .get(&k.sa, &format!("/calendar/items?{range}&calendars={g}"))
        .await;
    assert!(r.text.contains(POINT), "{}", r.json);
    let r = k
        .get(&k.sb, &format!("/calendar/items?{range}&calendars={g}"))
        .await;
    assert!(
        r.text.contains("\"busy\"") && !r.text.contains(POINT),
        "{}",
        r.json
    );
}

/// Icons, stars and linked lists follow the title (api.md, "Icons, stars
/// and lists"): an event seen at `busy` gives none of them, on the items,
/// the event, and a list's events (`/calendar/linked/{list}`), the Kids
/// view's and a list page's paths.
#[tokio::test]
async fn canary_icons_stars_and_lists() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        "/lists",
        Some(json!({ "name": format!("{CANARY} gifts"), "kind": "todo" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    for (cal, ev) in [(&k.mine, &k.mine_event), (&k.family, &k.private_event)] {
        let r = call(
            &c,
            As::Cookie(&k.sa),
            None,
            "PATCH",
            &format!("/calendars/{cal}/events/{ev}"),
            Some(json!({ "icon": "🎁", "star": true, "lists": [list] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert_eq!(r.json["lists"], json!([list]), "Amy sees her own: {}", r.json);
    }
    let now = now_ms();
    let range = format!(
        "from={}&to={}",
        format_rfc3339(now - HOUR).replace('+', "%2B"),
        format_rfc3339(now + 24 * HOUR).replace('+', "%2B")
    );
    for (who, s) in k.others() {
        let paths = [
            format!("/calendar/items?{range}"),
            format!("/calendars/{}/events/{}", k.mine, k.mine_event),
            format!("/calendars/{}/events/{}", k.family, k.private_event),
            format!("/calendar/linked/{list}"),
        ];
        for path in paths {
            let r = k.get(s, &path).await;
            let text = r.json.to_string();
            assert_clean(&path, who, &text);
            assert!(!text.contains("🎁"), "the icon reached {who} on {path}: {text}");
            assert!(
                !text.contains("\"star\""),
                "the star reached {who} on {path}: {text}"
            );
            if !path.starts_with("/calendar/linked") {
                assert!(!text.contains(&list), "the link reached {who} on {path}: {text}");
            } else {
                assert_eq!(r.json["items"], json!([]), "{who} on {path}: {text}");
            }
        }
    }
}

/// A rule that would copy Amy's title into the Family calendar: Carl may
/// read Amy's calendar whole, but a rule he saves may not write its text
/// where the household reads it; the rule is refused when it is saved, and
/// nothing of the canary reaches the Family calendar.
#[tokio::test]
async fn canary_a_rule_copies_no_title_into_another_calendar() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PATCH",
        &format!("/calendars/{}", k.mine),
        Some(json!({ "levels": { "others": "busy", "people": { k.carl.clone(): "full" } } })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let doc = json!({ "format": 1, "type": "rule", "id": "canary_copy", "name": "Canary copy", "enabled": true,
        "when": [{ "id": "t", "kind": "calendar", "moment": "starts", "calendars": [k.mine] }],
        "then": [{ "id": "copy", "do": "command", "target": { "device": k.family, "part": "main" }, "capability": "calendar",
                   "command": "add_event", "args": { "title": { "trigger": "event_title" }, "starts": { "fn": "now" } } }] });
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "POST",
        "/automation/rules",
        Some(doc),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert!(r.text.contains("calendar_text"), "{}", r.json);
    let week = format!(
        "/calendar/items?from={}&to={}&calendars={}",
        format_rfc3339(now_ms() - HOUR).replace('+', "%2B"),
        format_rfc3339(now_ms() + 48 * HOUR).replace('+', "%2B"),
        k.family
    );
    for (who, s) in k.others() {
        let r = k.get(s, &week).await;
        assert_clean("the Family calendar", who, &r.text);
    }
}

/// A place given to an event that is then made private, or removed, is no
/// longer among the places used before (`/calendar/places`) for those who
/// see the calendar; a place another event still has stays.
#[tokio::test]
async fn canary_a_place_made_private_or_removed() {
    let k = setup().await;
    let c = &k.h.core;
    let now = now_ms();
    let send = |method: &'static str, path: String, body: Option<Json>| {
        let (c, sa) = (c.clone(), k.sa.clone());
        async move { call(&c, As::Cookie(&sa), None, method, &path, body, &[]).await }
    };
    let add = |place: &str| {
        send(
            "POST",
            format!("/calendars/{}/events", k.family),
            Some(json!({
                "title": "Appointment", "starts": format_rfc3339(now + MINUTE), "ends": format_rfc3339(now + HOUR),
                "place": format!("{CANARY} {place}"),
            })),
        )
    };
    let places = || async { k.get(&k.sb, "/calendar/places").await.text };
    // Given, Ben sees it suggested; made private, it is gone.
    let r = add("clinic").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let clinic = r.json["id"].as_str().unwrap().to_owned();
    assert!(places().await.contains("clinic"), "Ben is shown the place first");
    let r = send(
        "PATCH",
        format!("/calendars/{}/events/{clinic}", k.family),
        Some(json!({ "private": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let text = places().await;
    assert!(
        !text.contains("clinic"),
        "a private event's place reached Ben: {text}"
    );
    // Two events with one place: it stays until the last is removed.
    let mut bakery = Vec::new();
    for _ in 0..2 {
        let r = add("bakery").await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        bakery.push(r.json["id"].as_str().unwrap().to_owned());
    }
    for (i, id) in bakery.iter().enumerate() {
        let r = send("DELETE", format!("/calendars/{}/events/{id}", k.family), None).await;
        assert!(r.status.is_success(), "{}", r.json);
        let text = places().await;
        assert_eq!(text.contains("bakery"), i == 0, "after {} removed: {text}", i + 1);
    }
    for (who, s) in k.others() {
        let r = k.get(s, "/calendar/places").await;
        assert_clean("/calendar/places", who, &r.text);
    }
}
