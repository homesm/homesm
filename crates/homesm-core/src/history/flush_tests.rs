//! The history's writes (architecture.md, "Storage"): early when the
//! buffer fills, one at a time with every caller waiting; the batch being
//! written read once, by readers on the database thread and by those that
//! read the files themselves; a flat moved out of while a write fails;
//! the summaries waiting kept to their limits while writes fail; a week
//! whose file is at another format; and a period that ended in the views
//! before it is written.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use futures_util::FutureExt;
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, hold_db, home, person, session, settle};
use crate::core::{Core, lock};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
    .model("Test")
}

fn reading(id: &str, cap: &str, value: &str, data: Data, t: i64) -> Reading {
    Reading::new(id, "main", cap, value, data)
        .at(t)
        .quality(Quality::Fresh)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// The id of a device's value.
fn value_of(core: &Core, device: &str, cap: &str, value: &str) -> i64 {
    let key = (
        device.to_owned(),
        "main".to_owned(),
        cap.to_owned(),
        value.to_owned(),
    );
    lock(&core.model).value_ids[&key]
}

/// Readings of value `v`, one a millisecond from `t0`, each another
/// number: every one is stored.
fn fill(core: &Core, v: i64, t0: i64, n: std::ops::Range<usize>) {
    let mut h = lock(&core.history);
    for i in n {
        h.number(v, t0 + i as i64, Some(i as f64), None);
    }
}

/// What the files hold of value `v` from `from` to `to`.
async fn stored(core: &Core, v: i64, (from, to): (i64, i64)) -> Vec<(i64, Option<f64>)> {
    core.db
        .call(move |dbs| read_numbers(dbs, v, from, to, 100_000))
        .await
        .unwrap()
}

/// Makes every write of the history fail (the disk is full), or lets it
/// succeed again: the week's file of `week` and `stats.db` refuse rows.
async fn writes_fail(core: &Core, week: i64, on: bool) {
    let (history, stats) = if on {
        (
            "CREATE TEMP TRIGGER no_sample BEFORE INSERT ON sample BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TEMP TRIGGER no_state BEFORE INSERT ON state_change BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TEMP TRIGGER no_activity BEFORE INSERT ON activity BEGIN SELECT RAISE(ABORT, 'full'); END;",
            "CREATE TEMP TRIGGER no_five BEFORE INSERT ON stat_5min BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TEMP TRIGGER no_hour BEFORE INSERT ON stat_hour BEGIN SELECT RAISE(ABORT, 'full'); END;",
        )
    } else {
        (
            "DROP TRIGGER temp.no_sample; DROP TRIGGER temp.no_state; DROP TRIGGER temp.no_activity;",
            "DROP TRIGGER temp.no_five; DROP TRIGGER temp.no_hour;",
        )
    };
    core.db
        .call(move |dbs| {
            dbs.history(week)?
                .execute_batch(history)
                .map_err(|e| e.to_string())?;
            dbs.stats.execute_batch(stats).map_err(|e| e.to_string())
        })
        .await
        .unwrap();
}

/// Whether the core was told to write at once since this was last asked.
fn told(early: &tokio::sync::Notify) -> bool {
    early.notified().now_or_never().is_some()
}

// ------------------------------------------------------------- early writes

/// The buffer tells the core to write at once when its readings, state
/// changes and activity entries reach three quarters of the limit, at
/// 7,500, once a batch: not again until a batch is taken, and a batch
/// being written counts nothing.
#[test]
fn the_buffer_tells_once_at_three_quarters() {
    let mut h = History::default();
    let early = h.early_write();
    for t in 0..EARLY_WRITE as i64 - 2 {
        h.number(1, t, Some(t as f64), None);
    }
    h.state(2, 0, 1, None);
    assert!(!told(&early), "7,499 do not tell");
    h.activity(
        5,
        "module",
        (None, None, None, None),
        None,
        None,
        None,
        None,
        "p_home",
    );
    assert!(told(&early), "the 7,500th tells");
    h.number(1, 20_000, Some(1.5), None);
    assert!(!told(&early), "once a batch");
    let (_, p) = {
        let p = h.take(false, 30_000);
        h.hold(p, 30_000)
    };
    assert_eq!(p.samples.len(), EARLY_WRITE - 1);
    // The batch being written counts nothing: the next fills from none.
    for t in 0..EARLY_WRITE as i64 - 1 {
        h.number(1, 40_000 + t, Some(t as f64), None);
    }
    assert!(!told(&early));
    h.number(1, 50_000, Some(-1.0), None);
    assert!(told(&early));
    assert_eq!(h.dropped, 0);
}

/// A write early at 7,500 against a writer that takes as long as the test
/// holds it: it takes the batch and waits on the writer; a second one does
/// not start while it is in flight; a regular write and a stop's wait for
/// it, taking nothing meanwhile; 2,000 readings that come during the write,
/// fewer than one write takes, are all kept; and when the writer is let go
/// each write runs in turn, with every reading in the files once.
#[tokio::test]
async fn an_early_write_is_one_at_a_time_and_every_caller_waits() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_001, homesm_base::time::now_ms() - HOUR);
    let early = lock(&c.history).early_write();
    fill(c, v, t0, 0..EARLY_WRITE);
    assert!(told(&early));
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let first = tokio::spawn(async move { c2.flush_early().await });
    settle().await;
    assert_eq!(
        c.db.waiting(),
        1,
        "the early write is taken and waits behind the held writer"
    );
    {
        let hist = lock(&c.history);
        assert_eq!(hist.writing.len(), 1, "one batch in flight");
        assert!(hist.samples.is_empty());
    }
    assert_eq!(
        c.flush_early().await,
        None,
        "no second write while one is in flight"
    );
    fill(c, v, t0, EARLY_WRITE..EARLY_WRITE + 2_000);
    let (c3, c4) = (c.clone(), c.clone());
    let regular = tokio::spawn(async move { c3.flush(false).await });
    let stop = tokio::spawn(async move { c4.flush(true).await });
    settle().await;
    assert_eq!(
        c.db.waiting(),
        1,
        "the others wait for the write in flight, not on the writer"
    );
    {
        let hist = lock(&c.history);
        assert_eq!(hist.writing.len(), 1);
        assert_eq!(hist.samples.len(), 2_000, "nothing is taken meanwhile");
        assert_eq!(hist.dropped, 0);
    }
    release.send(()).unwrap();
    assert_eq!(first.await.unwrap(), Some(true));
    assert!(regular.await.unwrap());
    assert!(stop.await.unwrap());
    held.await.unwrap();
    assert_eq!(lock(&c.history).dropped, 0);
    assert!(lock(&c.history).writing.is_empty());
    let rows = stored(c, v, (t0, t0 + HOUR)).await;
    assert_eq!(rows.len(), EARLY_WRITE + 2_000);
    assert!(rows.iter().enumerate().all(|(i, r)| r.0 == t0 + i as i64));
}

