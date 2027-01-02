//! The record of the home's modes against a core of its own: each change
//! is written, by hand, by itself and by a holiday, the same mode again is
//! not; a home with no row gets one from its mode's start when the core
//! starts (a holiday under way), and a restart writes no other; the hourly
//! purge, as the hourly task runs it, drops what is older than 400 days but
//! each home's newest older row; a span's share in Holiday or Away, a
//! moment before the first row counting as neither; and a home moved away
//! takes its rows along.

use homesm_base::time::{DAY, HOUR, now_ms};
use serde_json::json;

use super::modes::{self, Change};
use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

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

async fn choose(core: &Arc<Core>, s: &str, m: &str) {
    let r = call(
        core,
        As::Cookie(s),
        None,
        "PUT",
        "/presence/home-mode",
        Some(json!({ "mode": m })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// Every row of a home, oldest first.
async fn rows(core: &Arc<Core>, home: &str) -> Vec<Change> {
    let home = home.to_owned();
    core.db
        .call(move |dbs| modes::read(dbs, &home, i64::MIN, i64::MAX))
        .await
        .unwrap()
}

async fn put(core: &Arc<Core>, home: &str, at: i64, mode: HomeMode) {
    let home = home.to_owned();
    core.db
        .call(move |dbs| {
            dbs.state
                .execute(
                    "INSERT INTO mode_change (home, at, mode) VALUES (?1, ?2, ?3)",
                    params![home, at, mode.as_str()],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
}

/// Amy chooses Night by hand, then leaves: the home goes Away by itself;
/// choosing Away again changes nothing. Each change is one row, at its
/// moment; the first mode the home works out is no change.
#[tokio::test]
async fn each_change_of_the_mode_is_written() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let start = now_ms();
    mark(core, &s, &amy, true).await;
    choose(core, &s, "night").await;
    mark(core, &s, &amy, false).await;
    choose(core, &s, "away").await;
    let end = now_ms();
    let got = rows(core, HOME).await;
    assert_eq!(
        got.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![HomeMode::Night, HomeMode::Away],
        "{got:?}"
    );
    assert!(got.iter().all(|r| (start..=end).contains(&r.0)), "{got:?}");
    let st = lock(&core.model)
        .presence
        .home(HOME)
        .unwrap()
        .house
        .mode
        .clone()
        .unwrap();
    assert_eq!(got[1].0, st.since);
}

/// Rows more than 400 days old go, but each home's newest of them, which
/// says the mode at the start of the 400 days; another home's are its own.
#[tokio::test]
async fn the_purge_keeps_four_hundred_days() {
    let h = home().await;
    let core = &h.core;
    let now = now_ms();
    put(core, HOME, now - 500 * DAY, HomeMode::Holiday).await;
    put(core, HOME, now - 450 * DAY, HomeMode::Home).await;
    put(core, HOME, now - 100 * DAY, HomeMode::Away).await;
    put(core, "p_flat", now - 401 * DAY, HomeMode::Away).await;
    put(core, "p_flat", now - 399 * DAY, HomeMode::Home).await;
    let gone = core.db.call(move |dbs| modes::purge(dbs, now)).await.unwrap();
    assert_eq!(gone, 1);
    assert_eq!(
        rows(core, HOME).await,
        vec![
            (now - 450 * DAY, HomeMode::Home),
            (now - 100 * DAY, HomeMode::Away)
        ]
    );
    assert_eq!(rows(core, "p_flat").await.len(), 2);
    // A second purge has nothing more to take.
    assert_eq!(core.db.call(move |dbs| modes::purge(dbs, now)).await.unwrap(), 0);
    // Moved away, a home's rows go with it.
    core.db
        .call(|dbs| modes::remove_home(dbs, "p_flat"))
        .await
        .unwrap();
    assert!(rows(core, "p_flat").await.is_empty());
}

/// A day from 00:00: Away from 06:00 to 18:00 is half of it; Holiday counts
/// as Away and Night as neither; before the first row nothing is known,
/// which counts as neither; reading a span gives the newest row at or
/// before it and those in it.
#[tokio::test]
async fn the_share_of_a_span_in_holiday_or_away() {
    let t = 1_800_000_000_000 - 1_800_000_000_000 % DAY;
    let day: Vec<Change> = vec![(t + 6 * HOUR, HomeMode::Away), (t + 18 * HOUR, HomeMode::Home)];
    assert_eq!(modes::away_share(&day, t, t + DAY), 0.5);
    assert_eq!(modes::away_share(&day, t, t + 12 * HOUR), 0.5);
    assert_eq!(modes::away_share(&day, t + 18 * HOUR, t + DAY), 0.0);
    assert_eq!(modes::away_share(&day, t, t), 0.0);
    let holiday = vec![(t - DAY, HomeMode::Holiday), (t + 12 * HOUR, HomeMode::Night)];
    assert_eq!(modes::away_share(&holiday, t, t + DAY), 0.5);
    assert_eq!(modes::away_share(&[], t, t + DAY), 0.0);

    let h = home().await;
    let core = &h.core;
    for (at, mode) in [
        (t - 3 * DAY, HomeMode::Away),
        (t - DAY, HomeMode::Holiday),
        (t + 12 * HOUR, HomeMode::Night),
        (t + 2 * DAY, HomeMode::Home),
    ] {
        put(core, HOME, at, mode).await;
    }
    let read = core
        .db
        .call(move |dbs| modes::read(dbs, HOME, t, t + DAY))
        .await
        .unwrap();
    assert_eq!(read, holiday);
    let at_first = core
        .db
        .call(move |dbs| modes::read(dbs, HOME, t - 3 * DAY, t - 2 * DAY))
        .await
        .unwrap();
    assert_eq!(at_first, vec![(t - 3 * DAY, HomeMode::Away)]);
}

/// A day this many days from today, in the home's time zone.
fn day(core: &Core, ahead: i64) -> String {
    let m = lock(&core.model);
    let (y, mo, d) = homesm_base::time::civil_from_days(m.meta.tz.local_day(now_ms()) + ahead);
    format!("{y:04}-{mo:02}-{d:02}")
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

/// The holiday set with its days makes the home Holiday by itself: a row.
#[tokio::test]
async fn a_holiday_is_written() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    tick(core, now_ms());
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        "/presence",
        Some(json!({ "holiday": { "until": day(core, 3), "end_on_return": false } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    tick(core, now_ms());
    let got = rows(core, HOME).await;
    assert_eq!(
        got.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![HomeMode::Holiday],
        "{got:?}"
    );
}

/// A core of its own on a data folder that exists, as after a restart.
async fn reopen(dir: &std::path::Path) -> Arc<Core> {
    Core::open(crate::core::Config {
        data_dir: dir.to_owned(),
        runtime_dir: dir.join("run2"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap()
}

/// A holiday under way when the record began (its rows gone, as before
/// this build): the next start writes one row from the mode's own start,
/// and a start after that writes none.
#[tokio::test]
async fn a_start_seeds_a_home_with_no_row_and_a_restart_writes_no_more() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    tick(core, now_ms());
    let r = call(
        core,
        As::Cookie(&s),
        None,
        "PATCH",
        "/presence",
        Some(json!({ "holiday": { "until": day(core, 3), "end_on_return": false } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    tick(core, now_ms());
    let since = lock(&core.model)
        .presence
        .home(HOME)
        .unwrap()
        .house
        .mode
        .clone()
        .unwrap()
        .since;
    core.db
        .call(|dbs| {
            dbs.state
                .execute("DELETE FROM mode_change", [])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let again = reopen(&h.dir).await;
    assert_eq!(rows(&again, HOME).await, vec![(since, HomeMode::Holiday)]);
    let third = reopen(&h.dir).await;
    assert_eq!(rows(&third, HOME).await, vec![(since, HomeMode::Holiday)]);
}

/// The hourly task purges the record as it starts and each hour after.
#[tokio::test]
async fn the_hourly_task_purges_the_record() {
    let h = home().await;
    let core = &h.core;
    let now = now_ms();
    put(core, HOME, now - 500 * DAY, HomeMode::Away).await;
    put(core, HOME, now - 450 * DAY, HomeMode::Home).await;
    put(core, HOME, now - DAY, HomeMode::Night).await;
    let task = tokio::spawn(crate::periodic(core.clone()));
    let mut got = Vec::new();
    for _ in 0..200 {
        got = rows(core, HOME).await;
        if got.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    task.abort();
    assert_eq!(
        got,
        vec![(now - 450 * DAY, HomeMode::Home), (now - DAY, HomeMode::Night)]
    );
}
