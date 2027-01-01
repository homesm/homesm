//! The online module's calendars move to `calsync` (docs/contracts/
//! module-protocol.md, "Calendars handed over"; architecture.md, A91), and
//! `calsync` runs only while a home has a calendar of it.
//!
//! **The move**, whenever a module that offers `calendar_handover`
//! connects: `calendar.handover` answers its calendars; `calsync` (started
//! for it when it is stopped) takes them with `calendar.adopt` and
//! announces their devices; in one `home.db` transaction each old device
//! takes its new hardware as a replaced device does (A35), with its
//! calendar's `soon` and `every` ([`crate::replace::hand_over`]), so its
//! id, name, room, rights, rules, cards and history stay; the calendars are
//! configured and their horizon read. The entries moved are kept in
//! `home.db`'s `meta` (`calendar_handover_drop`) until the old module has
//! forgotten them (`calendar.handover` with `drop`), so that a stop or a
//! module that does not answer loses none. The move can run twice: an entry
//! already taken answers the same device, whose old one is gone.
//!
//! **Stopping.** `calsync` is stopped [`IDLE`] after the last of its
//! calendars went and no set-up conversation of it was touched, on one
//! exact timer; a home without one runs no process.
//!
//! Limits: [`crate::host::START_WAIT_MS`] for `calsync` to start, and
//! [`ADOPT_WAIT_MS`] for it to announce what it took; the entries a module
//! hands over are its own (at most its 20).

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use homesm_base::time::{MINUTE, now_ms};
use homesm_protocol::{self as proto, method, offer};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::SYNC_MODULE;
use crate::core::{Core, lock};

/// How long the move waits for `calsync` to announce what it took.
pub const ADOPT_WAIT_MS: u64 = 15_000;
/// `calsync` stops this long after its last calendar went and its last
/// set-up conversation was touched.
pub const IDLE: i64 = 10 * MINUTE;
/// The entries moved and not yet dropped, in `home.db`'s `meta`.
const DROP_KEY: &str = "calendar_handover_drop";

/// When the last set-up conversation of `calsync` was touched, or its last
/// calendar went; and the timer's generation, so that one timer runs.
static TOUCHED: AtomicI64 = AtomicI64::new(0);
static TIMER: AtomicU64 = AtomicU64::new(0);

async fn pending(core: &Core) -> Vec<String> {
    core.db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT value FROM meta WHERE key = ?1", params![DROP_KEY], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .map_err(|e| e.to_string())
        })
        .await
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

async fn set_pending(core: &Core, ids: &[String]) {
    let text = json!(ids).to_string();
    let empty = ids.is_empty();
    let _ = core
        .db
        .call(move |dbs| {
            let r = if empty {
                dbs.home
                    .execute("DELETE FROM meta WHERE key = ?1", params![DROP_KEY])
            } else {
                dbs.home.execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                    params![DROP_KEY, text],
                )
            };
            r.map(|_| ()).map_err(|e| e.to_string())
        })
        .await;
}

/// The entries moved are dropped by every module that handed them over.
async fn drop_moved(core: &Arc<Core>) {
    let ids = pending(core).await;
    if ids.is_empty() {
        return;
    }
    // The modules' table is let go before each is asked about (offers and
    // is_running take it themselves).
    let all: Vec<String> = lock(&core.host.mods).keys().cloned().collect();
    let from: Vec<String> = all
        .into_iter()
        .filter(|m| core.host.offers(m, offer::CALENDAR_HANDOVER) && core.host.is_running(m))
        .collect();
    let mut all_ok = !from.is_empty();
    for m in from {
        let p = proto::CalendarHandoverParams::drop_entries(ids.clone());
        let ok = match serde_json::to_value(&p) {
            Ok(v) => core
                .host
                .call(&m, method::CALENDAR_HANDOVER, v, 5_000)
                .await
                .is_ok(),
            Err(_) => false,
        };
        all_ok &= ok;
    }
    if all_ok {
        tracing::info!(
            "the calendars moved to {SYNC_MODULE} were dropped by the module that handed them over"
        );
        set_pending(core, &[]).await;
    }
}