/// After a write that failed, no write is early until a write that is not
/// early has run; one that succeeds lets them start again.
#[tokio::test]
async fn after_a_failed_write_none_is_early_until_a_regular_one() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_002, homesm_base::time::now_ms() - HOUR);
    let early = lock(&c.history).early_write();
    writes_fail(c, t0, true).await;
    fill(c, v, t0, 0..EARLY_WRITE);
    assert!(told(&early));
    assert_eq!(c.flush_early().await, Some(false), "it runs, and fails");
    assert_eq!(lock(&c.history).samples.len(), EARLY_WRITE, "put back");
    fill(c, v, t0, EARLY_WRITE..EARLY_WRITE + 1);
    assert!(told(&early), "the buffer still fills");
    assert_eq!(c.flush_early().await, None, "held off after the failure");
    assert!(!c.flush(false).await, "the regular write fails too");
    assert_eq!(c.flush_early().await, None, "still held off");
    writes_fail(c, t0, false).await;
    assert!(c.flush(false).await);
    fill(c, v, t0, EARLY_WRITE + 1..2 * EARLY_WRITE + 1);
    assert!(told(&early));
    assert_eq!(c.flush_early().await, Some(true), "early again");
    assert_eq!(stored(c, v, (t0, t0 + HOUR)).await.len(), 2 * EARLY_WRITE + 1);
    assert_eq!(lock(&c.history).dropped, 0);
}

