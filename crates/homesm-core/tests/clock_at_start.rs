//! A start whose clock is behind what is stored (clock.rs): a hub after a
//! power cut, until the network gives it the time. Its own test binary with
//! one test, because a process has one clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use homesm_base::time::{DAY, HOUR, MINUTE, hold, is_held, let_go, machine_ms, now_ms};
use homesm_core::Core;
use homesm_core::clock::{METERS_WAIT, minute, newest, unset};
use homesm_core::core::lock;

mod clock_home;
use clock_home::{MODULE, open, reads};

/// What the stored hours hold of the meter together, and the first and the
/// last of them.
async fn stored(core: &Arc<Core>) -> (f64, i64, i64) {
    core.flush(true).await;
    let id = {
        let m = lock(&core.model);
        let did = m.device_id_for(MODULE, "plug").cloned().unwrap();
        m.value_ids[&(
            did,
            "main".to_owned(),
            "energy_meter".to_owned(),
            "imported".to_owned(),
        )]
    };
    core.db
        .call(move |dbs| {
            dbs.stats
                .query_row(
                    "SELECT sum(sum), min(start), max(start) FROM stat_hour WHERE value_id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
}

/// When the plug's temperature was read last, as the home shows it.
fn read_at(core: &Arc<Core>) -> i64 {
    let m = lock(&core.model);
    let did = m.device_id_for(MODULE, "plug").cloned().unwrap();
    m.values
        .iter()
        .find(|(k, _)| k.0 == did && k.3 == "temperature")
        .map(|(_, v)| v.at)
        .unwrap()
}

#[tokio::test]
async fn a_hub_that_starts_with_an_old_time_counts_energy_once() {
    let dir = std::env::temp_dir().join(format!("homesm-clock-{}-{}", std::process::id(), now_ms()));
    // The true time is 30 days after what this machine's clock says.
    hold(machine_ms() + 30 * DAY);
    let core = open(&dir).await;
    let cut = now_ms();
    reads(&core, 100.0, cut - 2 * HOUR);
    reads(&core, 101.0, cut - HOUR);
    reads(&core, 102.0, cut - MINUTE);
    let (sum, first, last) = stored(&core).await;
    assert!((sum - 2.0).abs() < 1e-6, "{sum}");
    core.stop.notify_waiters();
    drop(core);

    // The power is cut, and the clock starts 30 days behind: the time goes
    // on from the newest reading.
    let_go();
    let stored_last = newest(&dir);
    assert_eq!(stored_last, Some(cut - MINUTE));
    unset(stored_last, 0);
    let core = open(&dir).await;
    assert!(now_ms() >= cut - MINUTE && now_ms() < cut + MINUTE);
    // The plug used 10 kWh meanwhile. The module reads it by the machine's
    // clock: shown as read now, and not counted yet.
    reads(&core, 112.0, machine_ms());
    assert!(read_at(&core) >= cut - MINUTE);
    assert_eq!(stored(&core).await, (2.0, first, last));
    minute(false);

    // The network sets the clock, ten days after the cut: the 10 kWh are
    // counted once, after what was stored.
    minute(true);
    assert!(!is_held());
    hold(cut + 10 * DAY);
    reads(&core, 112.0, now_ms());
    let (sum, oldest, newest_hour) = stored(&core).await;
    assert!((sum - 12.0).abs() < 1e-6, "counted once: {sum}");
    assert_eq!(oldest, first, "nothing before what was stored");
    assert!(newest_hour > last);
    drop(core);

    // Another power cut, in a home with no internet: after ten minutes the
    // meters count by the time that went on from the newest reading.
    let_go();
    let at = newest(&dir).unwrap();
    unset(Some(at), 0);
    let core = open(&dir).await;
    for _ in 0..METERS_WAIT {
        minute(false);
    }
    assert!(is_held());
    hold(at + METERS_WAIT * MINUTE);
    reads(&core, 112.05, machine_ms());
    let (sum, oldest, _) = stored(&core).await;
    assert!((sum - 12.05).abs() < 1e-6, "{sum}");
    assert_eq!(oldest, first);

    // A clock that is set is the machine's.
    let_go();
    assert!((now_ms() - machine_ms()).abs() < 1_000);
    core.flush(true).await;
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}
