//! When the core looks for something new by itself: the one rule for its own updates
//! (update/), the marketplace's catalogue (marketplace.rs) and the devices' firmware
//! (firmware.rs).
//!
//! A look is due 24 hours after the last one, whoever asked for that one, and at the earliest
//! a minute after the core started: then for a home that never looked, or last looked a day
//! ago or longer. A look that failed counts as a look. When the last one was made is kept in
//! `home.db`'s `meta`, so that a restart does not start the day again. Nothing polls: the core
//! sleeps until the instant.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use homesm_base::time::{DAY, MINUTE, now_ms};
use tokio::sync::watch;

use crate::core::{Core, lock};

/// What the core looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum For {
    /// A new version of HomeSM.
    Updates,
    /// The marketplace's catalogue.
    Catalogue,
    /// New firmware for the devices.
    Firmware,
}

impl For {
    /// The key in `meta` that keeps when the last look was made, in milliseconds since 1970.
    fn key(self) -> &'static str {
        match self {
            For::Updates => "looked_updates",
            For::Catalogue => "looked_catalogue",
            For::Firmware => "looked_firmware",
        }
    }
}

/// When the last look for each was made (`Core::looks`).
#[derive(Debug, Default)]
pub struct Looks(Mutex<HashMap<For, i64>>);

impl Looks {
    /// The looks `meta` holds, as the core opens: `get` answers a key's value.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Looks {
        let kept = [For::Updates, For::Catalogue, For::Firmware]
            .into_iter()
            .filter_map(|what| Some((what, get(what.key())?.parse().ok()?)));
        Looks(Mutex::new(kept.collect()))
    }

    /// When the last look was made; none when none ever was.
    pub fn last(&self, what: For) -> Option<i64> {
        lock(&self.0).get(&what).copied()
    }
}

/// When the next look is due, for a core that started at `started` and looked at `last`. A time
/// still to come is none: the clock was wrong then, or was set since.
fn due(started: i64, last: Option<i64>, now: i64) -> i64 {
    let first = if started <= now { started + MINUTE } else { now };
    match last.filter(|at| *at <= now) {
        Some(at) => first.max(at + DAY),
        None => first,
    }
}

/// When the core looks next by itself.
pub fn next(core: &Core, what: For) -> i64 {
    due(core.started, core.looks.last(what), now_ms())
}

/// A look is made now: kept before it begins, so that one that fails counts too.
pub async fn made(core: &Core, what: For) {
    let now = now_ms();
    lock(&core.looks.0).insert(what, now);
    let kept = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    [what.key(), &now.to_string()],
                )
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .await;
    if let Err(e) = kept {
        tracing::debug!("when the last look was made could not be kept: {e}");
    }
}

/// Looks for `what` whenever a look is due, for the life of the core. `look` says that it is
/// made with [`made`]; one that is not, because something else is in progress, is due again a
/// minute later.
pub async fn every_day<L>(core: &Core, what: For, look: impl Fn() -> L)
where
    L: Future<Output = ()>,
{
    loop {
        let wait = next(core, what) - now_ms();
        if wait <= 0 {
            look().await;
        }
        let wait = if wait <= 0 { MINUTE } else { wait };
        // The clock may have been set, or somebody may have looked meanwhile: the instant is
        // worked out again after the sleep.
        tokio::time::sleep(Duration::from_millis(wait.unsigned_abs())).await;
    }
}

/// Does `work` while `on` says so: begun when it is switched on, and dropped where it stands
/// when it is switched off or nobody can switch it any more.
pub async fn while_on<W>(mut on: watch::Receiver<bool>, work: impl Fn() -> W)
where
    W: Future<Output = ()>,
{
    loop {
        if on.wait_for(|on| *on).await.is_err() {
            return;
        }
        tokio::select! {
            () = work() => return,
            off = on.wait_for(|on| !*on) => {
                if off.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use homesm_base::time::HOUR;

    use super::*;

    /// 1 January 2027, 12:00 UTC.
    const NOON: i64 = 1_798_804_800_000;

    #[test]
    fn a_look_is_due_a_day_after_the_last_one() {
        // The core has run for a week; the last look was an hour ago, whoever asked for it.
        let started = NOON - 7 * DAY;
        assert_eq!(due(started, Some(NOON - HOUR), NOON), NOON + 23 * HOUR);
        // A day ago, to the millisecond: now.
        assert_eq!(due(started, Some(NOON - DAY), NOON), NOON);
        assert!(due(started, Some(NOON - DAY + 1), NOON) > NOON);
    }

    #[tokio::test]
    async fn work_that_is_switched_off_stops_and_begins_anew_when_switched_on() {
        // How often it was begun, and how often it was dropped.
        static BEGUN: AtomicUsize = AtomicUsize::new(0);
        static DROPPED: AtomicUsize = AtomicUsize::new(0);
        struct Dropped;
        impl Drop for Dropped {
            fn drop(&mut self) {
                DROPPED.fetch_add(1, Relaxed);
            }
        }
        let (on, seen) = watch::channel(false);
        let working = tokio::spawn(while_on(seen, async || {
            let _dropped = Dropped;
            BEGUN.fetch_add(1, Relaxed);
            std::future::pending::<()>().await;
        }));
        let now = async || {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            (BEGUN.load(Relaxed), DROPPED.load(Relaxed))
        };
        assert_eq!(now().await, (0, 0), "off from the start");
        on.send_replace(true);
        assert_eq!(now().await, (1, 0));
        // Said again: it goes on.
        on.send_replace(true);
        assert_eq!(now().await, (1, 0));
        on.send_replace(false);
        assert_eq!(now().await, (1, 1));
        on.send_replace(true);
        assert_eq!(now().await, (2, 1));
        // The core is gone.
        drop(on);
        assert_eq!(now().await, (2, 2));
        working.await.unwrap();
    }

    #[test]
    fn a_start_does_not_begin_the_day_again() {
        // Started this moment, looked ten hours before: 14 hours are left.
        assert_eq!(due(NOON, Some(NOON - 10 * HOUR), NOON), NOON + 14 * HOUR);
    }

    #[test]
    fn a_core_whose_last_look_is_old_or_missing_looks_a_minute_after_its_start() {
        for last in [None, Some(0), Some(NOON - 30 * DAY), Some(NOON - DAY)] {
            assert_eq!(due(NOON, last, NOON), NOON + MINUTE, "{last:?}");
        }
        // Its day ends within the first minute: not earlier than that minute's end.
        let last = Some(NOON - DAY + 10_000);
        assert_eq!(due(NOON, last, NOON), NOON + MINUTE);
        // The minute is over.
        assert_eq!(due(NOON, None, NOON + 5 * MINUTE), NOON + MINUTE);
    }

    #[test]
    fn a_clock_that_was_wrong_delays_no_look() {
        // The last look was made while the clock was years ahead.
        let ahead = NOON + 1000 * DAY;
        assert_eq!(due(NOON - HOUR, Some(ahead), NOON), NOON - HOUR + MINUTE);
        // The core started before its clock was set, years behind or ahead.
        assert_eq!(due(0, Some(NOON - HOUR), NOON), NOON + 23 * HOUR);
        assert_eq!(due(0, None, NOON), MINUTE);
        assert_eq!(due(ahead, None, NOON), NOON);
        assert_eq!(due(ahead, Some(NOON - HOUR), NOON), NOON + 23 * HOUR);
    }
}
