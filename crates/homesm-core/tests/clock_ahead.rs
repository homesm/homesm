//! A clock that ran ahead and was put right (clock.rs), and one somebody set
//! back by mistake. Its own test binary with one test, because a process has
//! one clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::time::{DAY, HOUR, MINUTE, hold, is_held, machine_ms, now_ms, set_past};
use homesm_base::{Data, Quality};
use homesm_core::Core;
use homesm_core::clock::{self, newest, unset, used, went_back};
use homesm_core::core::lock;
use homesm_protocol::Reading;

mod clock_home;
use clock_home::{MODULE, open, reads};

/// The program's clock says `at`.
fn set_clock(at: i64) {
    set_past(machine_ms() - at);
}

/// The meter in Wh at real minute `k`: a plug under a heavy load, 2.4 kW.
fn wh(k: i64) -> f64 {
    100_000.0 + 40.0 * k as f64
}

/// What the plug and the lamp, which is on, say at real minute `k`, by the
/// clock there is.
fn minute(core: &Arc<Core>, k: i64) {
    // A module stamps by the machine's clock.
    let at = if is_held() { machine_ms() } else { now_ms() };
    reads(core, wh(k), at);
    core.module_readings(
        MODULE,
        vec![
            Reading::new("lamp", "main", "onoff", "on", Data::Bool(true))
                .at(at)
                .quality(Quality::Fresh),
        ],
    );
}

/// How a clock that ran ahead is put right.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Right {
    /// While the core runs.
    Running,
    /// While it is stopped.
    Stopped,
    /// In a restart of the machine, whose clock is not set yet when the core
    /// starts.
    Restarted,
}

/// The minute's look at the clock; `right` is what the system says of it.
async fn look(core: &Arc<Core>, right: bool) -> bool {
    let Some(back) = went_back(|| right) else {
        return false;
    };
    assert!(core.clock_put_right(back).await);
    used(now_ms());
    true
}