/// Waits until the model has every device of `calsync` named, at most
/// [`ADOPT_WAIT_MS`].
async fn wait_devices(core: &Arc<Core>, devices: &[String]) {
    let mut rx = core.bus.subscribe();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(ADOPT_WAIT_MS);
    loop {
        let all = {
            let m = lock(&core.model);
            devices.iter().all(|d| m.device_id_for(SYNC_MODULE, d).is_some())
        };
        if all {
            return;
        }
        tokio::select! {
            r = rx.recv() => if r.is_err() { return },
            _ = tokio::time::sleep_until(deadline) => return,
        }
    }
}

/// `calsync` runs: started, enabled for good, when it is stopped.
async fn running(core: &Arc<Core>) -> bool {
    if core.host.is_running(SYNC_MODULE) {
        return true;
    }
    if core.is_safe_mode() {
        return false;
    }
    if !core.host.is_enabled(SYNC_MODULE) {
        set_enabled(core, true).await;
    }
    crate::host::Host::wait_started(core, SYNC_MODULE, crate::host::START_WAIT_MS).await
}

/// Turns `calsync` on or off as the core's own doing: kept in `home.db`'s
/// `module`, no change of a person's.
async fn set_enabled(core: &Arc<Core>, on: bool) {
    let _ = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO module (id, enabled, added) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET enabled = ?2",
                    params![SYNC_MODULE, on as i64, now_ms()],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await;
    if let Some(m) = lock(&core.host.mods).get_mut(SYNC_MODULE) {
        m.enabled = on;
    }
    if on {
        crate::host::Host::start(core, SYNC_MODULE);
    } else {
        crate::host::Host::stop(core, SYNC_MODULE).await;
    }
    if let Some(j) = core.host.json(core, SYNC_MODULE) {
        core.bus.send(crate::events::Topic::Modules, json!([j]));
    }
}

/// The move from `from`, a module that offers `calendar_handover`; runs
/// each time it connects.
pub async fn run(core: &Arc<Core>, from: &str) {
    if !core.host.offers(from, offer::CALENDAR_HANDOVER) {
        return;
    }
    drop_moved(core).await;
    let entries: Vec<proto::CalendarEntry> = match core
        .host
        .call(from, method::CALENDAR_HANDOVER, json!({}), 5_000)
        .await
        .ok()
        .and_then(|v| serde_json::from_value::<proto::CalendarEntries>(v).ok())
    {
        Some(e) => e.entries,
        None => return,
    };
    // Only the entries whose device the core still has at `from`: the
    // others moved already, or were never this core's.
    let olds: Vec<(proto::CalendarEntry, String)> = {
        let m = lock(&core.model);
        entries
            .into_iter()
            .filter_map(|e| m.device_id_for(from, &e.id).cloned().map(|d| (e, d)))
            .collect()
    };
    if olds.is_empty() {
        return;
    }
    if !running(core).await {
        tracing::warn!(
            "{} calendars wait for {SYNC_MODULE}, which does not run",
            olds.len()
        );
        return;
    }
    let params = proto::CalendarAdoptParams::new(olds.iter().map(|(e, _)| e.clone()).collect());
    let adopted: proto::CalendarAdopted = match serde_json::to_value(&params) {
        Ok(v) => match core
            .host
            .call(SYNC_MODULE, method::CALENDAR_ADOPT, v, 10_000)
            .await
        {
            Ok(a) => match serde_json::from_value(a) {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!("calendar.adopt answered what cannot be read: {e}");
                    return;
                }
            },
            Err(e) => {
                tracing::warn!("calendar.adopt: {}", e.message);
                return;
            }
        },
        Err(_) => return,
    };
    let devices: Vec<String> = adopted.devices.iter().map(|a| a.device.clone()).collect();
    wait_devices(core, &devices).await;
    let pairs: Vec<(String, String, Option<u32>, u32)> = {
        let m = lock(&core.model);
        adopted
            .devices
            .iter()
            .filter_map(|a| {
                let (e, old) = olds.iter().find(|(e, _)| e.id == a.entry)?;
                let new = m.device_id_for(SYNC_MODULE, &a.device)?.clone();
                (new != *old).then(|| (old.clone(), new, e.soon, e.every.clamp(5, 60)))
            })
            .collect()
    };
    // What the core holds of the new devices goes to the old ones.
    let held: Vec<(String, Option<proto::CalendarState>)> = {
        let c = lock(&core.calendars);
        pairs
            .iter()
            .map(|(old, new, _, _)| (old.clone(), c.cals.get(new).and_then(|x| x.sync.clone())))
            .collect()
    };
    match crate::replace::hand_over(core, &pairs).await {
        Ok(n) => tracing::info!("{n} calendars moved from {from} to {SYNC_MODULE}, each with its device id"),
        Err(e) => {
            tracing::warn!("the calendars' move: {}", e.message);
            return;
        }
    }
    for (_, new, _, _) in &pairs {
        super::forget(core, new);
    }
    for (old, sync) in held {
        super::adopt(core, &old).await;
        if let Some(s) = sync
            && let Some(x) = lock(&core.calendars).cals.get_mut(&old)
        {
            x.sync = Some(s);
        }
        super::synced::configure(core, &old).await;
        let mid = lock(&core.model)
            .devices
            .get(&old)
            .map(|d| d.module_device.clone());
        if let Some(mid) = mid {
            super::read_horizon(core, SYNC_MODULE, &old, &mid).await;
        }
    }
    // Only the entries relinked now are dropped by the online module: one
    // whose device did not come in time, or came as the old one, waits for
    // the next connect, where `calendar.adopt` answers the same device and
    // the relink completes.
    let mut ids = pending(core).await;
    for e in moved_entries(&olds, &pairs) {
        if !ids.contains(&e) {
            ids.push(e);
        }
    }
    set_pending(core, &ids).await;
    drop_moved(core).await;
}

