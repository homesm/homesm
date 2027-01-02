//! Groups of people: what a person has with their group (the wider of
//! each), hours within both the group's and their own, the group's role in
//! presence, Hosts kept, a group removed leaving its people what they had,
//! and undo; through the API as the program serves it.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use homesm_base::time::{MINUTE, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::hours::{Period, Validity};

fn period(days: &[&str], from: &str, to: &str) -> Period {
    Period {
        days: days.iter().map(|d| (*d).to_owned()).collect(),
        from: from.into(),
        to: to.into(),
    }
}

const EVERY_DAY: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

/// Every minute of a week from Monday 9 November 2026, UTC.
fn week() -> impl Iterator<Item = i64> {
    let monday = at("2026-11-09T01:00:00Z");
    (0..7 * 24 * 60).map(move |m| monday + m * MINUTE)
}

fn on(periods: &[Period], t: i64) -> bool {
    crate::hours::weekly_on(&TimeZone::utc(), periods, t)
}

#[test]
fn a_person_has_the_wider_of_their_groups_and_their_own() {
    let own = Rights {
        home: Right::None,
        places: BTreeMap::from([("p_kids".to_owned(), Right::See)]),
        devices: BTreeMap::from([("d_garage".to_owned(), Right::Control)]),
        protected_kinds: true,
        ..Default::default()
    };
    let group = Rights {
        home: Right::Control,
        places: BTreeMap::from([("p_kids".to_owned(), Right::Configure)]),
        home_network_only: true,
        valid: Some(Validity {
            weekly: vec![period(&EVERY_DAY, "07:00", "22:00")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let r = effective(&own, Some(&group), true);
    assert_eq!(r.home, Right::Control);
    assert_eq!(
        r.places.get("p_kids"),
        Some(&Right::Configure),
        "the wider of the two"
    );
    assert_eq!(
        r.devices.get("d_garage"),
        Some(&Right::Control),
        "a garage door of their own"
    );
    assert!(
        r.protected_kinds,
        "given to the person, not taken away by the group"
    );
    assert!(r.home_network_only, "the group's limit holds for its people");
    let v = r.valid.as_ref().unwrap();
    assert!(v.weekly.is_empty() && v.from.is_none());
    assert_eq!(v.group_weekly, group.valid.as_ref().unwrap().weekly);
    // Someone given more than the group never has less than their own.
    let more = Rights {
        home: Right::Configure,
        ..Default::default()
    };
    assert_eq!(effective(&more, Some(&group), true).home, Right::Configure);
    // Without a sign-in, a group gives nothing.
    assert_eq!(
        effective(&Rights::default(), Some(&group), false),
        Rights::default()
    );
    assert_eq!(effective(&own, None, true), own);
}

#[test]
fn hours_hold_within_both_the_groups_and_their_own() {
    let tz = TimeZone::named("Europe/London").unwrap();
    // A weekend guest, in a group that is not used after 22:00.
    let own = Rights {
        home: Right::Control,
        valid: Some(Validity {
            from: Some("2026-11-13".into()),
            until: Some("2026-11-15".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let group = Rights {
        valid: Some(Validity {
            weekly: vec![period(&EVERY_DAY, "07:00", "22:00")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let v = own.joined(&group).valid.unwrap();
    assert!(v.open_at(&tz, at("2026-11-13T10:00:00Z")), "Friday 10:00");
    assert!(
        !v.open_at(&tz, at("2026-11-13T22:30:00Z")),
        "Friday 22:30: the group's hours"
    );
    assert!(
        !v.open_at(&tz, at("2026-11-12T10:00:00Z")),
        "Thursday: their own dates"
    );
    assert!(
        !v.open_at(&tz, at("2026-11-16T10:00:00Z")),
        "Monday: their own dates"
    );
    assert_eq!(
        v.closes_after(&tz, at("2026-11-13T10:00:00Z")),
        Some(at("2026-11-13T22:00:00Z"))
    );
    assert_eq!(
        v.opens_after(&tz, at("2026-11-13T22:30:00Z")),
        Some(at("2026-11-14T07:00:00Z"))
    );
    assert_eq!(
        v.opens_after(&tz, at("2026-11-15T22:30:00Z")),
        None,
        "never again"
    );
    // Weekly hours of both: only where they meet.
    let both = Rights {
        valid: Some(Validity {
            weekly: vec![period(&["tue"], "06:00", "09:00")],
            ..Default::default()
        }),
        ..Default::default()
    }
    .joined(&group)
    .valid
    .unwrap();
    assert!(!both.open_at(&tz, at("2026-11-10T06:30:00Z")), "Tuesday 06:30");
    assert!(both.open_at(&tz, at("2026-11-10T07:30:00Z")), "Tuesday 07:30");
    // A group's hours are its own to set: a person's are refused with them.
    assert_eq!(
        v.check("/rights/valid").unwrap_err().0,
        "/rights/valid/group_weekly"
    );
}

#[test]
fn weekly_hours_together_are_the_minutes_both_hold() {
    let cases: Vec<(Vec<Period>, Vec<Period>)> = vec![
        (
            vec![period(&EVERY_DAY, "07:00", "22:00")],
            vec![period(&["tue"], "09:00", "12:00")],
        ),
        (
            vec![period(&["sat"], "20:00", "02:00")],
            vec![period(&EVERY_DAY, "01:00", "23:00")],
        ),
        (
            vec![period(&["sat"], "22:00", "02:00")],
            vec![period(&EVERY_DAY, "00:00", "24:00")],
        ),
        (
            vec![
                period(&["mon", "wed", "fri"], "15:00", "18:30"),
                period(&["sun"], "22:00", "03:00"),
            ],
            vec![
                period(&["mon", "tue", "wed", "thu", "fri"], "16:00", "24:00"),
                period(&["mon"], "00:00", "02:00"),
            ],
        ),
    ];
    for (a, b) in &cases {
        let both = crate::hours::intersect(a, b).unwrap();
        assert!(both.len() <= crate::hours::MAX_PERIODS);
        for t in week() {
            assert_eq!(
                on(&both, t),
                on(a, t) && on(b, t),
                "{a:?} with {b:?} at {t}: {both:?}"
            );
        }
    }
    assert_eq!(
        crate::hours::intersect(&cases[0].0, &cases[0].1).unwrap(),
        vec![period(&["tue"], "09:00", "12:00")]
    );
    assert_eq!(
        crate::hours::intersect(&cases[2].0, &cases[2].1).unwrap(),
        vec![period(&["sat"], "22:00", "02:00")],
        "a night stays one period past midnight"
    );
    assert_eq!(
        crate::hours::intersect(&[period(&["tue"], "23:00", "24:00")], &cases[0].0),
        None,
        "hours that never meet"
    );
    assert_eq!(
        crate::hours::intersect(&[], &cases[0].1).unwrap(),
        cases[0].1,
        "none: every hour"
    );
}

#[test]
fn a_removed_group_leaves_what_it_gave() {
    let tz = TimeZone::utc();
    let own = Rights {
        home: Right::See,
        valid: Some(Validity {
            from: Some("2026-11-01".into()),
            weekly: vec![period(&["tue"], "08:00", "13:00")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let group = Rights {
        home: Right::Control,
        home_network_only: true,
        valid: Some(Validity {
            weekly: vec![period(&EVERY_DAY, "09:00", "22:00")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let had = effective(&own, Some(&group), true);
    let kept = removal_own(&own, &group).unwrap();
    assert_eq!(kept.home, Right::Control);
    assert!(kept.home_network_only);
    let v = kept.valid.as_ref().unwrap();
    assert!(v.group_weekly.is_empty(), "only a person's own hours are kept");
    assert_eq!(v.weekly, vec![period(&["tue"], "09:00", "13:00")]);
    assert_eq!(v.from.as_deref(), Some("2026-11-01"));
    assert!(v.check("/v").is_ok(), "what is kept is taken back as it is");
    for t in week() {
        assert_eq!(
            had.valid.as_ref().unwrap().open_at(&tz, t),
            v.open_at(&tz, t),
            "nobody gains or loses an hour at {t}"
        );
    }
    // Hours that never met the group's: no rights at all, as before.
    let never = Rights {
        home: Right::See,
        valid: Some(Validity {
            weekly: vec![period(&["tue"], "23:00", "24:00")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let kept = removal_own(&never, &group).unwrap();
    assert_eq!(kept.widest(), Right::None);
    assert!(!kept.protected_kinds);
    // Without hours of its own, the group's become the person's.
    let none = removal_own(&Rights::default(), &group).unwrap();
    assert_eq!(none.valid.unwrap().weekly, group.valid.unwrap().weekly);
}

fn ids(v: &Json, key: &str) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|g| g[key].as_str().unwrap_or_default().to_owned())
        .collect()
}

async fn last_change(core: &Arc<Core>, who: As<'_>, subject: &str) -> String {
    let r = call(
        core,
        who,
        None,
        "GET",
        &format!("/changes?subject={subject}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["entries"][0]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn groups_through_the_api() {
    let h = home().await;
    let core = &h.core;
    settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy_s = session(core, &amy);
    let me = As::Cookie(&amy_s);
    let get = |path: &'static str| call(core, me, None, "GET", path, None, &[]);

    // The four ready-made groups, first, by their preset, without a name.
    let r = get("/people/groups").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        ids(&r.json, "preset"),
        ["hosts", "young_ones", "inner_circle", "guests"]
    );
    assert!(r.json.as_array().unwrap().iter().all(|g| g["name"].is_null()));
    assert_eq!(r.json[0]["rights"]["home"], json!("administer"));
    // Chat's defaults for a ready-made group show as its own, with no row.
    assert_eq!(
        r.json[1]["rights"],
        json!({ "home": "control", "protected_kinds": false, "chat": { "level": "full", "with": ["g_hosts", "g_inner_circle", "g_young_ones"] } })
    );
    assert_eq!(r.json[3]["rights"]["home_network_only"], json!(true));
    assert_eq!(r.json[3]["role"], json!("visitor"));
    // A page that hands Young ones' rights back as they were shown, its
    // chat default with `with` in another order, stores no chat for it.
    let mut back = r.json[1]["rights"].clone();
    back["chat"]["with"] = json!(["g_young_ones", "g_hosts", "g_inner_circle"]);
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_young_ones",
        Some(json!({ "rights": back })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let stored: String = core
        .db
        .call(|d| {
            d.home
                .query_row(
                    "SELECT rights FROM person_group WHERE id = 'g_young_ones'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(!stored.contains("chat"), "no row for the default: {stored}");
    assert_eq!(
        r.json["rights"]["chat"],
        json!({ "level": "full", "with": ["g_hosts", "g_inner_circle", "g_young_ones"] })
    );

    // People from before groups are in none and keep their rights.
    let luka = person(
        core,
        "luka",
        Rights {
            home: Right::None,
            devices: BTreeMap::from([("d_garage".to_owned(), Right::Control)]),
            ..Default::default()
        },
    )
    .await;
    let r = call(core, me, None, "GET", &format!("/people/{luka}"), None, &[]).await;
    assert!(r.json.get("groups").is_none());
    assert_eq!(r.json["effective"], r.json["rights"]);

    // Moved into Young ones: its rights besides the garage door of his own.
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{luka}"),
        Some(json!({ "groups": ["g_young_ones"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["groups"], json!(["g_young_ones"]));
    assert_eq!(
        r.json["rights"]["home"],
        json!("none"),
        "his own stay as they were"
    );
    assert_eq!(r.json["effective"]["home"], json!("control"));
    assert_eq!(r.json["effective"]["devices"]["d_garage"], json!("control"));
    assert_eq!(
        lock(&core.model).people[&luka].rights.home,
        Right::Control,
        "what the command path reads"
    );
    let luka_s = session(core, &luka);
    let r = call(core, As::Cookie(&luka_s), None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["rights"]["home"], json!("control"));
    let r = call(
        core,
        As::Cookie(&luka_s),
        None,
        "GET",
        "/people/groups",
        None,
        &[],
    )
    .await;
    assert_eq!(
        ids(&r.json, "id"),
        ["g_young_ones"],
        "anyone else sees their own group"
    );
    assert!(r.json[0].get("people").is_none());
    let r = call(
        core,
        As::Cookie(&luka_s),
        None,
        "PATCH",
        &format!("/people/{luka}"),
        Some(json!({ "groups": ["g_hosts"] })),
        &[],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "only an administrator moves people"
    );
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{luka}"),
        Some(json!({ "groups": ["g_nowhere"] })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/groups"))
    );

    // Undo: moving someone is a change of the person, undone like one.
    let c = last_change(core, me, &luka).await;
    let r = call(core, me, None, "POST", &format!("/changes/{c}/undo"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(lock(&core.model).groups.of(FIRST_HOME, &luka).is_empty());
    assert_eq!(lock(&core.model).people[&luka].rights.home, Right::None);
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{luka}"),
        Some(json!({ "groups": ["g_young_ones"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);

    // Presence: the group's role counts, the person's own is kept.
    let mia = person(
        core,
        "mia",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    )
    .await;
    crate::presence::person_added(core, FIRST_HOME, &mia, false);
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{mia}"),
        Some(json!({ "groups": ["g_guests"] })),
        &[],
    )
    .await;
    assert_eq!(r.json["role"], json!("visitor"));
    let r = call(
        core,
        me,
        None,
        "GET",
        &format!("/people/{mia}/presence"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        r.json["role"],
        json!("resident"),
        "her own, for when she leaves the group"
    );
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{mia}"),
        Some(json!({ "home": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = get("/presence").await;
    assert_eq!(
        (
            r.json["residents_home"].as_u64(),
            r.json["visitors_home"].as_u64()
        ),
        (Some(0), Some(1)),
        "{}",
        r.json
    );

    // A group's hours and limits hold for its people: their own and the group's.
    let night = json!({ "home": "none", "protected_kinds": false, "home_network_only": true,
        "valid": { "weekly": [{ "days": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"], "from": "07:00", "to": "22:00" }] } });
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_guests",
        Some(json!({ "rights": night })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(core, me, None, "GET", &format!("/people/{mia}"), None, &[]).await;
    assert_eq!(
        r.json["effective"]["valid"]["group_weekly"][0]["from"],
        json!("07:00")
    );
    assert_eq!(r.json["effective"]["home_network_only"], json!(true));
    let mia_s = session(core, &mia);
    let away = call(
        core,
        As::Cookie(&mia_s),
        Some("203.0.113.9"),
        "GET",
        "/session",
        None,
        &[],
    )
    .await;
    assert_eq!(away.code(), "home_network_only");
    let dates = json!({ "home": "none", "valid": { "from": "2026-11-13" } });
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_guests",
        Some(json!({ "rights": dates })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/rights/valid"))
    );

    // Undo a group's change; a ready-made group's name back with null.
    let c = last_change(core, me, "g_guests").await;
    let r = call(core, me, None, "POST", &format!("/changes/{c}/undo"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(lock(&core.model).groups.by_id["g_guests"].rights.valid.is_none());
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_guests",
        Some(json!({ "name": "Visitors" })),
        &[],
    )
    .await;
    assert_eq!(r.json["name"], json!("Visitors"));
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_guests",
        Some(json!({ "name": null })),
        &[],
    )
    .await;
    assert!(r.json["name"].is_null() && r.json["preset"] == json!("guests"));

    // Hosts: never removed, and its last person stays in it.
    let r = call(core, me, None, "DELETE", "/people/groups/g_hosts", None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "groups": ["g_hosts"], "rights": { "home": "none" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["effective"]["home"],
        json!("administer"),
        "an administrator through Hosts"
    );
    let r = call(
        core,
        me,
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "groups": [] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "the last host");
    let r = call(core, me, None, "DELETE", &format!("/people/{amy}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "the last host is not removed");
    // Hosts' rights keep an administrator at all hours.
    let narrow = json!({ "home": "control", "protected_kinds": true });
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_hosts",
        Some(json!({ "rights": narrow })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let evenings = json!({ "home": "administer", "protected_kinds": true, "valid": { "weekly": [{ "days": ["mon"], "from": "18:00", "to": "22:00" }] } });
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_hosts",
        Some(json!({ "rights": evenings })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "an administrator at all hours");

    // A group of one's own; removing it leaves its people what they had.
    let r = call(
        core,
        me,
        None,
        "POST",
        "/people/groups",
        Some(json!({ "name": "Cleaners", "rights": night })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        (r.json["id"].as_str(), r.json["role"].as_str()),
        (Some("g_cleaners"), Some("visitor"))
    );
    let r = call(
        core,
        me,
        None,
        "PATCH",
        "/people/groups/g_cleaners",
        Some(json!({ "name": null })),
        &[],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a group of one's own keeps a name"
    );
    let mut had = lock(&core.model).people[&luka].rights.clone();
    // Chat's `with` loses the group removed, and keeps its limit.
    if let Some(w) = had.chat.as_mut().and_then(|c| c.with.as_mut()) {
        w.retain(|g| g != "g_young_ones");
    }
    let r = call(core, me, None, "DELETE", "/people/groups/g_young_ones", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    {
        let m = lock(&core.model);
        assert!(m.groups.of(FIRST_HOME, &luka).is_empty());
        assert_eq!(m.people[&luka].rights, had, "nobody gains or loses anything");
        assert_eq!(m.people[&luka].own, had);
    }
    let r = call(core, me, None, "GET", &format!("/people/{luka}"), None, &[]).await;
    assert_eq!(r.json["rights"]["home"], json!("control"));
    let c = last_change(core, me, "g_young_ones").await;
    let r = call(core, me, None, "GET", &format!("/changes/{c}"), None, &[]).await;
    assert_eq!(
        (r.json["what"].as_str(), r.json["undo"].as_str()),
        (Some("group.removed"), Some("not_possible"))
    );
    let c = last_change(core, me, &luka).await;
    let r = call(core, me, None, "GET", &format!("/changes/{c}"), None, &[]).await;
    assert_eq!(r.json["what"], json!("person.group_removed"));
    assert_eq!(r.json["before"]["groups"], json!(["g_young_ones"]));

    // At most 32 groups in a home.
    let mut status = StatusCode::CREATED;
    for n in 0..MAX_GROUPS {
        let r = call(
            core,
            me,
            None,
            "POST",
            "/people/groups",
            Some(json!({ "name": format!("Group {n}") })),
            &[],
        )
        .await;
        status = r.status;
        if status != StatusCode::CREATED {
            assert_eq!(r.json["error"]["limit"], json!("groups"));
            break;
        }
    }
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(lock(&core.model).groups.in_scope(FIRST_HOME).len(), MAX_GROUPS);
}

#[tokio::test]
async fn the_groups_come_back_from_home_db() {
    let h = home().await;
    let core = &h.core;
    settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::default()).await;
    let s = session(core, &amy);
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{bo}"),
        Some(json!({ "groups": ["g_inner_circle"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.by_id.len(), 4);
    assert_eq!(read.ids_of(FIRST_HOME, &bo), vec!["g_inner_circle".to_owned()]);
    assert_eq!(
        read.by_id["g_inner_circle"],
        lock(&core.model).groups.by_id["g_inner_circle"]
    );
    // Settling again makes nothing new: Hosts is there.
    settle(core).await.unwrap();
    assert_eq!(lock(&core.model).groups.by_id.len(), 4);
}

#[tokio::test]
async fn in_a_building_each_home_has_groups_of_its_own() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let here = Some("127.0.0.1");
    let r = call(
        core,
        me,
        here,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        core,
        me,
        here,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let fid = r.json["id"].as_str().unwrap().to_owned();
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    // The flat's own ready-made groups, besides the common areas'.
    let r = call(core, me, here, "GET", &f("/people/groups"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let hosts = r.json[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(hosts, "g_hosts_flat_1");
    assert_eq!(
        ids(&r.json, "preset"),
        ["hosts", "young_ones", "inner_circle", "guests"]
    );
    // Its first member runs it: in Hosts with nothing of her own.
    let r = call(
        core,
        me,
        here,
        "POST",
        &f("/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": crate::api::tests::PASSWORD, "rights": { "home": "none" }, "groups": [hosts] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let rita = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(
        lock(&core.model)
            .building
            .membership(&fid, &rita)
            .map(|x| x.rights.home),
        Some(Right::Administer)
    );
    let rs = session(core, &rita);
    let her = As::Cookie(&rs);
    let r = call(core, her, here, "GET", "/session", None, &[]).await;
    assert_eq!(
        (r.json["home"].as_str(), r.json["rights"]["home"].as_str()),
        (Some(fid.as_str()), Some("administer"))
    );
    let r = call(core, her, here, "GET", "/people/groups", None, &[]).await;
    assert_eq!(
        r.json[0]["id"],
        json!(hosts),
        "the flat's groups, not the common areas'"
    );
    // Another home's group is not one of hers, and the last host stays.
    let r = call(
        core,
        her,
        here,
        "PATCH",
        &format!("/people/{rita}"),
        Some(json!({ "groups": ["g_guests"] })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/groups"))
    );
    let r = call(
        core,
        her,
        here,
        "PATCH",
        &format!("/people/{rita}"),
        Some(json!({ "groups": [] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // The flat's Hosts keep an administrator at all hours.
    let r = call(
        core,
        her,
        here,
        "PATCH",
        &format!("/people/groups/{hosts}"),
        Some(json!({ "rights": { "home": "control" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
}

/// A person in several groups has the broader of each: the garage of one
/// and the summer house of another; with Hosts besides Guests, everything,
/// at all hours, from anywhere, and they live here.
#[test]
fn several_groups_add_up() {
    let garage = Rights {
        places: [("p_garage".to_owned(), Right::Control)].into(),
        protected_kinds: true,
        ..Default::default()
    };
    let summer = Rights {
        places: [("p_summer_house".to_owned(), Right::Configure)].into(),
        ..Default::default()
    };
    let both = together(&[&garage, &summer]).unwrap();
    assert_eq!(both.places.get("p_garage"), Some(&Right::Control));
    assert_eq!(both.places.get("p_summer_house"), Some(&Right::Configure));
    assert!(both.protected_kinds, "locks when any gives them");
    assert_eq!(both.home, Right::None);

    let guests = Rights {
        valid: Some(Validity {
            weekly: serde_json::from_value(
                serde_json::json!([{ "days": ["mon"], "from": "08:00", "to": "22:00" }]),
            )
            .unwrap(),
            ..Default::default()
        }),
        home_network_only: true,
        ..Default::default()
    };
    let hosts = Rights {
        home: Right::Administer,
        protected_kinds: true,
        ..Default::default()
    };
    let r = together(&[&guests, &hosts]).unwrap();
    assert_eq!(r.home, Right::Administer);
    assert!(r.valid.is_none(), "Hosts has no hours: none hold");
    assert!(!r.home_network_only, "only when every group asks for it");
    // Two groups with hours: allowed whenever either allows.
    let later = Rights {
        valid: Some(Validity {
            weekly: serde_json::from_value(
                serde_json::json!([{ "days": ["sat"], "from": "10:00", "to": "12:00" }]),
            )
            .unwrap(),
            ..Default::default()
        }),
        home_network_only: true,
        ..Default::default()
    };
    let r = together(&[&guests, &later]).unwrap();
    assert_eq!(r.valid.unwrap().weekly.len(), 2);
    assert!(r.home_network_only);
    assert!(together(&[]).is_none());
}

#[tokio::test]
async fn a_person_is_put_in_two_groups_and_out_of_one() {
    let h = home().await;
    let c = &h.core;
    settle(c).await.unwrap();
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(c, "bob", Rights::default()).await;
    let sa = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{bob}"),
        Some(json!({ "groups": ["g_guests", "g_young_ones"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // In the home's order, the ready-made ones as they are listed.
    assert_eq!(r.json["groups"], json!(["g_young_ones", "g_guests"]));
    // Young ones lives here, Guests visits: he lives here.
    assert_eq!(r.json["effective"]["home"], "control", "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{bob}"),
        Some(json!({ "groups": ["g_guests"] })),
        &[],
    )
    .await;
    assert_eq!(r.json["groups"], json!(["g_guests"]));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/people/{bob}"),
        Some(json!({ "groups": ["g_nowhere"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}
