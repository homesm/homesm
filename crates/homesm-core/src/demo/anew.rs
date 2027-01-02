//! A demo made from a story over its days (architecture.md, A59). A public
//! one keeps its data folder in memory, so what visitors do may not add up:
//!
//! - What a visitor did, and the undoing of it, is in the home's activity
//!   for [`FORGET_AFTER`], long enough to be found there; then its rows go.
//!   What the home did by itself stays, as does all that the story told. The
//!   files keep the room and use it again.
//! - Should the folder grow past [`WORN`] all the same, the demo makes its
//!   home anew at the next quiet moment, and past [`WORN_OUT`] at once: it
//!   marks the folder and starts again as after a restore, and that start
//!   empties the folder and tells the story ([`super::folder`]). Until the
//!   home is there every request is told so ([`super::guard`]).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::time::{MINUTE, now_ms};
use rusqlite::params;
use tokio::time::Instant;

use super::folder;
use crate::core::{Core, lock};
use crate::db::upgrade::free_space;
use crate::db::{Dbs, is_not_current, week_name};

/// How long the activity keeps what a visitor did.
const FORGET_AFTER: i64 = 10 * MINUTE;
/// How often the demo looks at its folder.
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// A folder of this many bytes has its home made anew once nobody has asked
/// for anything for [`QUIET`].
const WORN: u64 = 100_000_000;
/// One of this many has it at once.
const WORN_OUT: u64 = 150_000_000;
const QUIET: Duration = Duration::from_secs(5 * 60);
/// What a folder may grow by whatever it held at the start: the home of a
/// large story is not made again and again.
const LEAST: u64 = 25_000_000;

/// The sizes at which a folder is worn, and worn out, that held `first` at
/// the start. On a file system with little room, as a server's memory has,
/// it is once six and eight tenths of what was `free` are taken: a home
/// whose files cannot grow is no home.
fn limits(first: u64, free: Option<u64>) -> (u64, u64) {
    let worn = WORN.max(first.saturating_add(LEAST));
    let worn_out = WORN_OUT.max(worn.saturating_add(LEAST));
    let free = free.unwrap_or(u64::MAX);
    let within = |tenths: u64| first.saturating_add((free / 10).saturating_mul(tenths));
    (worn.min(within(6)), worn_out.min(within(8)))
}

/// Whether the home is made anew now, for a folder of `size` and visitors
/// who asked for something `quiet` ago.
fn due(size: u64, (worn, worn_out): (u64, u64), quiet: Duration) -> bool {
    size >= worn_out || (size >= worn && quiet >= QUIET)
}

/// Looks every [`LOOK_EVERY`] at the folder, which held `made` bytes at the
/// start, until the home is to be made anew.
pub(super) async fn watch(core: Arc<Core>, made: u64) {
    let Some(demo) = &core.demo else { return };
    let opened = lock(&demo.kept).opened;
    let since = Instant::now();
    let mut look = tokio::time::interval(LOOK_EVERY);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let sizes = limits(made, free_space(&core.cfg.data_dir));
    tracing::info!(
        "the demo's data folder holds {} MB; its home is made anew at {} MB when nobody is there, at {} MB at once",
        made / 1_000_000,
        sizes.0 / 1_000_000,
        sizes.1 / 1_000_000
    );
    loop {
        look.tick().await;
        let until = now_ms() - FORGET_AFTER;
        // A home that does not say when it opened keeps every row.
        if opened > 0
            && until > opened
            && let Err(e) = core.db.call(move |dbs| forget(dbs, opened, until)).await
        {
            tracing::warn!("what the demo's visitors did is still in the activity: {e}");
        }
        let dir = core.cfg.data_dir.clone();
        let Ok(size) = tokio::task::spawn_blocking(move || size_of(&dir)).await else {
            continue;
        };
        let quiet = lock(&demo.asked).unwrap_or(since).elapsed();
        if !due(size, sizes, quiet) {
            continue;
        }
        tracing::info!(
            "the demo's data folder holds {} MB: HomeSM starts again and makes its home anew",
            size / 1_000_000
        );
        match folder::mark(&core, folder::ANEW).await {
            Ok(()) => return core.request_restart(),
            Err(e) => tracing::warn!("the demo's home cannot be made anew: {e}"),
        }
    }
}

/// Deletes from the activity what visitors did between two moments: every
/// row told by a person or a scene. In a demo that has opened nobody else
/// acts; a scene a rule applies is told by the rule, and the one that runs by
/// itself puts the home back after them.
fn forget(dbs: &mut Dbs, from: i64, until: i64) -> Result<usize, String> {
    let weeks = week_name(from)..=week_name(until);
    let mut gone = 0;
    for week in dbs.week_names().into_iter().filter(|w| weeks.contains(w)) {
        let conn = match dbs.history_named(&week) {
            Ok(c) => c,
            Err(e) if is_not_current(&e) => continue,
            Err(e) => return Err(e),
        };
        // An id is the row's moment with three digits more (history.rs).
        gone += conn
            .execute(
                "DELETE FROM activity WHERE id >= ?1 AND id < ?2 AND cause_by IN ('person', 'scene')",
                params![from * 1000, until * 1000],
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(gone)
}

/// The bytes in a folder's files. One that goes meanwhile counts nothing.
pub(super) fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size_of(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests;
