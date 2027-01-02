//! The home's mode against a core of its own: it follows the household
//! (Away when nobody is home, Home when someone comes back), a holiday
//! (Holiday, and nothing chosen by hand meanwhile), quiet hours and sleep
//! (Night); a mode chosen by hand or by a rule holds until the mode worked
//! out by itself changes; the settings turn sources off, are kept in the
//! record of changes and undone; and each change is an activity entry.

use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

fn mode(core: &Core) -> ModeState {
    lock(&core.model)
        .presence
        .home(HOME)
        .unwrap()
        .house
        .mode
        .clone()
        .unwrap()
}

/// Runs every timer due by `at`, as the task does.
fn tick(core: &Arc<Core>, at: i64) {
    for _ in 0..100 {
        let out = tick_one(&mut lock(&core.model), at);
        match out {
            Some(out) => apply(core, out),
            None => break,
        }
    }
}

/// The modes of the activity entries `presence`, newest first.
fn entries(core: &Core) -> Vec<(String, Option<String>)> {
    lock(&core.history)
        .recent_activity()
        .filter(|a| a.what == "presence")
        .filter_map(|a| {
            let d: Json = serde_json::from_str(a.data.as_deref()?).ok()?;
            Some((d["home_mode"].as_str()?.to_owned(), a.cause_id.clone()))
        })
        .collect()
}

