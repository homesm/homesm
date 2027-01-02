//! A clock that ran ahead and was put right (clock.rs, architecture.md, "A
//! clock that ran ahead" in "Totals"): the statistics it stored after now
//! go, and each total goes on from its newest row before, as after a
//! restart. What a meter counted meanwhile is the step to its next reading.

use std::collections::HashSet;

use rusqlite::params;

use super::{History, OnTime, Seeds, StatKind, read_seeds_at};
use crate::db::{Dbs, FIVE_BUCKET, HOUR_BUCKET};
use homesm_base::time::HOUR;

/// Removes the statistics after `now` from the files, with the days' energy
/// made from them, and points each of the `totals` that had one at its
/// newest row before, which it answers. On the database thread, in one
/// transaction.
pub(crate) fn take_back(dbs: &mut Dbs, totals: &[i64], now: i64) -> Result<Seeds, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let tx = dbs.stats.unchecked_transaction().map_err(e)?;
    for (table, col, len) in [("stat_5min", "q", FIVE_BUCKET), ("stat_hour", "d", HOUR_BUCKET)] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE {col} >= ?1 AND start > ?2"),
            params![now / len, now],
        )
        .map_err(e)?;
    }
    // The hour that runs is no longer on than it has run. Hours of time on
    // are the rows with a sum alone.
    let hour = now - now.rem_euclid(HOUR);
    tx.execute(
        "UPDATE stat_hour SET sum = ?3 WHERE d = ?1 AND start = ?2 AND sum > ?3 AND last IS NULL AND n IS NULL",
        params![hour / HOUR_BUCKET, hour, (now - hour) as f64 / HOUR as f64],
    )
    .map_err(e)?;
    crate::energy::days::delete_after(&tx, now).map_err(e)?;
    let seeds = read_seeds_at(&tx, totals, now)?;
    for v in totals {
        let newest = |hourly: bool| {
            let of = seeds
                .rows
                .iter()
                .filter(|(h, r)| *h == hourly && r.value_id == *v);
            of.map(|(_, r)| r.start).max()
        };
        tx.prepare_cached(
            "UPDATE stat_run SET run = CASE WHEN start = ?2 THEN run END, start = ?2, h_start = ?3
             WHERE value_id = ?1 AND (start > ?4 OR h_start > ?4)",
        )
        .and_then(|mut st| st.execute(params![v, newest(false), newest(true), now]))
        .map_err(e)?;
    }
    tx.commit().map_err(e)?;
    Ok(seeds)
}

impl History {
    /// What memory holds after `now` goes as the files' rows did; the clock
    /// had run `back` ahead. No write runs meanwhile.
    pub(crate) fn put_right(&mut self, mut seeds: Seeds, now: i64, back: i64) {
        self.finished.retain(|(_, r)| r.start <= now);
        self.runs.retain(|r| r.start <= now);
        // A period of a measurement goes alone; a total's two go together,
        // as they go on from the same reading.
        let mut totals = HashSet::new();
        for map in [&mut self.five, &mut self.hour] {
            map.retain(|v, (kind, a)| {
                if a.start <= now {
                    return true;
                }
                if !matches!(kind, StatKind::Measurement) {
                    totals.insert(*v);
                }
                false
            });
        }
        totals.extend(
            self.seeds
                .iter()
                .filter(|(_, s)| s.row.start > now)
                .map(|(k, _)| k.0),
        );
        for map in [&mut self.five, &mut self.hour] {
            map.retain(|v, _| !totals.contains(v));
        }
        self.seeds.retain(|(v, _), _| !totals.contains(v));
        seeds.rows.retain(|(_, r)| totals.contains(&r.value_id));
        seeds.runs.retain(|r| totals.contains(&r.value_id));
        self.seed(seeds);
        // Of those read at the start too: their rows after now were passed
        // over then.
        for s in self.seeds.values_mut() {
            s.more = back;
        }
        // Time on is counted from now on; what was counted after it is gone.
        self.on_rows.retain(|r| r.start <= now);
        for t in self.on_times.values_mut().filter(|t| t.at > now) {
            *t = OnTime {
                on: t.on,
                level: t.level,
                has_level: t.has_level,
                ..OnTime::new(now)
            };
        }
        // A value's next reading is stored, whatever was stored last.
        self.last_stored.retain(|_, (t, _)| *t <= now);
        self.held.retain(|_, (t, _)| *t <= now);
        // Kept answers of hours and days after now.
        self.closed = Default::default();
        self.usual_days = Default::default();
    }
}