/// The online module's entries whose devices `hand_over` relinked: the
/// entries of the old devices among the pairs.
fn moved_entries(
    olds: &[(proto::CalendarEntry, String)],
    pairs: &[(String, String, Option<u32>, u32)],
) -> Vec<String> {
    olds.iter()
        .filter(|(_, old)| pairs.iter().any(|(o, _, _, _)| o == old))
        .map(|(e, _)| e.id.clone())
        .collect()
}

/// Something of `calsync` happened that keeps it running a while: one of
/// its set-up conversations was touched, or one of its calendars went. Its
/// idle timer starts again.
pub fn touched(core: &Arc<Core>) {
    TOUCHED.store(now_ms(), Ordering::Relaxed);
    arm(core);
}

fn calendars_of_calsync(core: &Core) -> usize {
    lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == SYNC_MODULE)
        .count()
}

/// The one timer that stops `calsync` [`IDLE`] after it was last touched,
/// while it has no calendar.
pub fn arm(core: &Arc<Core>) {
    let round = TIMER.fetch_add(1, Ordering::Relaxed) + 1;
    let core = core.clone();
    tokio::spawn(async move {
        loop {
            let due = TOUCHED.load(Ordering::Relaxed) + IDLE;
            let wait = (due - now_ms()).max(0) as u64;
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(wait)) => {}
                _ = core.stop.notified() => return,
            }
            if TIMER.load(Ordering::Relaxed) != round {
                return;
            }
            if TOUCHED.load(Ordering::Relaxed) + IDLE > now_ms() {
                continue;
            }
            if calendars_of_calsync(&core) == 0 && core.host.is_enabled(SYNC_MODULE) {
                tracing::info!("{SYNC_MODULE} has no calendar: it stops until one is linked");
                set_enabled(&core, false).await;
            }
            return;
        }
    });
}

/// At start: a `calsync` with no calendar stops [`IDLE`] later.
pub fn start(core: &Arc<Core>) {
    if core.host.is_enabled(SYNC_MODULE) && calendars_of_calsync(core) == 0 {
        touched(core);
    }
}

/// A device of `calsync` went: when it was the last, the idle timer starts.
pub fn device_gone(core: &Arc<Core>, module: &str) {
    if module == SYNC_MODULE && calendars_of_calsync(core) == 0 {
        touched(core);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The online module is told to drop only the entries whose devices
    /// were relinked: one whose `calsync` device had not come in time is
    /// kept, with its token, for the next connect.
    #[test]
    fn only_the_relinked_entries_are_dropped() {
        let olds = vec![
            (
                proto::CalendarEntry::new("school", "link", "Europe/London", 60),
                "d_school".to_owned(),
            ),
            (
                proto::CalendarEntry::new("work", "google", "Europe/London", 15),
                "d_work".to_owned(),
            ),
        ];
        // Only d_school's new device was in the model before the wait ended.
        let pairs = vec![("d_school".to_owned(), "d_calsync_1".to_owned(), None, 60)];
        assert_eq!(moved_entries(&olds, &pairs), vec!["school".to_owned()]);
        assert!(moved_entries(&olds, &[]).is_empty());
    }
}
