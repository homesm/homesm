//! The record of each home's mode (A48; architecture.md, "Storage"): a row
//! per change in `state.db` (`mode_change`: the home, the moment, the new
//! mode), written when the mode changes and kept 400 days (a month's usual
//! reads 6 weeks before its start). The hourly purge deletes the older rows
//! but each home's newest of them, which says the mode at the start of the
//! 400 days; a home with no row yet gets one from its mode's own start when
//! the core starts, so a holiday under way when the record began counts. It
//! answers which share of a span a home spent in Holiday or Away (the
//! energy's usual leaves such days out); a moment before a home's first row
//! is not known and counts as neither.

use homesm_base::time::DAY;
use homesm_rules::HomeMode;
use rusqlite::params;

use crate::core::Core;
use crate::db::Dbs;

/// How long the changes are kept.
pub const KEEP: i64 = 400 * DAY;

/// A change: its moment and the mode the home took.
pub type Change = (i64, HomeMode);

/// Records that `home`'s mode became `mode` at `at`, after the writes
/// before it.
pub(crate) fn write(core: &Core, home: &str, at: i64, mode: HomeMode) {
    let home = home.to_owned();
    core.db.post(move |dbs| {
        if let Err(e) = dbs.state.execute(
            "INSERT OR REPLACE INTO mode_change (home, at, mode) VALUES (?1, ?2, ?3)",
            params![home, at, mode.as_str()],
        ) {
            tracing::warn!("presence: the home's mode change was not recorded: {e}");
        }
    });
}

/// A row for each home with a mode and no row yet: its mode since its
/// mode's own start, as read at start.
pub(crate) fn seed(dbs: &mut Dbs, houses: &[(String, super::HouseState)]) -> Result<(), String> {
    for (home, house) in houses {
        let Some(st) = &house.mode else { continue };
        dbs.state
            .execute(
                "INSERT INTO mode_change (home, at, mode) SELECT ?1, ?2, ?3
                   WHERE NOT EXISTS (SELECT 1 FROM mode_change WHERE home = ?1)",
                params![home, st.since, st.mode.as_str()],
            )
            .map_err(|e| format!("state.db: {e}"))?;
    }
    Ok(())
}

/// Deletes the changes more than [`KEEP`] before `now`, but each home's
/// newest of them; answers how many went.
pub fn purge(dbs: &mut Dbs, now: i64) -> Result<usize, String> {
    dbs.state
        .execute(
            "DELETE FROM mode_change WHERE at < ?1 AND at < (
               SELECT max(m.at) FROM mode_change m WHERE m.home = mode_change.home AND m.at < ?1)",
            params![now - KEEP],
        )
        .map_err(|e| format!("state.db: {e}"))
}

/// Deletes a home's changes (the home moved away).
pub fn remove_home(dbs: &mut Dbs, home: &str) -> Result<(), String> {
    dbs.state
        .execute("DELETE FROM mode_change WHERE home = ?1", params![home])
        .map(|_| ())
        .map_err(|e| format!("state.db: {e}"))
}

/// The changes of `home` that tell its mode from `from` to `to`: its newest
/// at or before `from`, then those after it and before `to`, oldest first.
pub fn read(dbs: &Dbs, home: &str, from: i64, to: i64) -> Result<Vec<Change>, String> {
    let e = |e: rusqlite::Error| format!("state.db: {e}");
    let mut st = dbs
        .state
        .prepare_cached(
            "SELECT at, mode FROM (SELECT at, mode FROM mode_change WHERE home = ?1 AND at <= ?2
                                   ORDER BY at DESC LIMIT 1)
             UNION ALL
             SELECT at, mode FROM mode_change WHERE home = ?1 AND at > ?2 AND at < ?3
             ORDER BY at",
        )
        .map_err(e)?;
    let rows = st
        .query_map(params![home, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(e)?;
    let mut out = Vec::new();
    for r in rows {
        let (at, mode) = r.map_err(e)?;
        if let Some(m) = HomeMode::parse(&mode) {
            out.push((at, m));
        }
    }
    Ok(out)
}

/// The share of `from` to `to` that `changes` (oldest first) put in
/// Holiday or Away: each mode holds from its change to the next; before the
/// first change the mode is not known and counts as neither. 0 for a span
/// of no time.
pub fn away_share(changes: &[Change], from: i64, to: i64) -> f64 {
    if to <= from {
        return 0.0;
    }
    let mut away = 0;
    for (i, (at, mode)) in changes.iter().enumerate() {
        let end = changes.get(i + 1).map_or(to, |n| n.0).min(to);
        let start = (*at).max(from);
        if matches!(mode, HomeMode::Holiday | HomeMode::Away) && end > start {
            away += end - start;
        }
    }
    away as f64 / (to - from) as f64
}