/// The core's task of early writes writes at once each time the buffer
/// fills, between the regular writes.
#[tokio::test]
async fn the_buffer_filling_is_written_at_once() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_003, homesm_base::time::now_ms() - HOUR);
    let task = tokio::spawn(crate::early_writes(c.clone()));
    settle().await;
    for round in 0..3 {
        fill(c, v, t0, round * EARLY_WRITE..(round + 1) * EARLY_WRITE);
        let deadline = Instant::now() + Duration::from_secs(10);
        while stored(c, v, (t0, t0 + HOUR)).await.len() < (round + 1) * EARLY_WRITE {
            assert!(Instant::now() < deadline, "round {round} not written");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    task.abort();
    assert_eq!(lock(&c.history).dropped, 0);
}

/// The mark reached while another write holds the lock (the loop's, a
/// backup's or an export's, waiting on a busy writer) tells a write early
/// that cannot start then: it is told again when that write is done, so
/// the buffer is written at once after it, and the readings that come
/// after that, up to the limit, are all kept.
#[tokio::test]
async fn the_mark_reached_during_another_write_is_written_after_it() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_009, homesm_base::time::now_ms() - HOUR);
    let task = tokio::spawn(crate::early_writes(c.clone()));
    settle().await;
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let regular = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    assert_eq!(c.db.waiting(), 1, "the regular write waits on the writer");
    fill(c, v, t0, 0..EARLY_WRITE);
    // The write early is told, and finds the lock held.
    settle().await;
    assert_eq!(lock(&c.history).samples.len(), EARLY_WRITE);
    release.send(()).unwrap();
    assert!(regular.await.unwrap());
    held.await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while stored(c, v, (t0, t0 + HOUR)).await.len() < EARLY_WRITE {
        assert!(
            Instant::now() < deadline,
            "no write early ran: {} wait",
            lock(&c.history).samples.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fill(c, v, t0, EARLY_WRITE..MAX_PENDING + 500);
    assert_eq!(lock(&c.history).dropped, 0);
    task.abort();
}

/// The mark reached while a write whose caller then goes away (an export
/// cancelled behind a busy writer) waits on the writer: its job holds the
/// lock until it has run, and the write early told then runs after it, so
/// the readings that come after that, up to the limit, are all kept.
#[tokio::test]
async fn the_mark_reached_during_a_write_whose_caller_went_away_is_written_after_it() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_011, homesm_base::time::now_ms() - HOUR);
    let task = tokio::spawn(crate::early_writes(c.clone()));
    settle().await;
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let export = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    assert_eq!(c.db.waiting(), 1, "the write waits on the writer");
    fill(c, v, t0, 0..EARLY_WRITE);
    // The write early is told, and finds the lock held.
    settle().await;
    export.abort();
    assert!(export.await.unwrap_err().is_cancelled());
    assert_eq!(lock(&c.history).samples.len(), EARLY_WRITE);
    release.send(()).unwrap();
    held.await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while stored(c, v, (t0, t0 + HOUR)).await.len() < EARLY_WRITE {
        assert!(
            Instant::now() < deadline,
            "no write early ran: {} wait",
            lock(&c.history).samples.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fill(c, v, t0, EARLY_WRITE..MAX_PENDING + 500);
    assert_eq!(lock(&c.history).dropped, 0);
    task.abort();
    assert!(c.flush(false).await);
    assert_eq!(stored(c, v, (t0, t0 + HOUR)).await.len(), MAX_PENDING + 500);
}

/// A write whose caller goes away while its job waits on a busy writer
/// keeps the lock of writes until the job has run: a write asked for
/// meanwhile waits for it, takes nothing and sends no second batch to the
/// writer's queue, and then writes what came since.
#[tokio::test]
async fn a_write_whose_caller_went_away_is_still_the_one_write() {
    let h = home().await;
    let c = &h.core;
    let (v, t0) = (900_012, homesm_base::time::now_ms() - HOUR);
    fill(c, v, t0, 0..100);
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let export = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    assert_eq!(c.db.waiting(), 1, "the write waits on the writer");
    export.abort();
    assert!(export.await.unwrap_err().is_cancelled());
    fill(c, v, t0, 100..200);
    let c3 = c.clone();
    let next = tokio::spawn(async move { c3.flush(false).await });
    settle().await;
    assert_eq!(
        c.db.waiting(),
        1,
        "the next write waits for the one its caller left, not on the writer"
    );
    {
        let hist = lock(&c.history);
        assert_eq!(hist.writing.len(), 1, "one batch in flight");
        assert_eq!(hist.samples.len(), 100, "nothing is taken meanwhile");
    }
    release.send(()).unwrap();
    held.await.unwrap();
    assert!(next.await.unwrap());
    assert!(lock(&c.history).writing.is_empty());
    let rows = stored(c, v, (t0, t0 + HOUR)).await;
    assert_eq!(rows.len(), 200);
    assert!(rows.iter().enumerate().all(|(i, r)| r.0 == t0 + i as i64));
}

/// A write whose caller is dropped while its job waits for room in the
/// writer's queue (a request cancelled behind a busy writer) gives its
/// batch and its last values back: no batch stays held, nothing counts as
/// stalled, and the next write stores every reading and the last value.
#[tokio::test]
async fn a_write_dropped_before_the_writer_has_it_gives_its_batch_back() {
    let h = home().await;
    let c = &h.core;
    let now = homesm_base::time::now_ms();
    c.module_devices(
        MODULE,
        vec![device("t1", "climate_sensor", &["temperature_measurement"])],
        true,
    );
    c.module_readings(
        MODULE,
        vec![reading(
            "t1",
            "temperature_measurement",
            "temperature",
            Data::Number(21.5),
            now - 10 * MINUTE,
        )],
    );
    let id = value_of(c, &id_of(c, "t1"), "temperature_measurement", "temperature");
    assert!(lock(&c.dirty).contains(&id));
    let (v, t0) = (900_010, now - HOUR);
    fill(c, v, t0, 0..100);
    let (release, held) = hold_db(c).await;
    for _ in 0..crate::db::QUEUE {
        c.db.post(|_| {});
    }
    let dropped = tokio::time::timeout(Duration::from_millis(200), c.flush(false)).await;
    assert!(dropped.is_err(), "the write waits for room, and is dropped");
    {
        let hist = lock(&c.history);
        assert!(hist.writing.is_empty(), "no batch stays held");
        assert!(!hist.stalled(now + 10 * MINUTE));
        assert_eq!(hist.samples.iter().filter(|s| s.0 == v).count(), 100);
    }
    assert!(lock(&c.dirty).contains(&id), "the last value is given back");
    release.send(()).unwrap();
    held.await.unwrap();
    assert!(c.flush(true).await);
    assert_eq!(stored(c, v, (t0, t0 + HOUR)).await.len(), 100);
    let last =
        c.db.call(move |dbs| {
            dbs.state
                .query_row("SELECT data FROM last WHERE value_id = ?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(last, "21.5");
}

/// The newest stored reading of `n` and change of `s` before each of
/// `moments`, as the readers find them walking from the model's times
/// (`known_report`), and as the older program read them: the newest row before it.
async fn before_each(c: &Arc<Core>, (n, s): (i64, i64), moments: &[i64]) -> Vec<[serde_json::Value; 2]> {
    let mut out = Vec::new();
    for &t in moments {
        let known = {
            let m = lock(&c.model);
            let key = |id: i64| m.value_keys[&id].clone();
            (known_report(&m, &key(n), false), known_report(&m, &key(s), true))
        };
        let (got, want) =
            c.db.call(move |dbs| {
                let got = (
                    read_number_before(dbs, n, t, known.0),
                    read_state_before(dbs, s, t, known.1),
                );
                let want = (
                    read_numbers(dbs, n, t - DAY, t - 1, 100_000)?.last().copied(),
                    read_states(dbs, s, t - DAY, t - 1, 100_000)?.last().copied(),
                );
                Ok((got, want))
            })
            .await
            .unwrap();
        assert_eq!(got, want, "before {t}");
        out.push([json!(want.0), json!(want.1)]);
    }
    out
}

/// A reading that came late takes a value's report time, or its last
/// change, back while the files keep the newer rows: the reading and the
/// change before a moment are still the newest stored, as the older program read
/// them, for a number and a state, also after a restart.
#[tokio::test]
async fn a_reading_that_came_late_hides_no_newer_row() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            device("t1", "climate_sensor", &["temperature_measurement"]),
            device("s1", "plug", &["onoff"]),
        ],
        true,
    );
    let base = {
        let t = homesm_base::time::now_ms() - 3 * HOUR;
        t - t.rem_euclid(10 * MINUTE)
    };
    // A reading a minute for 2 hours, the switch turned every 10 minutes.
    for k in 0..120 {
        let t = base + k * MINUTE;
        let mut list = vec![reading(
            "t1",
            "temperature_measurement",
            "temperature",
            Data::Number(20.0 + k as f64 / 10.0),
            t,
        )];
        if k % 10 == 0 {
            list.push(reading("s1", "onoff", "on", Data::Bool((k / 10) % 2 == 0), t));
        }
        c.module_readings(MODULE, list);
    }
    // Stamped 2 hours before the newest, as a device's buffer sends them: a
    // reading, and the switch in the state it is not in now.
    let late = base + 119 * MINUTE - 2 * HOUR;
    c.module_readings(
        MODULE,
        vec![
            reading(
                "t1",
                "temperature_measurement",
                "temperature",
                Data::Number(5.0),
                late,
            ),
            reading("s1", "onoff", "on", Data::Bool(true), late),
        ],
    );
    assert!(c.flush(false).await);
    let ids = (
        value_of(c, &id_of(c, "t1"), "temperature_measurement", "temperature"),
        value_of(c, &id_of(c, "s1"), "onoff", "on"),
    );
    let moments = [
        base + 61 * MINUTE,
        base + 100 * MINUTE + 30_000,
        base + 119 * MINUTE + 1,
        base + 3 * HOUR,
    ];
    let found = before_each(c, ids, &moments).await;
    assert_eq!(found[1][0][0], json!(base + 100 * MINUTE), "{found:?}");
    assert_eq!(found[1][1], json!([base + 100 * MINUTE, 1]), "{found:?}");
    assert!(c.flush(true).await);
    let again = Core::open(c.cfg.clone()).await.unwrap();
    assert_eq!(before_each(&again, ids, &moments).await, found, "after a restart");
}

/// A value that could not be had kept its last reading while its empty
/// readings were stored after it, and a switch was taken back by a change
/// that came late, by a program that kept no newest times (`state.db`
/// without `ahead`). At the first start of this one, the number turned
/// Stale, the reading and the change before a moment are still the newest
/// stored, the empty one and the switch's newest change, as the older program read
/// them; the times filled in for the number go at the first start after it
/// reported again.
#[tokio::test]
async fn a_value_kept_before_the_newest_times_were_kept_hides_no_newer_row() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            device("t1", "climate_sensor", &["temperature_measurement"]),
            device("s1", "plug", &["onoff"]),
        ],
        true,
    );
    let base = homesm_base::time::now_ms() - 6 * HOUR;
    let number = |data: Data, quality: Quality, t: i64| {
        Reading::new("t1", "main", "temperature_measurement", "temperature", data)
            .at(t)
            .quality(quality)
    };
    c.module_readings(
        MODULE,
        vec![
            number(Data::Number(21.5), Quality::Fresh, base),
            reading("s1", "onoff", "on", Data::Bool(true), base),
        ],
    );
    // Unavailable from 2 hours on: the reading is kept, the empty ones stored.
    for k in 2..=4 {
        c.module_readings(
            MODULE,
            vec![number(Data::Null, Quality::Unavailable, base + k * HOUR)],
        );
    }
    // The switch turned off, on and off; then a change stamped an hour and
    // a half before its newest takes it back on: its last change is then
    // older than its newest stored one.
    for (k, on) in [(1, false), (2, true), (4, false)] {
        c.module_readings(
            MODULE,
            vec![reading("s1", "onoff", "on", Data::Bool(on), base + k * HOUR)],
        );
    }
    let late = base + 2 * HOUR + 30 * MINUTE;
    c.module_readings(MODULE, vec![reading("s1", "onoff", "on", Data::Bool(true), late)]);
    let ids = (
        value_of(c, &id_of(c, "t1"), "temperature_measurement", "temperature"),
        value_of(c, &id_of(c, "s1"), "onoff", "on"),
    );
    assert!(c.flush(true).await);
    // The state as a program that kept no newest times left it.
    c.db.call(|dbs| {
        dbs.state
            .execute_batch("DROP TABLE ahead")
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let again = Core::open(c.cfg.clone()).await.unwrap();
    {
        let m = lock(&again.model);
        let v = &m.values[&m.value_keys[&ids.0]];
        assert_eq!(
            (v.quality, v.at),
            (Quality::Stale, base),
            "kept, and Stale at start"
        );
        assert!(m.ahead.contains_key(&ids.0));
        let s = &m.values[&m.value_keys[&ids.1]];
        assert_eq!(s.since, late, "taken back");
        assert!(m.ahead.contains_key(&ids.1));
    }
    let now = homesm_base::time::now_ms();
    let moments = [base + 3 * HOUR + MINUTE, now];
    let found = before_each(&again, ids, &moments).await;
    assert_eq!(found[1][0], json!([base + 4 * HOUR, null]), "{found:?}");
    assert_eq!(found[0][1], json!([late, 1]), "{found:?}");
    assert_eq!(found[1][1], json!([base + 4 * HOUR, 0]), "{found:?}");
    // It reports again: the times filled in for it go at the next start.
    again.module_readings(MODULE, vec![number(Data::Number(22.0), Quality::Fresh, now)]);
    assert!(again.flush(true).await);
    let third = Core::open(c.cfg.clone()).await.unwrap();
    assert!(!lock(&third.model).ahead.contains_key(&ids.0));
}

/// The simulator's longest burst, as it sends it: 100,000 changed readings
/// of the home's numbers, 500 every 10 ms, through the module's path, with
/// the task of early writes running and nothing else writing. Reported,
/// not asserted: how long it took, how many writes ran, what was dropped.
#[tokio::test]
#[ignore = "a measurement, run by name"]
async fn a_burst_of_100000_readings_measured() {
    let h = home().await;
    let c = &h.core;
    let sensors: Vec<String> = (0..20).map(|i| format!("t{i}")).collect();
    c.module_devices(
        MODULE,
        sensors
            .iter()
            .map(|s| device(s, "climate_sensor", &["temperature_measurement"]))
            .collect(),
        true,
    );
    let task = tokio::spawn(crate::early_writes(c.clone()));
    settle().await;
    let batches = lock(&c.history).next_batch;
    let (total, step) = (100_000usize, 500usize);
    let t0 = homesm_base::time::now_ms() - 200_000;
    let started = Instant::now();
    let mut most = 0;
    for k in 0..total / step {
        let list = (0..step)
            .map(|i| {
                let n = k * step + i;
                let s = &sensors[n % sensors.len()];
                reading(
                    s,
                    "temperature_measurement",
                    "temperature",
                    Data::Number(20.0 + (n % 97) as f64 / 10.0 + (n / sensors.len()) as f64 * 1e-6),
                    t0 + n as i64,
                )
            })
            .collect();
        c.module_readings(MODULE, list);
        {
            let hist = lock(&c.history);
            most = most.max(hist.samples.len());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sent = started.elapsed();
    let early = lock(&c.history).next_batch - batches;
    c.flush(true).await;
    let all = started.elapsed();
    task.abort();
    let hist = lock(&c.history);
    println!(
        "burst of {total}: sent in {sent:?}, written by {all:?}; {early} early writes; at most {most} waiting; {} dropped",
        hist.dropped
    );
}

// ------------------------------------------------------- the batch in flight

/// A reader off the database thread that reads the files itself (a rule's
/// figure, a helper's stretch, a replay) during a write has each reading of
/// the batch being written once: before the write, from memory; when the
/// write commits between its look at memory and its read of the files,
/// once from both; after the write, from the files. So does an entry of
/// the activity log, and a read of `GET /history/activity` queued before or
/// after the write.
#[tokio::test]
async fn a_reader_during_a_write_has_the_batch_being_written_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let (v, t0) = (900_004, homesm_base::time::now_ms() - HOUR);
    let span = (t0, t0 + HOUR);
    let dir = c.cfg.data_dir.clone();
    fill(c, v, t0, 0..3);
    let entry = lock(&c.history).activity(
        t0 + 10,
        "module",
        (None, None, None, Some("nimbus")),
        None,
        Some("confirmed"),
        None,
        Some("Your own program (nimbus) started".into()),
        crate::model::FIRST_HOME,
    );
    let id = entry.id;
    let activity = move |c: Arc<Core>, sa: String| async move {
        let r = call(
            &c,
            As::Cookie(&sa),
            None,
            "GET",
            "/history/activity?limit=50",
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["id"] == json!(format!("a_{id}")))
            .count()
    };
    assert_eq!(activity(c.clone(), sa.clone()).await, 1, "not written yet");
    let (release, held) = hold_db(c).await;
    let before = tokio::spawn(activity(c.clone(), sa.clone()));
    settle().await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    let after = tokio::spawn(activity(c.clone(), sa.clone()));
    settle().await;
    assert_eq!(c.db.waiting(), 3, "a read, the write, a read");
    // Taken for the write, not written: from memory.
    assert_eq!(read_numbers_held(&dir, &c.history, v, span, 100).len(), 3);
    assert_eq!(
        lock(&c.history)
            .unwritten_activity()
            .filter(|a| a.id == entry.id)
            .count(),
        1
    );
    // Memory looked at first, the write committed, then the files read.
    let taken = lock(&c.history).unwritten_numbers(v, t0, t0 + HOUR);
    release.send(()).unwrap();
    assert!(flush.await.unwrap());
    held.await.unwrap();
    let files = read_numbers_direct(&dir, v, t0, t0 + HOUR, 100);
    assert_eq!(files.len(), 3);
    assert_eq!(held_once(files, taken).len(), 3, "once, not from both");
    assert_eq!(read_numbers_held(&dir, &c.history, v, span, 100).len(), 3);
    assert_eq!(before.await.unwrap(), 1, "read before the write");
    assert_eq!(after.await.unwrap(), 1, "read after the write");
}

/// A read queued on the database thread right behind a write reads just
/// after its commit: each reading, each hour of a meter and each hour of a
/// part's time on once (`GET /energy`), and a reader of the files right
/// after it each reading once.
#[tokio::test]
async fn a_read_just_after_the_commit_counts_each_row_and_hour_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["energy_meter"]),
            device("lamp", "light", &["onoff"]),
        ],
        true,
    );
    let (plug, lamp) = (id_of(c, "plug"), id_of(c, "lamp"));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 10 } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    for (dev, cap, value, data, s) in [
        (
            "plug",
            "energy_meter",
            "imported",
            Data::Number(1000.0),
            "10:10:00",
        ),
        ("lamp", "onoff", "on", Data::Bool(true), "10:15:00"),
        ("lamp", "onoff", "on", Data::Bool(false), "10:45:00"),
        (
            "plug",
            "energy_meter",
            "imported",
            Data::Number(1100.0),
            "11:10:00",
        ),
        (
            "plug",
            "energy_meter",
            "imported",
            Data::Number(1300.0),
            "12:10:00",
        ),
    ] {
        c.module_readings(MODULE, vec![reading(dev, cap, value, data, t(s))]);
    }
    let energy = |c: Arc<Core>, sa: String, d: String| async move {
        let q = format!("/energy?device={d}&period=day&at=2026-11-02T12:00:00Z");
        let r = call(&c, As::Cookie(&sa), None, "GET", &q, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        (
            r.json["measured_wh"].as_f64().unwrap_or(f64::NAN),
            r.json["estimated_wh"].as_f64().unwrap_or(f64::NAN),
        )
    };
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let (m, _) = energy(c.clone(), sa.clone(), plug.clone()).await;
    let (_, e) = energy(c.clone(), sa.clone(), lamp.clone()).await;
    assert!(close(m, 300.0) && close(e, 5.0), "{m} {e}");
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    let meter = tokio::spawn(energy(c.clone(), sa.clone(), plug.clone()));
    let on = tokio::spawn(energy(c.clone(), sa.clone(), lamp.clone()));
    settle().await;
    assert_eq!(c.db.waiting(), 3, "the write, then the two reads behind it");
    {
        let hist = lock(&c.history);
        let w = &hist.writing[0].pending;
        assert!(
            !w.on_time.is_empty() && !w.stats.is_empty(),
            "the hours are in the batch"
        );
    }
    release.send(()).unwrap();
    assert!(flush.await.unwrap());
    held.await.unwrap();
    let (m, _) = meter.await.unwrap();
    let (_, e) = on.await.unwrap();
    assert!(close(m, 300.0), "the meter's hours once: {m}");
    assert!(close(e, 5.0), "the hour on once: {e}");
    let v = value_of(c, &plug, "energy_meter", "imported");
    let read = read_numbers_held(
        &c.cfg.data_dir,
        &c.history,
        v,
        (t("10:00:00"), t("13:00:00")),
        100,
    );
    assert_eq!(read.len(), 3, "{read:?}");
    let (m, _) = energy(c.clone(), sa.clone(), plug.clone()).await;
    let (_, e) = energy(c.clone(), sa.clone(), lamp.clone()).await;
    assert!(close(m, 300.0) && close(e, 5.0), "{m} {e}");
}