/// A value's stored rows by their start: the sum, or the mean without one.
async fn rows(core: &Arc<Core>, table: &str, cap: &str, value: &str) -> BTreeMap<i64, f64> {
    core.flush(true).await;
    let id = {
        let m = lock(&core.model);
        let device = if cap == "onoff" { "lamp" } else { "plug" };
        let did = m.device_id_for(MODULE, device).cloned().unwrap();
        m.value_ids[&(did, "main".to_owned(), cap.to_owned(), value.to_owned())]
    };
    let sql = format!("SELECT start, coalesce(sum, mean) FROM {table} WHERE value_id = ?1");
    core.db
        .call(move |dbs| {
            let mut st = dbs.stats.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = st
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

/// Both tables hold what the meter rose until real minute `k`, once, and
/// nothing after now.
async fn counted_once(core: &Arc<Core>, k: i64, case: &str) {
    for table in ["stat_hour", "stat_5min"] {
        let r = rows(core, table, "energy_meter", "imported").await;
        let (sum, rose) = (r.values().sum::<f64>(), wh(k) - wh(0));
        assert!((sum - rose).abs() < 1e-6, "{case}: {table} holds {sum} of {rose}");
        for (cap, value) in [
            ("energy_meter", "imported"),
            ("temperature_measurement", "temperature"),
            ("onoff", "on"),
        ] {
            let after = rows(core, table, cap, value).await.range(now_ms() + 1..).count();
            assert_eq!(after, 0, "{case}: {value} in {table}");
        }
    }
}

/// Right for an hour, `off` ahead for `wrong` minutes, then right again. The
/// time service is sure of it two minutes later, but in a stop.
async fn ahead(off: i64, wrong: i64, how: Right) {
    let case = format!("{} h ahead for {wrong} min, put right: {how:?}", off / HOUR);
    let dir = std::env::temp_dir().join(format!("homesm-ahead-{}-{}", std::process::id(), machine_ms()));
    let t0 = machine_ms() - 30 * DAY;
    let t0 = t0 - t0.rem_euclid(HOUR);
    let real = |k: i64| t0 + k * MINUTE;
    set_clock(t0);
    used(t0);
    let mut core = open(&dir).await;
    let right = 61 + wrong;
    let mut seen = 0;
    for k in 0..=right + 120 {
        if k == right && how != Right::Running {
            core.flush(true).await;
            core.stop.notify_waiters();
            drop(core);
            if how == Right::Restarted {
                unset(None, 0);
                hold(newest(&dir).unwrap());
            }
            set_clock(real(k));
            core = open(&dir).await;
        }
        set_clock(real(k) + if (61..right).contains(&k) { off } else { 0 });
        if k == right + 2 && is_held() {
            clock::minute(true);
        }
        let sure = k >= right + if how == Right::Stopped { 0 } else { 2 };
        seen += i32::from(look(&core, sure).await);
        minute(&core, k);
        if k % 2 == 1 {
            core.flush(false).await;
        }
    }
    assert_eq!(seen, 1, "{case}");
    let end = right + 120;
    counted_once(&core, end, &case).await;
    // The thermometer goes on at once, and no lamp is on longer than it was.
    let t = rows(&core, "stat_5min", "temperature_measurement", "temperature").await;
    assert!(t.range(real(right)..).count() >= 23, "{case}: {t:?}");
    // That of the hours that went with the clock ahead is not known again.
    let on = rows(&core, "stat_hour", "onoff", "on").await;
    // (Two minutes more: those until the time service was sure.)
    assert!(on.values().all(|h| *h <= 1.05), "{case}: {on:?}");
    let on: f64 = on.values().sum::<f64>() * 60.0;
    assert!(
        on <= end as f64 + 5.0 && on >= (end - wrong) as f64 - 5.0,
        "{case}: on for {on} of {end} min"
    );
    // No value is of a time that has not been.
    assert!(
        lock(&core.model)
            .values
            .values()
            .all(|v| v.at <= now_ms() && v.since <= now_ms())
    );
    core.stop.notify_waiters();
    drop(core);

    // The next start finds nothing wrong, and goes on.
    set_clock(real(end + 1));
    let core = open(&dir).await;
    for k in end + 1..=end + 30 {
        set_clock(real(k));
        minute(&core, k);
    }
    counted_once(&core, end + 30, &case).await;
    core.stop.notify_waiters();
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A meter that only the wrong clock has seen has no row before: it starts
/// again with its next reading, and goes on after a restart.
async fn first_seen_ahead() {
    let dir = std::env::temp_dir().join(format!("homesm-first-{}-{}", std::process::id(), machine_ms()));
    let t0 = machine_ms() - 30 * DAY;
    let t0 = t0 - t0.rem_euclid(HOUR);
    let real = |k: i64| t0 + k * MINUTE;
    set_clock(real(0) + 10 * DAY);
    used(now_ms());
    let mut core = open(&dir).await;
    for k in 0..=90 {
        if k == 60 {
            core.flush(true).await;
            core.stop.notify_waiters();
            drop(core);
            set_clock(real(k));
            core = open(&dir).await;
        }
        set_clock(real(k) + if k < 30 { 10 * DAY } else { 0 });
        assert_eq!(look(&core, true).await, k == 30);
        minute(&core, k);
        core.flush(false).await;
    }
    for table in ["stat_hour", "stat_5min"] {
        let r = rows(&core, table, "energy_meter", "imported").await;
        let (sum, rose) = (r.values().sum::<f64>(), wh(90) - wh(30));
        assert!((sum - rose).abs() < 1e-6, "{table} holds {sum} of {rose}");
        assert!(r.keys().all(|t| *t <= now_ms()), "{table}: {r:?}");
    }
    core.stop.notify_waiters();
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two days by the right clock, then somebody sets it a day and a half back
/// for some minutes: the system does not say that it is right, and nothing
/// stored goes.
async fn set_back_by_mistake() {
    let dir = std::env::temp_dir().join(format!("homesm-back-{}-{}", std::process::id(), machine_ms()));
    let t0 = machine_ms() - 30 * DAY;
    let t0 = t0 - t0.rem_euclid(HOUR);
    let real = |k: i64| t0 + k * MINUTE;
    set_clock(t0);
    used(t0);
    let core = open(&dir).await;
    for k in (0..=2880).step_by(10) {
        set_clock(real(k));
        assert!(!look(&core, true).await);
        minute(&core, k);
        core.flush(false).await;
    }
    let before = rows(&core, "stat_hour", "energy_meter", "imported").await;
    assert_eq!(before.len(), 49);
    for k in 2881..=2890 {
        set_clock(real(k) - 36 * HOUR);
        assert!(!look(&core, false).await, "not said to be right");
        minute(&core, k);
        core.flush(false).await;
    }
    for k in 2891..=2910 {
        set_clock(real(k));
        assert!(!look(&core, true).await, "where it was before");
        minute(&core, k);
    }
    let after = rows(&core, "stat_hour", "energy_meter", "imported").await;
    for (start, was) in &before {
        assert!(
            (after[start] - was).abs() < 1e-6,
            "{start}: {was}, now {}",
            after[start]
        );
    }
    counted_once(&core, 2910, "set back by mistake").await;
    core.stop.notify_waiters();
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_clock_that_ran_ahead_counts_energy_once() {
    for how in [Right::Running, Right::Stopped, Right::Restarted] {
        ahead(2 * HOUR, 120, how).await;
        ahead(10 * DAY, 120, how).await;
        // Longer than it is ahead: real time has passed some of its rows.
        ahead(2 * HOUR, 300, how).await;
    }
    first_seen_ahead().await;
    set_back_by_mistake().await;
    // A correction of a few minutes is none.
    set_clock(machine_ms());
    used(now_ms() + 4 * MINUTE);
    assert_eq!(went_back(|| true), None);
    set_past(0);
}