async fn mark(core: &Arc<Core>, s: &str, who: &str, home: bool) {
    let r = call(
        core,
        As::Cookie(s),
        None,
        "PATCH",
        &format!("/people/{who}"),
        Some(json!({ "home": home })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

async fn choose(core: &Arc<Core>, s: &str, m: &str) -> crate::api::tests::Answer {
    call(
        core,
        As::Cookie(s),
        None,
        "PUT",
        "/presence/home-mode",
        Some(json!({ "mode": m })),
        &[],
    )
    .await
}

async fn patch(core: &Arc<Core>, s: &str, body: Json) -> crate::api::tests::Answer {
    let r = call(core, As::Cookie(s), None, "PATCH", "/presence", Some(body), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r
}

/// A day this many days from today, in the home's time zone.
fn day(core: &Core, ahead: i64) -> String {
    let m = lock(&core.model);
    let (y, mo, d) = homesm_base::time::civil_from_days(m.meta.tz.local_day(now_ms()) + ahead);
    format!("{y:04}-{mo:02}-{d:02}")
}

#[tokio::test]
async fn it_follows_the_household_and_the_holiday() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    // Nobody's presence is known: never Away by itself.
    tick(core, now_ms());
    assert_eq!(mode(core).mode, HomeMode::Home);
    assert!(entries(core).is_empty(), "a first mode is not a change");
    mark(core, &s, &amy, true).await;
    assert_eq!(mode(core).mode, HomeMode::Home);
    // The last one leaves: Away.
    mark(core, &s, &amy, false).await;
    let st = mode(core);
    assert_eq!(
        (st.mode, st.automatic, st.by.clone()),
        (HomeMode::Away, HomeMode::Away, None)
    );
    assert_eq!(entries(core)[0], ("away".to_owned(), None));
    let r = call(core, As::Cookie(&s), None, "GET", "/presence", None, &[]).await;
    assert_eq!(r.json["home_mode"]["mode"], "away", "{}", r.json);
    assert_eq!(r.json["home_mode_settings"]["away_when_empty"], true);
    // A holiday: Holiday, and another mode by hand is refused meanwhile.
    patch(
        core,
        &s,
        json!({ "holiday": { "until": day(core, 3), "end_on_return": false } }),
    )
    .await;
    tick(core, now_ms());
    assert_eq!(mode(core).mode, HomeMode::Holiday);
    let r = choose(core, &s, "home").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // A rule's step leaves it too.
    mode_from_rule(
        core,
        HOME,
        HomeMode::Night,
        Cause::new(CauseBy::Rule, "night_button"),
    );
    assert_eq!(mode(core).mode, HomeMode::Holiday);
    // Coming home does not end this holiday: still Holiday.
    mark(core, &s, &amy, true).await;
    assert_eq!(mode(core).mode, HomeMode::Holiday);
    // The holiday ends: the home's own mode again.
    patch(core, &s, json!({ "holiday": null })).await;
    tick(core, now_ms());
    assert_eq!(mode(core).mode, HomeMode::Home);
    let modes: Vec<String> = entries(core).into_iter().map(|e| e.0).collect();
    assert_eq!(modes, ["home", "holiday", "away"]);
}

#[tokio::test]
async fn a_mode_chosen_by_hand_holds_until_the_own_mode_changes() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let bo = person(core, "bo", Rights::administrator()).await;
    let s = session(core, &amy);
    mark(core, &s, &amy, true).await;
    // Night by hand.
    let r = choose(core, &s, "night").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["home_mode"]["mode"], "night");
    assert_eq!(r.json["home_mode"]["automatic"], "home");
    assert_eq!(r.json["home_mode"]["by"]["person"], json!(amy));
    assert_eq!(entries(core)[0], ("night".to_owned(), Some(amy.clone())));
    // Bo coming home changes nothing the home's own mode is made of.
    mark(core, &s, &bo, true).await;
    assert_eq!(mode(core).mode, HomeMode::Night);
    // Both leave: the own mode becomes Away, and the home follows it.
    mark(core, &s, &bo, false).await;
    assert_eq!(mode(core).mode, HomeMode::Night, "Amy is still home");
    mark(core, &s, &amy, false).await;
    let st = mode(core);
    assert_eq!((st.mode, st.by), (HomeMode::Away, None));
    // Home by hand while nobody is home; the first one back keeps it Home.
    choose(core, &s, "home").await;
    assert_eq!(mode(core).mode, HomeMode::Home);
    mark(core, &s, &bo, true).await;
    assert_eq!(mode(core).mode, HomeMode::Home);
    // The same mode again changes nothing; Holiday is set as a holiday.
    let n = entries(core).len();
    assert_eq!(choose(core, &s, "home").await.status, StatusCode::OK);
    assert_eq!(entries(core).len(), n);
    let r = choose(core, &s, "holiday").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    // A rule's step chooses it as a person does, with the rule as its cause.
    mode_from_rule(
        core,
        HOME,
        HomeMode::Night,
        Cause::new(CauseBy::Rule, "night_button"),
    );
    let st = mode(core);
    assert_eq!(st.mode, HomeMode::Night);
    assert_eq!(
        st.by,
        Some(By::Rule {
            id: "night_button".into()
        })
    );
    assert_eq!(
        entries(core)[0],
        ("night".to_owned(), Some("night_button".into()))
    );
}

#[tokio::test]
async fn quiet_hours_and_sleep_make_it_night_as_the_settings_allow() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    mark(core, &s, &amy, true).await;
    // Quiet hours around now.
    let (from, until) = {
        let m = lock(&core.model);
        let hm = |t: i64| {
            let c = m.meta.tz.civil(t);
            let sec = c.seconds_of_day();
            format!("{:02}:{:02}", sec / 3600, sec % 3600 / 60)
        };
        (hm(now_ms() - HOUR), hm(now_ms() + HOUR))
    };
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PUT",
        "/quiet-hours",
        Some(json!({ "on": true, "from": from, "until": until })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["in_effect"], true);
    tick(core, now_ms());
    assert_eq!(mode(core).mode, HomeMode::Night);
    // The next moment presence wakes for is when they end.
    let next = next_at(&lock(&core.model)).unwrap();
    assert!(next > now_ms() && next <= now_ms() + HOUR + MINUTE, "{next}");
    // Without quiet hours as a source: Home.
    patch(core, &s, json!({ "home_mode_settings": { "away_when_empty": true, "night_with_quiet_hours": false, "night_when_asleep": true } })).await;
    assert_eq!(mode(core).mode, HomeMode::Home);
    // Asleep: Night again.
    call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/people/{amy}"),
        Some(json!({ "asleep": true })),
        &[],
    )
    .await;
    assert_eq!(mode(core).mode, HomeMode::Night);
    // Without Away as a source, nobody home stays Home.
    patch(core, &s, json!({ "home_mode_settings": { "away_when_empty": false, "night_with_quiet_hours": false, "night_when_asleep": true } })).await;
    mark(core, &s, &amy, false).await;
    assert_eq!(mode(core).mode, HomeMode::Home);
    // The settings are in the record of changes and undone with it.
    let r = call(core, As::Cookie(&s), None, "GET", "/changes?limit=10", None, &[]).await;
    let change = r.json["entries"]
        .as_array()
        .and_then(|l| l.iter().find(|c| c["what"] == "presence.changed"))
        .unwrap_or_else(|| panic!("{}", r.json));
    let id = change["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "GET",
        &format!("/changes/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        r.json["after"]["home_mode"]["away_when_empty"], false,
        "{}",
        r.json
    );
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let st = lock(&core.model).presence.home(HOME).unwrap().mode_settings;
    assert!(st.away_when_empty && !st.night_with_quiet_hours);
    assert_eq!(mode(core).mode, HomeMode::Away);
}

#[tokio::test]
async fn who_chooses_it() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let mut look = Rights::administrator();
    look.home = crate::model::Right::See;
    let cleo = person(core, "cleo", look).await;
    let s = session(core, &cleo);
    let r = choose(core, &s, "night").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = call(core, As::Cookie(&s), None, "GET", "/presence", None, &[]).await;
    assert!(r.json.get("home_mode_settings").is_none(), "{}", r.json);
    let _ = amy;
}