/// A flat moved out of while the write of a batch with its rows waits and
/// then fails: the batch in flight no longer shows them, the failed write
/// does not put them back, and the next write, which succeeds, writes none
/// of them; the rows of a value that stays are written.
#[tokio::test]
async fn a_move_out_during_a_failed_write_writes_none_of_the_flat_again() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![device("plug", "plug", &["energy_meter", "onoff"])],
        true,
    );
    let plug = id_of(c, "plug");
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    for (cap, value, data, s) in [
        ("energy_meter", "imported", Data::Number(1000.0), "10:10:00"),
        ("onoff", "on", Data::Bool(true), "10:15:00"),
        ("energy_meter", "imported", Data::Number(1100.0), "10:20:00"),
        ("onoff", "on", Data::Bool(false), "10:25:00"),
        ("energy_meter", "imported", Data::Number(1200.0), "11:20:00"),
    ] {
        c.module_readings(MODULE, vec![reading("plug", cap, value, data, t(s))]);
    }
    let (meter, switch) = (
        value_of(c, &plug, "energy_meter", "imported"),
        value_of(c, &plug, "onoff", "on"),
    );
    let values: Vec<i64> = {
        let m = lock(&c.model);
        m.value_ids
            .iter()
            .filter(|(k, _)| k.0 == plug)
            .map(|(_, v)| *v)
            .collect()
    };
    // A value that stays, of no device of the flat.
    let stays = 900_005;
    lock(&c.history).number(stays, t("10:30:00"), Some(7.0), None);
    lock(&c.history).activity(
        t("10:16:00"),
        "change",
        (Some(&plug), Some("main"), Some("onoff"), Some("on")),
        Some(&json!(true)),
        None,
        None,
        None,
        "p_other",
    );
    let span = (t("10:00:00"), t("12:00:00"));
    writes_fail(c, t("10:00:00"), true).await;
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    let (c3, plug2, values2) = (c.clone(), plug.clone(), values.clone());
    let out = tokio::spawn(async move {
        crate::building::moves::delete_history(&c3, crate::model::FIRST_HOME, &[plug2], &values2).await
    });
    settle().await;
    {
        let hist = lock(&c.history);
        assert_eq!(hist.writing.len(), 1);
        assert!(
            hist.unwritten_numbers(meter, span.0, span.1).is_empty(),
            "not read any more"
        );
        assert!(hist.unwritten_states(switch, span.0, span.1).is_empty());
        assert!(hist.pending_stats(meter, true).is_empty());
        assert!(
            hist.unwritten_activity()
                .all(|a| a.device.as_deref() != Some(plug.as_str()))
        );
        assert_eq!(hist.unwritten_numbers(stays, span.0, span.1).len(), 1);
    }
    release.send(()).unwrap();
    assert!(!flush.await.unwrap(), "the write fails");
    held.await.unwrap();
    out.await.unwrap().unwrap();
    {
        let hist = lock(&c.history);
        assert!(hist.writing.is_empty());
        assert!(
            hist.samples.iter().all(|s| !values.contains(&s.0)),
            "not put back"
        );
        assert!(hist.states.iter().all(|s| !values.contains(&s.0)));
        assert!(hist.finished.iter().all(|(_, r)| !values.contains(&r.value_id)));
        assert!(
            hist.activity
                .iter()
                .all(|a| a.device.as_deref() != Some(plug.as_str()))
        );
        assert_eq!(hist.samples.len(), 1, "the value that stays is put back");
    }
    writes_fail(c, t("10:00:00"), false).await;
    assert!(c.flush(true).await);
    assert!(stored(c, meter, span).await.is_empty());
    assert_eq!(stored(c, stays, span).await.len(), 1);
    let (states, five, hours, activity) =
        c.db.call(move |dbs| {
            let f = ActivityFilter {
                device: Some(plug.clone()),
                ..Default::default()
            };
            Ok((
                read_states(dbs, switch, span.0, span.1, 100)?,
                read_stats(dbs, meter, span.0, span.1, false, 100)?.rows,
                read_stats(dbs, meter, span.0, span.1, true, 100)?.rows,
                read_activity(dbs, &f, i64::MAX, 100, homesm_base::time::now_ms())?,
            ))
        })
        .await
        .unwrap();
    assert!(states.is_empty() && five.is_empty() && hours.is_empty() && activity.is_empty());
}

/// What a home forgets while a batch is in flight is neither read from it
/// nor put back when its write fails: the readings, summaries and time on
/// of its values and its activity entries; a person's presence entries
/// alike, and the time on of a device that is gone.
#[test]
fn what_is_forgotten_during_a_write_is_not_put_back() {
    let mut h = History::default();
    let t = 3_600_000;
    for v in [1, 2] {
        h.number(v, t, Some(v as f64), Some(StatKind::Measurement));
        h.number(v, t + FIVE_MIN, Some(v as f64), Some(StatKind::Measurement));
    }
    for v in [3, 4] {
        h.on_time(v, t, OnInput::On(Some(true)));
        h.on_time(v, t + 2 * HOUR, OnInput::On(Some(false)));
    }
    let entry = |h: &mut History, home: &str, device: &str| {
        h.activity(
            t,
            "change",
            (Some(device), Some("main"), Some("onoff"), Some("on")),
            None,
            None,
            None,
            None,
            home,
        );
    };
    entry(&mut h, "flat", "d1");
    entry(&mut h, "p_home", "d2");
    h.activity(
        t,
        "person",
        (None, None, None, None),
        Some(&json!({ "person": "u_eva", "home": true })),
        None,
        None,
        None,
        "p_home",
    );
    let p = h.take(false, t + 3 * HOUR);
    let (batch, pending) = h.hold(p, t + 3 * HOUR);
    assert!(h.kept(batch, &pending).is_none(), "nothing forgotten yet");
    h.forget_home("flat", &HashSet::from([1]), &["d1".to_owned()]);
    h.forget_person("u_eva");
    h.forget_on_times(&[3]);
    assert!(h.unwritten_numbers(1, 0, i64::MAX).is_empty());
    assert_eq!(h.unwritten_numbers(2, 0, i64::MAX).len(), 2);
    assert!(h.pending_stats(1, false).is_empty());
    assert_eq!(h.pending_stats(2, false).len(), 1);
    assert!(h.on_time_rows(3, t + 3 * HOUR).is_empty());
    assert_eq!(h.on_time_rows(4, t + 3 * HOUR).len(), 2);
    assert_eq!(h.pending_activity().len(), 1);
    let kept = h.kept(batch, &pending).unwrap();
    assert_eq!(kept.samples.len(), 2);
    assert_eq!(kept.activity.len(), 1);
    // The write fails and gives back all it took, the batch itself.
    let mut w = Write {
        failed: Some(("full".into(), Some(i64::MIN))),
        ..Write::default()
    };
    assert!(w.give_back(pending).is_none());
    assert!(h.done(batch, w).is_err());
    assert!(h.writing.is_empty());
    assert_eq!(h.samples.iter().map(|s| s.0).collect::<Vec<_>>(), vec![2, 2]);
    assert!(h.finished.iter().all(|(_, r)| r.value_id == 2));
    assert!(h.on_rows.iter().all(|r| r.value_id == 4));
    assert_eq!(h.activity.len(), 1);
    assert_eq!(h.activity[0].device.as_deref(), Some("d2"));
    // A batch lost with the writer is put back alike.
    let p = h.take(false, t + 3 * HOUR);
    let (batch, _) = h.hold(p, t + 3 * HOUR);
    h.forget_home("p_home", &HashSet::from([2]), &[]);
    h.lost(batch);
    assert!(h.samples.is_empty() && h.activity.is_empty() && h.writing.is_empty());
}

// ------------------------------------------------------------ limits

/// While writes fail, the summaries and the hours of time on waiting keep
/// to their limit: the oldest 5-minute summaries go first, with their
/// runs, then the oldest hourly ones, each counted. While writes succeed
/// nothing is dropped, however many a gap's spread ends at once.
#[test]
fn what_waits_keeps_to_its_limit_while_writes_fail() {
    let mut h = History::default();
    let row = |v: i64, start: i64| StatRow {
        value_id: v,
        start,
        sum: Some(1.0),
        last: Some(1.0),
        ..StatRow::default()
    };
    // A spread ended at one reading: more than the limit, kept.
    for i in 0..MAX_FINISHED as i64 + 10 {
        h.finished.push((false, row(1, i * FIVE_MIN)));
    }
    h.number(9, 0, Some(1.0), Some(StatKind::Measurement));
    assert_eq!(h.finished.len(), MAX_FINISHED + 10);
    assert_eq!(h.dropped, 0);
    // The write fails: put back, the oldest 5-minute ones go.
    let p = h.take(false, 0);
    let mut back = p;
    back.stats.insert(0, (true, row(2, 0)));
    back.runs = (0..20)
        .map(|i| Run {
            value_id: 1,
            start: i * FIVE_MIN,
            seen: 0,
            at: 0,
            low_since: None,
            step: None,
            before: None,
        })
        .collect();
    h.restore(back);
    assert_eq!(h.finished.len(), MAX_FINISHED);
    assert_eq!(h.dropped, 11);
    assert!(
        h.finished.iter().any(|(hour, r)| *hour && r.value_id == 2),
        "the hourly one stays"
    );
    assert_eq!(
        h.finished
            .iter()
            .filter(|(hour, _)| !*hour)
            .map(|(_, r)| r.start)
            .min(),
        Some(11 * FIVE_MIN)
    );
    assert_eq!(h.runs.len(), 9, "the runs of the rows that went go with them");
    // Still failing: what ends next keeps to the limit too.
    h.number(9, HOUR, Some(1.0), Some(StatKind::Measurement));
    assert_eq!(h.finished.len(), MAX_FINISHED);
    // Hours of time on alike.
    for i in 0..MAX_FINISHED as i64 + 5 {
        h.on_rows.push(row(3, i * HOUR));
    }
    h.on_time(4, 0, OnInput::On(Some(true)));
    assert_eq!(h.on_rows.len(), MAX_FINISHED);
    assert_eq!(h.on_rows[0].start, 5 * HOUR);
}

/// A week whose file is at another format (its upgrade at start failed):
/// the write drops that week's rows, counts them and says so once, and
/// writes the other weeks and the summaries.
#[tokio::test]
async fn a_week_at_another_format_is_dropped_and_the_rest_written() {
    let h = home().await;
    let c = &h.core;
    let now = homesm_base::time::now_ms();
    let old = now - 7 * homesm_base::time::DAY;
    // The file of a week before this one, left at format 2.
    let name = crate::db::week_name(old);
    let path = c.cfg.data_dir.join("history").join(format!("{name}.db"));
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sample (value_id INTEGER NOT NULL, t INTEGER NOT NULL, v REAL, PRIMARY KEY (value_id, t)) WITHOUT ROWID;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('format', '2');",
        )
        .unwrap();
    }
    let v = 900_006;
    {
        let mut hist = lock(&c.history);
        hist.number(v, old, Some(1.0), Some(StatKind::Measurement));
        hist.number(v, old + 1, Some(2.0), None);
        hist.number(v, now - MINUTE, Some(3.0), Some(StatKind::Measurement));
    }
    assert!(c.flush(false).await, "the write goes on");
    assert_eq!(lock(&c.history).dropped, 2);
    assert_eq!(stored(c, v, (now - HOUR, now)).await.len(), 1);
    let five =
        c.db.call(move |dbs| read_stats(dbs, v, old - HOUR, now, false, 100))
            .await
            .unwrap();
    assert_eq!(five.rows.len(), 1, "the summary is written");
    lock(&c.history).number(v, old + 2, Some(4.0), None);
    assert!(c.flush(false).await);
    assert_eq!(lock(&c.history).dropped, 3);
    assert_eq!(lock(&c.history).left.len(), 1, "said once");
    let format: String = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(format, "2", "left as it is");
}

// ------------------------------------------------------------ no missing bar

/// A 5-minute period that ended and waits for the next write is a bar of
/// the 5-minute view, in place of the row stored for it before (a stop's
/// or a backup's write of the period that ran); the period that runs is
/// the last bar.
#[tokio::test]
async fn a_period_not_written_is_a_bar_in_place_of_the_stored_one() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("sensor", "climate_sensor", &["temperature_measurement"])],
        true,
    );
    let sensor = id_of(c, "sensor");
    // An hour of yesterday: its 5-minute rows are kept.
    let base = {
        let t = homesm_base::time::now_ms() - homesm_base::time::DAY;
        t - t.rem_euclid(HOUR)
    };
    let t = move |m: i64| base + m * MINUTE;
    let read = |x: f64, m: i64| {
        c.module_readings(
            MODULE,
            vec![reading(
                "sensor",
                "temperature_measurement",
                "temperature",
                Data::Number(x),
                t(m),
            )],
        )
    };
    let view = || async {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "GET",
            &format!(
                "/history/samples?device={sensor}&part=main&capability=temperature_measurement&value=temperature&from={}&to={}&resolution=5m",
                format_rfc3339(t(0)),
                format_rfc3339(t(10)),
            ),
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json["points"].clone()
    };
    read(20.0, 1);
    read(22.0, 2);
    // The period that runs is written as it is so far.
    assert!(c.flush(true).await);
    let v = value_of(c, &sensor, "temperature_measurement", "temperature");
    let rows =
        c.db.call(move |dbs| read_stats(dbs, v, t(0), t(10), false, 10))
            .await
            .unwrap()
            .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].mean, Some(21.0));
    read(24.0, 3);
    read(30.0, 6);
    assert_eq!(
        lock(&c.history).pending_stats(v, false).len(),
        1,
        "it ended, not written"
    );
    let bars = json!([[t(0), 22.0, 20.0, 24.0], [t(5), 30.0, 30.0, 30.0]]);
    assert_eq!(view().await, bars);
    assert!(c.flush(false).await);
    assert_eq!(view().await, bars);
}
