//! The readers answer on files upgraded at start exactly what the older program's
//! readers answered on the same files before: a fixture of three weeks in
//! the old layouts, with readings later than the model's report time, a
//! value silent for a whole week's file and ranges with nothing in them,
//! is read by the older program's statements on a copy of it and by this program's
//! on another copy upgraded. Compared: ranges, the reading and the change
//! before a moment (from the model's report time and without one), a
//! device's activity and all of it, `read_stats` hourly and 5-minute,
//! energy's hours, replay's readers, the rules' and helpers' direct
//! readers, the package (as a set of lines), the CSV (as a set, and in
//! time order) and a flat's move-out.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use homesm_base::time::{DAY, HOUR, MINUTE};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use super::tests::{OLD_STATS, OLD_WEEK};
use super::{Layout, run};
use crate::db::{Dbs, SAMPLE_BUCKET, open_read, week_buckets, week_name, week_of_file};
use crate::history::{self, ActivityFilter, StatRow};
use crate::replay::{self, Kept};

/// The fixture's moment, a Wednesday: its weeks are this one and the two
/// before it.
fn t0() -> i64 {
    homesm_base::time::parse_rfc3339("2026-11-04T10:17:00Z").unwrap()
}

/// The upgrade's moment, and the readers'.
fn now() -> i64 {
    t0() + HOUR
}

/// The flat that moves out: its values, its device, the home whose
/// commands to a shared device it sent. The other values and devices are
/// the first home's.
const FLAT: &str = "p_flat";
const FLAT_VALUES: [i64; 4] = [1, 3, 7, 9];
const HOME_VALUES: [i64; 6] = [2, 4, 5, 6, 8, 10];
const NUMBERS: [i64; 3] = [1, 2, 5];
const STATES: [i64; 3] = [3, 4, 6];

fn hour_of(t: i64) -> i64 {
    t - t.rem_euclid(HOUR)
}

/// The first and last moment of the weeks of the fixture, oldest first.
fn weeks() -> [(i64, i64); 3] {
    [t0() - 14 * DAY, t0() - 7 * DAY, t0()]
        .map(|t| week_of_file(Path::new(&format!("{}.db", week_name(t)))).unwrap())
}

/// Readings: (value, time, reading). 1 every 7 minutes, silent for the whole
/// middle week, with a reading at the last moment of the first week, one at
/// the first moment of the last, and an empty one; 2 every minute; 5 every
/// 3 minutes.
fn readings() -> Vec<(i64, i64, Option<f64>)> {
    let [w1, w2, w3] = weeks();
    let mut out = Vec::new();
    let mut t = w1.0;
    while t <= t0() {
        if t < w2.0 || t > w2.1 {
            out.push((1, t + 13_000, Some((t / MINUTE % 97) as f64 / 4.0)));
        }
        t += 7 * MINUTE;
    }
    out.push((1, w1.1, Some(55.5)));
    out.push((1, w3.0, Some(66.0)));
    out.push((1, w1.0 + 3 * HOUR + MINUTE, None));
    for (v, every) in [(2, MINUTE), (5, 3 * MINUTE)] {
        let mut t = w1.0;
        while t <= t0() {
            out.push((v, t, Some((t / every % 50) as f64 + 0.5)));
            t += every;
        }
    }
    out
}

/// State changes: (value, time, state). 3 every 45 minutes in the first week
/// alone; 4 every 13 minutes; 6 every hour.
fn changes() -> Vec<(i64, i64, i64)> {
    let [w1, _, _] = weeks();
    let mut out = Vec::new();
    for (v, every, to) in [(3, 45 * MINUTE, w1.1), (4, 13 * MINUTE, t0()), (6, HOUR, t0())] {
        let mut t = w1.0 + 7_000;
        let mut k = 0;
        while t <= to {
            out.push((v, t, k % 3));
            t += every;
            k += 1;
        }
    }
    out
}

/// The model's report time of each value: the newest reading's or change's,
/// and for 2 forty minutes before it, as a late reading leaves it.
fn known() -> HashMap<i64, i64> {
    let mut out: HashMap<i64, i64> = HashMap::new();
    for (v, t) in readings()
        .iter()
        .map(|r| (r.0, r.1))
        .chain(changes().iter().map(|c| (c.0, c.1)))
    {
        let e = out.entry(v).or_insert(t);
        *e = (*e).max(t);
    }
    if let Some(t) = out.get_mut(&2) {
        *t -= 40 * MINUTE;
    }
    out
}

/// The fixture, in the old layouts: three weeks' files of format 2 and a
/// `stats.db` keyed by value first.
fn old_folder(dir: &Path) {
    std::fs::create_dir_all(dir.join("history")).unwrap();
    let files: HashMap<String, Connection> = weeks()
        .iter()
        .map(|(start, _)| {
            let name = week_name(*start);
            let c = Connection::open(dir.join("history").join(format!("{name}.db"))).unwrap();
            c.execute_batch(OLD_WEEK).unwrap();
            c.execute_batch("BEGIN").unwrap();
            (name, c)
        })
        .collect();
    let file = |t: i64| &files[&week_name(t)];
    for (v, t, x) in readings() {
        file(t)
            .execute(
                "INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, ?3)",
                params![v, t, x],
            )
            .unwrap();
    }
    for (v, t, s) in changes() {
        file(t)
            .execute(
                "INSERT INTO state_change (value_id, t, state, activity) VALUES (?1, ?2, ?3, ?4)",
                params![v, t, s, t * 1000],
            )
            .unwrap();
    }
    // Activity every 4 minutes: the first home's device, the flat's, the
    // flat's commands to a shared device, and entries of no home (the first
    // home's).
    let [w1, _, _] = weeks();
    let mut i = 0;
    let mut t = w1.0 + 2_000;
    while t <= t0() {
        let (what, device, home, data) = match i % 4 {
            0 => ("change", "d_a", Some("p_home"), None),
            1 => ("change", "d_b", Some(FLAT), None),
            2 => ("command", "d_s", Some("p_home"), Some(r#"{"asked_in":"p_flat"}"#)),
            _ => ("change", "d_a", None, Some(r#"{"x":1}"#)),
        };
        file(t)
            .execute(
                "INSERT INTO activity (id, t, what, device, part, capability, value, data, outcome, text, home)
                 VALUES (?1, ?2, ?3, ?4, 'main', 'onoff', 'on', ?5, 'confirmed', 'on', ?6)",
                params![t * 1000 + i % 1000, t, what, device, data, home],
            )
            .unwrap();
        i += 1;
        t += 4 * MINUTE + (i % 7) * 1000;
    }
    for c in files.values() {
        c.execute_batch("COMMIT").unwrap();
    }
    drop(files);
    let c = Connection::open(dir.join("stats.db")).unwrap();
    c.execute_batch(OLD_STATS).unwrap();
    c.execute_batch("BEGIN").unwrap();
    let measured = |table: &str, v: i64, start: i64, k: i64| {
        c.execute(
            &format!(
                "INSERT INTO {table} (value_id, start, mean, min, max, last, n) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 12)"
            ),
            params![
                v,
                start,
                20.0 + (k % 10) as f64,
                19.0,
                31.0,
                21.0 + v as f64
            ],
        )
        .unwrap();
    };
    let total = |table: &str, v: i64, start: i64, k: i64| {
        c.execute(
            &format!(
                "INSERT INTO {table} (value_id, start, sum, last, n, flags, high) VALUES (?1, ?2, ?3, ?4, 6, ?5, ?6)"
            ),
            params![
                v,
                start,
                0.5 + (k % 5) as f64,
                1_000.0 + k as f64,
                if k % 9 == 0 { 2 } else { 0 },
                (k % 13 == 0).then_some(5_000.0)
            ],
        )
        .unwrap();
    };
    for k in 0..40 * 24 {
        let start = hour_of(t0()) - (k + 1) * HOUR;
        for v in NUMBERS {
            measured("stat_hour", v, start, k);
        }
        // 7 has a gap of five days, 9 rows only from 30 to 35 days back.
        if !(15 * 24..20 * 24).contains(&k) {
            total("stat_hour", 7, start, k);
        }
        total("stat_hour", 8, start, k);
        total("stat_hour", 10, start, k);
        if (30 * 24..35 * 24).contains(&k) {
            total("stat_hour", 9, start, k);
        }
    }
    let mut newest = HashMap::new();
    for k in 0..9 * 288 {
        let start = hour_of(t0()) - (k + 1) * 5 * MINUTE;
        for v in [1, 2] {
            measured("stat_5min", v, start, k);
        }
        for v in [7, 8, 10] {
            total("stat_5min", v, start, k);
            newest.entry(v).or_insert(start);
        }
    }
    for v in [7, 8, 9, 10] {
        let start = newest.get(&v).copied().unwrap_or(hour_of(t0()) - 30 * DAY);
        c.execute(
            "INSERT INTO stat_run (value_id, start, run) VALUES (?1, ?2, ?3)",
            params![v, start, format!(r#"{{"seen":{},"at":{start}}}"#, start + MINUTE)],
        )
        .unwrap();
    }
    c.execute_batch("COMMIT").unwrap();
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.join("history")).unwrap();
    for sub in ["", "history"] {
        for e in std::fs::read_dir(from.join(sub)).unwrap().flatten() {
            if e.file_type().unwrap().is_file() {
                std::fs::copy(e.path(), to.join(sub).join(e.file_name())).unwrap();
            }
        }
    }
}

/// The files of a folder as the writer holds them, with no other file.
fn dbs(dir: &Path) -> Dbs {
    let mem = || Connection::open_in_memory().unwrap();
    Dbs {
        dir: dir.to_owned(),
        home: mem(),
        secrets: mem(),
        state: mem(),
        stats: Connection::open(dir.join("stats.db")).unwrap(),
        history: HashMap::new(),
        chat: HashMap::new(),
        chat_open: Arc::new(AtomicUsize::new(0)),
        unremoved: Default::default(),
    }
}

/// Every row of a query, as text.
fn rows(c: &Connection, sql: &str) -> Vec<String> {
    let mut st = c.prepare(sql).unwrap();
    let n = st.column_count();
    st.query_map([], |r| {
        (0..n)
            .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|x| format!("{x:?}")))
            .collect::<rusqlite::Result<Vec<_>>>()
            .map(|x| x.join(","))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// What a folder holds, in the old layout's columns, table by table.
fn contents(dir: &Path) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for w in weeks() {
        let name = week_name(w.0);
        let c = open_read(&dir.join("history").join(format!("{name}.db"))).unwrap();
        for (table, sql) in [
            ("sample", "SELECT value_id, t, v FROM sample ORDER BY value_id, t"),
            (
                "state_change",
                "SELECT value_id, t, state, activity FROM state_change ORDER BY value_id, t",
            ),
            (
                "activity",
                "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home
                 FROM activity ORDER BY id",
            ),
        ] {
            out.push((format!("{name} {table}"), rows(&c, sql)));
        }
    }
    let c = open_read(&dir.join("stats.db")).unwrap();
    for table in ["stat_hour", "stat_5min"] {
        out.push((
            table.to_owned(),
            rows(
                &c,
                &format!(
                    "SELECT value_id, start, mean, min, max, sum, last, n, flags, high FROM {table} ORDER BY value_id, start"
                ),
            ),
        ));
    }
    out.push((
        "stat_run".into(),
        rows(&c, "SELECT value_id FROM stat_run ORDER BY value_id"),
    ));
    out
}

/// The older program's readers, statement for statement, on files keyed by value
/// first (8aa62abd: history.rs, replay.rs, moving/package.rs,
/// building/moves.rs).
mod wave36 {
    use super::*;

    const STAT_COLUMNS: &str = "start, mean, min, max, sum, last, n, flags, high";

    fn stat_row(value_id: i64, r: &rusqlite::Row) -> rusqlite::Result<StatRow> {
        Ok(StatRow {
            value_id,
            start: r.get(0)?,
            mean: r.get(1)?,
            min: r.get(2)?,
            max: r.get(3)?,
            sum: r.get(4)?,
            last: r.get(5)?,
            n: r.get(6)?,
            flags: r.get::<_, Option<u32>>(7)?.unwrap_or(0),
            high: r.get(8)?,
        })
    }

    pub fn read_numbers(dbs: &Dbs, v: i64, from: i64, to: i64, limit: usize) -> Vec<(i64, Option<f64>)> {
        let mut out = Vec::new();
        for path in dbs.history_files(from, to) {
            let c = open_read(&path).unwrap();
            let mut st = c
                .prepare(
                    "SELECT t, v FROM sample WHERE value_id = ?1 AND t >= ?2 AND t <= ?3 ORDER BY t LIMIT ?4",
                )
                .unwrap();
            out.extend(
                st.query_map(params![v, from, to, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .flatten(),
            );
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
        }
        out
    }

    pub fn read_states(dbs: &Dbs, v: i64, from: i64, to: i64, limit: usize) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        for path in dbs.history_files(from, to) {
            let c = open_read(&path).unwrap();
            let mut st = c
                .prepare(
                    "SELECT t, state FROM state_change WHERE value_id = ?1 AND t >= ?2 AND t <= ?3 ORDER BY t LIMIT ?4",
                )
                .unwrap();
            out.extend(
                st.query_map(params![v, from, to, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .flatten(),
            );
        }
        out.truncate(limit);
        out
    }

    /// `read_number_before` and `read_state_before`.
    pub fn before<T: rusqlite::types::FromSql>(
        dbs: &Dbs,
        table: &str,
        col: &str,
        v: i64,
        t: i64,
    ) -> Option<(i64, T)> {
        let mut files = dbs.history_files(t - 14 * DAY, t);
        files.reverse();
        files.iter().find_map(|path| {
            open_read(path)
                .unwrap()
                .query_row(
                    &format!(
                        "SELECT t, {col} FROM {table} WHERE value_id = ?1 AND t < ?2 ORDER BY t DESC LIMIT 1"
                    ),
                    params![v, t],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()
        })
    }

    pub fn read_numbers_direct(
        dir: &Path,
        v: i64,
        from: i64,
        to: i64,
        limit: usize,
    ) -> Vec<(i64, Option<f64>)> {
        let mut out = Vec::new();
        let mut t = from - 7 * DAY;
        let mut seen = Vec::new();
        while t <= to + 7 * DAY {
            let name = week_name(t);
            t += DAY;
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let path = dir.join("history").join(format!("{name}.db"));
            if !path.exists() {
                continue;
            }
            let c = open_read(&path).unwrap();
            let mut st = c
                .prepare(
                    "SELECT t, v FROM sample WHERE value_id = ?1 AND t >= ?2 AND t <= ?3 ORDER BY t LIMIT ?4",
                )
                .unwrap();
            out.extend(
                st.query_map(params![v, from, to, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .flatten(),
            );
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
        }
        out
    }

    pub fn read_states_direct(dir: &Path, v: i64, from: i64, to: i64, limit: usize) -> history::StatesRead {
        let mut files: Vec<PathBuf> = Vec::new();
        let mut t = from - 14 * DAY - 7 * DAY;
        while t <= to + 7 * DAY {
            let path = dir.join("history").join(format!("{}.db", week_name(t)));
            t += DAY;
            if !files.contains(&path) && path.exists() {
                files.push(path);
            }
        }
        let mut before: Option<(i64, i64)> = None;
        let mut out = Vec::new();
        for path in &files {
            let c = open_read(path).unwrap();
            if let Ok(x) = c.query_row(
                "SELECT t, state FROM state_change WHERE value_id = ?1 AND t < ?2 ORDER BY t DESC LIMIT 1",
                params![v, from],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            ) && before.is_none_or(|b| x.0 > b.0)
            {
                before = Some(x);
            }
            if out.len() >= limit {
                continue;
            }
            let mut st = c
                .prepare(
                    "SELECT t, state FROM state_change WHERE value_id = ?1 AND t >= ?2 AND t <= ?3 ORDER BY t LIMIT ?4",
                )
                .unwrap();
            out.extend(
                st.query_map(params![v, from, to, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .flatten(),
            );
        }
        out.sort_by_key(|x: &(i64, i64)| x.0);
        out.truncate(limit);
        (before, out)
    }

    pub fn read_activity(
        dbs: &Dbs,
        filter: &ActivityFilter,
        before: i64,
        limit: usize,
        now: i64,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut files = dbs.history_files(now - 400 * DAY, now);
        files.reverse();
        for path in files {
            let c = open_read(&path).unwrap();
            let mut sql = String::from(
                "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home FROM activity WHERE id < ?1",
            );
            let mut args: Vec<rusqlite::types::Value> = vec![before.into()];
            if let Some(d) = &filter.device {
                sql.push_str(" AND device = ?2");
                args.push(d.clone().into());
            }
            sql.push_str(" ORDER BY id DESC LIMIT 2000");
            let mut st = c.prepare(&sql).unwrap();
            let rows = st
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok(history::ActivityRow {
                        id: r.get(0)?,
                        t: r.get(1)?,
                        what: r.get(2)?,
                        device: r.get(3)?,
                        part: r.get(4)?,
                        capability: r.get(5)?,
                        value: r.get(6)?,
                        data: r.get(7)?,
                        outcome: r.get(8)?,
                        cause_by: r.get(9)?,
                        cause_id: r.get(10)?,
                        parent: r.get(11)?,
                        text: r.get(12)?,
                        home: r.get(13)?,
                    })
                })
                .unwrap();
            for r in rows.flatten() {
                if filter.matches(&r) {
                    out.push(format!("{r:?}"));
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        out
    }

    fn stats_rows(dbs: &Dbs, table: &str, v: i64, from: i64, to: i64, limit: usize) -> Vec<StatRow> {
        let mut st = dbs
            .stats
            .prepare(&format!(
                "SELECT {STAT_COLUMNS} FROM {table} WHERE value_id = ?1 AND start >= ?2 AND start <= ?3 ORDER BY start LIMIT ?4"
            ))
            .unwrap();
        st.query_map(params![v, from, to, limit as i64], |r| stat_row(v, r))
            .unwrap()
            .flatten()
            .collect()
    }

    pub fn read_stats(
        dbs: &Dbs,
        v: i64,
        (from, to): (i64, i64),
        hour: bool,
        limit: usize,
        now: i64,
    ) -> (Vec<StatRow>, Option<i64>) {
        if hour {
            return (stats_rows(dbs, "stat_hour", v, from, to, limit), None);
        }
        let kept = history::five_min_kept_from(now);
        if from >= kept {
            return (stats_rows(dbs, "stat_5min", v, from, to, limit), None);
        }
        let mut rows = stats_rows(dbs, "stat_hour", v, from, to.min(kept - 1), limit);
        if to >= kept && rows.len() < limit {
            let more = stats_rows(dbs, "stat_5min", v, kept, to, limit - rows.len());
            rows.extend(more);
        }
        (rows, Some(kept))
    }

    /// `GET /energy`'s stored hours: each part's own read.
    pub fn hours(dbs: &Dbs, values: &[i64], from: i64, to: i64) -> HashMap<i64, Vec<StatRow>> {
        values
            .iter()
            .map(|v| {
                (
                    *v,
                    read_stats(dbs, *v, (from, to), true, history::MAX_POINTS, 0).0,
                )
            })
            .collect()
    }

    fn files_for(files: &[(i64, PathBuf)], from: i64, to: i64) -> Vec<PathBuf> {
        files
            .iter()
            .filter(|(start, _)| *start <= to && start + 7 * DAY > from)
            .map(|(_, p)| p.clone())
            .collect()
    }

    fn kept_table(kept: &Kept) -> Option<(&'static str, &'static str)> {
        match kept {
            Kept::Number => Some(("sample", "v")),
            Kept::Bool | Kept::Options(_) => Some(("state_change", "state")),
            Kept::Not => None,
        }
    }

    pub fn read_after(
        files: &[(i64, PathBuf)],
        v: i64,
        kept: &Kept,
        after: i64,
        to: i64,
        limit: usize,
    ) -> Vec<(i64, Option<f64>)> {
        let Some((table, col)) = kept_table(kept) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for path in files_for(files, after, to) {
            let c = open_read(&path).unwrap();
            let mut st = c
                .prepare(&format!(
                    "SELECT t, {col} FROM {table} WHERE value_id = ?1 AND t > ?2 AND t <= ?3 ORDER BY t LIMIT ?4"
                ))
                .unwrap();
            out.extend(
                st.query_map(params![v, after, to, (limit - out.len()) as i64], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
                })
                .unwrap()
                .flatten(),
            );
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    pub fn read_at(files: &[(i64, PathBuf)], v: i64, kept: &Kept, at: i64) -> Option<(i64, Option<f64>)> {
        let (table, col) = kept_table(kept)?;
        files
            .iter()
            .rev()
            .filter(|(s, _)| *s <= at)
            .take(60)
            .find_map(|(_, path)| {
                open_read(path)
                    .unwrap()
                    .query_row(
                        &format!("SELECT t, {col} FROM {table} WHERE value_id = ?1 AND t <= ?2 ORDER BY t DESC LIMIT 1"),
                        params![v, at],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .ok()
            })
    }

    pub fn read_hourly(dir: &Path, v: i64, from: i64, until: i64) -> Vec<(i64, Option<f64>)> {
        let c = open_read(&dir.join("stats.db")).unwrap();
        let mut st = c
            .prepare(
                "SELECT start, mean FROM stat_hour WHERE value_id = ?1 AND start >= ?2 AND start < ?3 AND mean IS NOT NULL ORDER BY start LIMIT 1000",
            )
            .unwrap();
        let start = from - from.rem_euclid(HOUR);
        st.query_map(params![v, start, until], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .flatten()
            .collect()
    }

    fn line(kind: &str, v: Json) -> String {
        let mut o = serde_json::Map::new();
        o.insert(kind.to_owned(), v);
        Json::Object(o).to_string()
    }

    /// The package's history of a home and its devices (a JSON list): its
    /// lines, the activity entries read as its move-out deletes them, as
    /// the package carries them (the older program's package left out its devices'
    /// entries of another home and its commands to devices of another).
    pub fn package(dir: &Path, home: &str, devices: &str, values: &[i64]) -> Vec<String> {
        let mut out = Vec::new();
        let mut weeks: Vec<PathBuf> = std::fs::read_dir(dir.join("history"))
            .unwrap()
            .flatten()
            .map(|x| x.path())
            .filter(|p| p.extension().is_some_and(|x| x == "db"))
            .collect();
        weeks.sort();
        for w in &weeks {
            let c = open_read(w).unwrap();
            for v in values {
                for (table, col, kind) in [("sample", "v", "sample"), ("state_change", "state", "state")] {
                    let mut st = c
                        .prepare(&format!(
                            "SELECT t, {col} FROM {table} WHERE value_id = ?1 AND t > ?2 ORDER BY t LIMIT ?3"
                        ))
                        .unwrap();
                    let rows: Vec<(i64, rusqlite::types::Value)> = st
                        .query_map(params![v, i64::MIN, i64::MAX], |r| Ok((r.get(0)?, r.get(1)?)))
                        .unwrap()
                        .flatten()
                        .collect();
                    for (t, x) in rows {
                        let x = match x {
                            rusqlite::types::Value::Integer(i) => json!(i),
                            rusqlite::types::Value::Real(f) => json!(f),
                            _ => Json::Null,
                        };
                        out.push(line(kind, json!([v, t, x])));
                    }
                }
            }
            let mut st = c
                .prepare(
                    "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text
                     FROM activity WHERE (device IN (SELECT value FROM json_each(?5)) OR home = ?1 OR (home IS NULL AND ?1 = ?2)
                       OR (what = 'command' AND json_extract(data, '$.asked_in') = ?1)) AND id > ?3 ORDER BY id LIMIT ?4",
                )
                .unwrap();
            let rows: Vec<Json> = st
                .query_map(
                    params![home, crate::model::FIRST_HOME, i64::MIN, i64::MAX, devices],
                    |r| {
                        let mut v = json!({ "t": r.get::<_, i64>(1)?, "what": r.get::<_, String>(2)? });
                        for (i, k) in [
                            (3, "device"),
                            (4, "part"),
                            (5, "capability"),
                            (6, "value"),
                            (7, "data"),
                            (8, "outcome"),
                            (9, "cause_by"),
                            (10, "cause_id"),
                            (11, "parent"),
                            (12, "text"),
                        ] {
                            if let Some(x) = r.get::<_, Option<String>>(i)? {
                                v[k] = json!(x);
                            }
                        }
                        Ok(v)
                    },
                )
                .unwrap()
                .flatten()
                .collect();
            out.extend(rows.into_iter().map(|a| line("activity", a)));
        }
        let c = open_read(&dir.join("stats.db")).unwrap();
        for (table, period) in [("stat_hour", "hour"), ("stat_5min", "5min")] {
            for v in values {
                let mut st = c
                    .prepare(&format!(
                        "SELECT start, mean, min, max, sum, last, flags FROM {table} WHERE value_id = ?1 AND start > ?2 ORDER BY start LIMIT ?3"
                    ))
                    .unwrap();
                let rows: Vec<Json> = st
                    .query_map(params![v, i64::MIN, i64::MAX], |r| {
                        let mut line = json!([
                            period,
                            v,
                            r.get::<_, i64>(0)?,
                            r.get::<_, Option<f64>>(1)?,
                            r.get::<_, Option<f64>>(2)?,
                            r.get::<_, Option<f64>>(3)?,
                            r.get::<_, Option<f64>>(4)?,
                            r.get::<_, Option<f64>>(5)?
                        ]);
                        // A row's flags, when it has any, come as a ninth
                        // item, which the older program left out.
                        let flags = r.get::<_, Option<u32>>(6)?.unwrap_or(0);
                        if flags != 0
                            && let Some(l) = line.as_array_mut()
                        {
                            l.push(json!(flags));
                        }
                        Ok(line)
                    })
                    .unwrap()
                    .flatten()
                    .collect();
                out.extend(rows.into_iter().map(|r| line("stat", r)));
            }
        }
        out
    }

    /// The CSV's readings from `from`: (time, value, reading).
    pub fn csv(dbs: &Dbs, from: i64, now: i64, values: &[i64]) -> Vec<(i64, i64, String)> {
        let mut out = Vec::new();
        for path in dbs.history_files(from, now) {
            let c = open_read(&path).unwrap();
            for v in values {
                let mut rows: Vec<(i64, String)> = c
                    .prepare("SELECT t, v FROM sample WHERE value_id = ?1 AND t > ?2 ORDER BY t")
                    .unwrap()
                    .query_map(params![v, from - 1], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
                    })
                    .unwrap()
                    .flatten()
                    .map(|(t, x)| (t, x.map(|x| x.to_string()).unwrap_or_default()))
                    .collect();
                if rows.is_empty() {
                    rows = c
                        .prepare(
                            "SELECT t, state FROM state_change WHERE value_id = ?1 AND t > ?2 ORDER BY t",
                        )
                        .unwrap()
                        .query_map(params![v, from - 1], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                        })
                        .unwrap()
                        .flatten()
                        .map(|(t, x)| (t, x.to_string()))
                        .collect();
                }
                out.extend(rows.into_iter().map(|(t, r)| (t, *v, r)));
            }
        }
        out
    }

    /// A flat's move-out: its history deleted value by value from every
    /// week's file, its activity, then its statistics value by value.
    pub fn move_out(dbs: &Dbs, home: &str, devices: &[&str], values: &[i64]) -> usize {
        let mut n = 0;
        for w in dbs.week_names() {
            let c = Connection::open(dbs.dir.join("history").join(format!("{w}.db"))).unwrap();
            for v in values {
                n += c
                    .execute("DELETE FROM sample WHERE value_id = ?1", params![v])
                    .unwrap();
                n += c
                    .execute("DELETE FROM state_change WHERE value_id = ?1", params![v])
                    .unwrap();
            }
            for d in devices {
                n += c
                    .execute("DELETE FROM activity WHERE device = ?1", params![d])
                    .unwrap();
            }
            n += c
                .execute(
                    "DELETE FROM activity WHERE home = ?1 OR (home IS NULL AND ?1 = ?2)
                       OR (what = 'command' AND data LIKE '%\"asked_in\"%' AND json_extract(data, '$.asked_in') = ?1)",
                    params![home, crate::model::FIRST_HOME],
                )
                .unwrap();
        }
        for v in values {
            for table in ["stat_5min", "stat_hour", "stat_run"] {
                n += dbs
                    .stats
                    .execute(&format!("DELETE FROM {table} WHERE value_id = ?1"), params![v])
                    .unwrap();
            }
        }
        n
    }
}

/// How the exports read the fixture's `values` from history, of the
/// installation's `all`: each sought in every table, or whole buckets when
/// they are at least half of `all`.
fn exported(values: &[i64], all: usize) -> history::Exported {
    history::Exported::lists(values.iter().copied().collect(), all)
}

/// The CSV's readings from `from` as this program reads them, file by file.
fn csv_now(dbs: &Dbs, from: i64, now: i64, mine: &history::Exported) -> Vec<(i64, i64, String)> {
    let mut out = Vec::new();
    for path in dbs.history_files(from, now) {
        let Some(span) = week_buckets(&path, from, i64::MAX, SAMPLE_BUCKET) else {
            continue;
        };
        let c = crate::db::open_week_read(&path).unwrap().unwrap();
        let mut next = Some(span.0);
        while let Some(b) = next {
            let (rows, after) = crate::building::moves::csv_rows(&c, (b, span.1), from, mine).unwrap();
            out.extend(rows.into_iter().map(|(t, v, r)| (t, v, r.text())));
            next = after;
        }
    }
    out
}

/// A flat's move-out as this program deletes it, a call of the writer a
/// chunk: a day of each week's file and its rows outside the week, 30 days
/// of each statistics table, its totals' pointers.
fn move_out_now(dbs: &mut Dbs, home: &str, devices: &[&str], values: &[i64]) -> usize {
    let (vals, devs) = (json!(values).to_string(), json!(devices).to_string());
    let mut n = 0;
    for w in dbs.week_names() {
        for day in history::days_of_week(&w) {
            let c = dbs.history_named(&w).unwrap();
            n += history::delete_day(c, day, home, &vals, &devs).unwrap();
        }
        let week = week_of_file(Path::new(&format!("{w}.db"))).unwrap();
        n += history::delete_outside(dbs.history_named(&w).unwrap(), week, home, &vals, &devs).unwrap();
    }
    for table in ["stat_5min", "stat_hour"] {
        let span = history::stat_span(&dbs.stats, table).unwrap();
        for chunk in span.map(|s| history::stat_chunks(table, s)).unwrap_or_default() {
            n += history::delete_stats(&dbs.stats, table, chunk, &vals).unwrap();
        }
    }
    n + dbs
        .stats
        .execute(history::DELETE_RUNS_SQL, params![vals])
        .unwrap()
}

fn sorted<T: Ord>(mut v: Vec<T>) -> Vec<T> {
    v.sort();
    v
}

/// Same answers before and after the upgrade.
#[test]
fn every_reader_answers_after_the_upgrade_what_it_answered_before() {
    let root = std::env::temp_dir().join(format!("homesm-answers-{}", homesm_base::ids::random(6)));
    let (old, new) = (root.join("old"), root.join("new"));
    old_folder(&old);
    copy_folder(&old, &new);
    let done = run(&new, Layout::Old, now()).unwrap();
    assert_eq!(done.len(), 4, "stats.db and three weeks: {done:?}");
    assert!(done.iter().all(|d| d.outside == 0), "{done:?}");
    let (a, mut b) = (dbs(&old), dbs(&new));
    assert_eq!(contents(&old), contents(&new), "every row is there");
    let [w1, w2, w3] = weeks();
    let known = known();
    // Answers with something in them, of every kind compared.
    let mut answered = 0usize;

    // Ranges: everything, the silent week, across a week's start, after the
    // last row, one moment, and a limit within a file.
    let ranges = [
        (w1.0 - DAY, t0() + DAY),
        (w2.0 + 3 * HOUR, w2.0 + 2 * DAY),
        (w3.0 - 5 * MINUTE, w3.0 + 5 * MINUTE),
        (w1.1 - 5 * MINUTE, w2.0 + 5 * MINUTE),
        (t0() + HOUR, t0() + 2 * HOUR),
        (w1.0 + 7 * MINUTE + 13_000, w1.0 + 7 * MINUTE + 13_000),
    ];
    for &(from, to) in &ranges {
        for limit in [1, 7, 500, 100_000] {
            for v in NUMBERS {
                let x = wave36::read_numbers(&a, v, from, to, limit);
                answered += usize::from(!x.is_empty());
                assert_eq!(
                    x,
                    history::read_numbers(&b, v, from, to, limit).unwrap(),
                    "{v} {from} {to}"
                );
                assert_eq!(
                    x,
                    history::read_numbers_direct(&new, v, from, to, limit),
                    "direct {v} {from} {to}"
                );
                assert_eq!(x, wave36::read_numbers_direct(&old, v, from, to, limit));
            }
            for v in STATES {
                let x = wave36::read_states(&a, v, from, to, limit);
                answered += usize::from(!x.is_empty());
                assert_eq!(
                    x,
                    history::read_states(&b, v, from, to, limit).unwrap(),
                    "{v} {from} {to}"
                );
                let d = wave36::read_states_direct(&old, v, from, to, limit);
                for k in [None, known.get(&v).copied()] {
                    assert_eq!(
                        d,
                        history::read_states_direct(&new, v, from, to, limit, k),
                        "{v} {from} {to}"
                    );
                }
            }
        }
    }

    // The reading and the change before a moment, from the model's report
    // time and without one: every 7 hours, and at the weeks' edges.
    let mut moments: Vec<i64> = (0..)
        .map(|k| w1.0 - 2 * DAY + k * 7 * HOUR + 11 * MINUTE)
        .take_while(|t| *t < t0() + 2 * DAY)
        .collect();
    moments.extend([w1.1, w1.1 + 1, w2.0, w2.0 + 1, w3.0, w3.0 + 1, t0(), t0() + 1]);
    for &t in &moments {
        for v in NUMBERS {
            let x = wave36::before::<Option<f64>>(&a, "sample", "v", v, t);
            answered += usize::from(x.is_some());
            for k in [None, known.get(&v).copied()] {
                assert_eq!(
                    x,
                    history::read_number_before(&b, v, t, k),
                    "{v} at {t} from {k:?}"
                );
            }
            let files = replay::week_files(&old);
            let r = wave36::read_at(&files, v, &Kept::Number, t);
            for k in [None, known.get(&v).copied()] {
                assert_eq!(
                    r,
                    replay::read_at(&replay::week_files(&new), v, &Kept::Number, t, k),
                    "replay {v} at {t}"
                );
            }
        }
        for v in STATES {
            let x = wave36::before::<i64>(&a, "state_change", "state", v, t);
            answered += usize::from(x.is_some());
            for k in [None, known.get(&v).copied()] {
                assert_eq!(
                    x,
                    history::read_state_before(&b, v, t, k),
                    "{v} at {t} from {k:?}"
                );
            }
            let kept = Kept::Options(vec!["a".into(), "b".into(), "c".into()]);
            let r = wave36::read_at(&replay::week_files(&old), v, &kept, t);
            for k in [None, known.get(&v).copied()] {
                assert_eq!(
                    r,
                    replay::read_at(&replay::week_files(&new), v, &kept, t, k),
                    "replay {v} at {t}"
                );
            }
        }
    }

    // The silent week: the reading before a moment in it is the last of the
    // week before, found from the model's time or not; the state silent
    // since the first week is found from the last week.
    for k in [None, known.get(&1).copied()] {
        assert_eq!(
            history::read_number_before(&b, 1, w2.0 + DAY, k),
            Some((w1.1, Some(55.5)))
        );
    }
    let last3 = changes().iter().filter(|c| c.0 == 3).map(|c| (c.1, c.2)).max();
    assert_eq!(
        history::read_state_before(&b, 3, t0(), known.get(&3).copied()),
        last3
    );
    assert!(
        history::read_numbers(&b, 1, w2.0 + 3 * HOUR, w2.0 + 2 * DAY, 10)
            .unwrap()
            .is_empty()
    );

    // Replay's readings after a moment.
    for &(from, to) in &ranges {
        for limit in [1, 256] {
            for (v, kept) in [
                (1, Kept::Number),
                (2, Kept::Number),
                (4, Kept::Bool),
                (3, Kept::Bool),
            ] {
                assert_eq!(
                    wave36::read_after(&replay::week_files(&old), v, &kept, from, to, limit),
                    replay::read_after(&replay::week_files(&new), v, &kept, from, to, limit),
                    "replay after {v} {from} {to}"
                );
            }
        }
    }

    // Activity: all of it, a device's, a device with none; from the newest
    // and from entries in the middle of the weeks; more than a file holds
    // in one read.
    let befores = [
        i64::MAX,
        (w2.0 + DAY) * 1000,
        w3.0 * 1000,
        w3.0 * 1000 + 1,
        (t0() - HOUR) * 1000 + 5,
    ];
    for device in [None, Some("d_a"), Some("d_b"), Some("d_none")] {
        let f = ActivityFilter {
            device: device.map(str::to_owned),
            ..ActivityFilter::default()
        };
        for &before in &befores {
            for limit in [5, 500, 3_000] {
                let x = wave36::read_activity(&a, &f, before, limit, now());
                answered += usize::from(!x.is_empty());
                let y: Vec<String> = history::read_activity(&b, &f, before, limit, now())
                    .unwrap()
                    .iter()
                    .map(|r| format!("{r:?}"))
                    .collect();
                assert_eq!(x, y, "{device:?} before {before}, {limit}");
            }
        }
    }

    // Statistics: hourly and 5-minute, one value at a time and energy's
    // hours of every part at once.
    let stat_ranges = [
        (t0() - 41 * DAY, t0()),
        (t0() - 20 * DAY, t0() - 15 * DAY - HOUR),
        (t0() - 12 * DAY, t0()),
        (t0() - 2 * DAY, t0() + DAY),
        (t0() + HOUR, t0() + DAY),
    ];
    for &(from, to) in &stat_ranges {
        for v in [1, 2, 7, 8, 9, 11] {
            for hour in [true, false] {
                for limit in [10, 10_000] {
                    let (rows, hourly_before) = wave36::read_stats(&a, v, (from, to), hour, limit, now());
                    answered += usize::from(!rows.is_empty());
                    let r = history::read_stats_at(&b, v, (from, to), hour, limit, now()).unwrap();
                    assert_eq!(
                        (format!("{rows:?}"), hourly_before),
                        (format!("{:?}", r.rows), r.hourly_before),
                        "{v} {from} {to} {hour}"
                    );
                }
            }
        }
        let parts = [7, 8, 9, 10, 1, 11];
        let x = wave36::hours(&a, &parts, from, to);
        let y = history::read_hours(&b, &parts, from, to, history::MAX_POINTS).unwrap();
        assert_eq!(
            sorted(x.iter().map(|(k, v)| format!("{k} {v:?}")).collect()),
            sorted(y.iter().map(|(k, v)| format!("{k} {v:?}")).collect::<Vec<_>>()),
            "energy {from} {to}"
        );
        for v in [1, 2, 7] {
            assert_eq!(
                wave36::read_hourly(&old, v, from, to),
                replay::read_hourly(&new, v, from, to),
                "replay hourly {v} {from} {to}"
            );
        }
    }

    // Each home just at the half line of the installation's values, and
    // just below it: whole buckets, and each value sought.
    let homes = [
        (FLAT, &FLAT_VALUES[..], 8, true),
        (FLAT, &FLAT_VALUES[..], 9, false),
        ("p_home", &HOME_VALUES[..], 12, true),
        ("p_home", &HOME_VALUES[..], 13, false),
    ];
    for (_, values, all, whole) in homes {
        assert_eq!(exported(values, all).whole, whole, "{values:?} of {all}");
    }
    // The package, as a set of lines, of the flat and of the first home;
    // its readings, changes and statistics of each kind in time order.
    for (home, values, all, _) in homes {
        let devices = if home == FLAT {
            r#"["d_b"]"#
        } else {
            r#"["d_a","d_s"]"#
        };
        let lines = crate::moving::package::history_lines(&new, home, devices, exported(values, all));
        let mut times: HashMap<String, Vec<i64>> = HashMap::new();
        for l in &lines {
            let l: Json = serde_json::from_str(l).unwrap();
            let (kind, at) = if let Some(s) = l.get("sample") {
                ("sample".to_owned(), &s[1])
            } else if let Some(s) = l.get("state") {
                ("state".to_owned(), &s[1])
            } else if let Some(s) = l.get("stat") {
                (format!("stat {}", s[0]), &s[2])
            } else {
                continue;
            };
            times.entry(kind).or_default().push(at.as_i64().unwrap());
        }
        assert_eq!(times.len(), 4, "{:?}", times.keys());
        for (kind, t) in &times {
            assert!(
                t.windows(2).all(|w| w[0] <= w[1]),
                "{home}'s {kind} in time order"
            );
        }
        let x = sorted(wave36::package(&old, home, devices, values));
        let y = sorted(lines);
        assert!(x.len() > 1_000, "{}", x.len());
        assert!(x == y, "the package of {home}: {} lines and {}", x.len(), y.len());
    }

    // The CSV: the same readings, in time order.
    for (from, (_, values, all, _)) in [t0() - 9 * DAY, w2.0 + 5 * MINUTE]
        .into_iter()
        .flat_map(|from| homes.map(|h| (from, h)))
    {
        let x = wave36::csv(&a, from, now(), values);
        let y = csv_now(&b, from, now(), &exported(values, all));
        assert!(y.windows(2).all(|w| w[0].0 <= w[1].0), "in time order");
        assert!(!x.is_empty());
        assert_eq!(
            sorted(x).into_iter().collect::<BTreeSet<_>>(),
            sorted(y).into_iter().collect::<BTreeSet<_>>(),
            "the CSV from {from}"
        );
    }

    // The flat moves out: the same rows are deleted, the same stay.
    let devices = ["d_b"];
    let x = wave36::move_out(&a, FLAT, &devices, &FLAT_VALUES);
    let y = move_out_now(&mut b, FLAT, &devices, &FLAT_VALUES);
    assert!(x > 1_000, "{x}");
    assert_eq!(x, y, "rows deleted");
    drop((a, b));
    assert_eq!(contents(&old), contents(&new), "what stays");
    assert!(answered > 500, "{answered}");
    let _ = std::fs::remove_dir_all(root);
}

/// A call of the writer for the CSV counts each seek of a value in a
/// bucket as a row read: on a week's file with no rows, 900 values sought in
/// both tables (1,800 seeks a bucket) end a call after 12 buckets, where
/// whole buckets (2 seeks each) read the week in one.
#[test]
fn a_call_of_the_csv_counts_its_seeks() {
    let dir = super::tests::temp_dir();
    let mut d = dbs(&dir);
    let week = week_name(now());
    d.history_named(&week).unwrap();
    let path = dir.join("history").join(format!("{week}.db"));
    let span = week_buckets(&path, i64::MIN, i64::MAX, SAMPLE_BUCKET).unwrap();
    let c = crate::db::open_week_read(&path).unwrap().unwrap();
    let values: Vec<i64> = (1..=900).collect();
    let csv = |all: usize| {
        let mine = history::Exported::lists(values.iter().copied().collect(), all);
        crate::building::moves::csv_rows(&c, span, i64::MIN, &mine).unwrap()
    };
    let per_call = crate::building::moves::CSV_ROWS.div_ceil(2 * values.len()) as i64;
    assert_eq!(per_call, 12);
    assert_eq!(csv(1_900), (Vec::new(), Some(span.0 + per_call)), "sought");
    assert_eq!(csv(900), (Vec::new(), None), "whole buckets");
    drop((c, d));
    let _ = std::fs::remove_dir_all(dir);
}

/// A week's file of 900 values, each read every 6 hours, 3 weeks before
/// the fixture's moment: a file the hourly purge deletes. Answers its week,
/// its path and the rows written.
fn old_week(d: &mut Dbs, values: &[i64]) -> (String, PathBuf, usize) {
    let week = week_name(now() - 21 * DAY);
    let (start, end) = week_of_file(Path::new(&format!("{week}.db"))).unwrap();
    let c = d.history_named(&week).unwrap();
    c.execute_batch("BEGIN").unwrap();
    let mut n = 0;
    for v in values {
        let mut t = start + (v * 7_919) % (6 * HOUR);
        while t <= end {
            c.execute(
                &format!("INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, 1.5)"),
                params![v, t],
            )
            .unwrap();
            n += 1;
            t += 6 * HOUR;
        }
    }
    c.execute_batch("COMMIT").unwrap();
    let path = d.dir.join("history").join(format!("{week}.db"));
    (week, path, n)
}

/// What one CSV being sent holds between two calls of the writer: the
/// connection to its week's file, kept with its statements, with a cache of
/// 64 KiB and no lookaside, beside a week's reader opened as the other
/// readers open one (512 KiB, SQLite's lookaside). A week of 900 values
/// read every 6 hours, each value sought, measured before the CSV's last
/// call of the writer. SQLite's own memory in use before and after is shown too;
/// it counts the lookaside, but other tests running beside this one move
/// it, so it is a measurement only when this test runs alone.
#[test]
fn a_csv_in_flight_holds_a_small_cache() {
    let dir = super::tests::temp_dir();
    let mut d = dbs(&dir);
    let values: Vec<i64> = (1..=900).collect();
    let (_, path, _) = old_week(&mut d, &values);
    drop(d);
    let span = week_buckets(&path, i64::MIN, i64::MAX, SAMPLE_BUCKET).unwrap();
    let mine = history::Exported::lists(values.iter().copied().collect(), 1_900);
    let held = |lean: bool| {
        let (before, _) = super::tests::sqlite_memory(false);
        let c = if lean {
            crate::db::open_week_read_lean(&path)
        } else {
            crate::db::open_week_read(&path)
        }
        .unwrap()
        .unwrap();
        let (_, mut next) = crate::building::moves::csv_rows(&c, span, i64::MIN, &mine).unwrap();
        assert!(next.is_some(), "a first call of several");
        // Every call but the last: the connection waits for the next.
        let mut calls = 1;
        while let Some(b) = next {
            let (_, after) = crate::building::moves::csv_rows(&c, (b, span.1), i64::MIN, &mine).unwrap();
            if after.is_none() {
                break;
            }
            (next, calls) = (after, calls + 1);
        }
        let (after, _) = super::tests::sqlite_memory(false);
        let [statements, cache, schema, lookaside] = super::tests::held_by(&c);
        println!(
            "{} after {calls} calls of the writer: statements {statements} B, pages {cache} B, schema {schema} B, {} B in all; lookaside slots used at most {lookaside}; SQLite's memory {} B more",
            if lean {
                "the CSV's kept connection"
            } else {
                "a week's reader"
            },
            statements + cache + schema,
            after - before
        );
        drop(c);
        ([statements, cache, schema], lookaside)
    };
    let (lean, lean_slots) = held(true);
    let (wide, wide_slots) = held(false);
    assert_eq!(lean_slots, 0, "no lookaside");
    assert!(wide_slots > 0, "a reader's keeps SQLite's");
    let kib = (crate::db::CSV_CACHE_KIB * 1024) as i32;
    assert!(lean[1] <= kib + kib / 8, "{lean:?}");
    assert!(wide[1] > 2 * kib, "the reader's cache filled past it: {wide:?}");
    assert!(lean.iter().sum::<i32>() < 128 * 1024, "{lean:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// What one CSV being sent to a reader slower than it holds, all told, for
/// the typical home (450 values: 150 read every minute, 300 every 5
/// minutes), whose call of the writer reads 10 buckets of 2,100 rows: the
/// connection kept to its week's file, the call's rows, the home's values
/// and their fields, and its lines in pieces of 64 KiB, of which two wait
/// to be sent, one waits to go in, and the HTTP server holds those it takes
/// ahead of the reader while it holds less than its buffer, 408 KiB
/// (hyper's `max_buf_size`, which the core leaves as it is): seven.
#[test]
fn a_csv_in_flight_holds_its_connection_a_call_s_rows_and_ten_pieces() {
    use crate::building::moves::{CSV_QUEUE, CsvPieces, CsvReading, csv_rows};
    let dir = super::tests::temp_dir();
    let mut d = dbs(&dir);
    let week = week_name(now() - 21 * DAY);
    let (start, _) = week_of_file(Path::new(&format!("{week}.db"))).unwrap();
    {
        let c = d.history_named(&week).unwrap();
        c.execute_batch("BEGIN").unwrap();
        let mut st = c
            .prepare(&format!(
                "INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, 1234.5)"
            ))
            .unwrap();
        for v in 1..=450i64 {
            let every = if v <= 150 { MINUTE } else { 5 * MINUTE };
            let mut t = start + v * 37;
            while t < start + 2 * HOUR {
                st.execute(params![v, t]).unwrap();
                t += every;
            }
        }
        drop(st);
        c.execute_batch("COMMIT").unwrap();
    }
    let path = d.dir.join("history").join(format!("{week}.db"));
    drop(d);
    let span = week_buckets(&path, i64::MIN, i64::MAX, SAMPLE_BUCKET).unwrap();
    let values: Vec<i64> = (1..=450).collect();
    // A device's id, its name, the part, the capability and the value.
    let fields: HashMap<i64, String> = values
        .iter()
        .map(|v| {
            (
                *v,
                format!("0x00158d0001a2{v:04x},Kitchen plug {v},main,energy_meter,energy"),
            )
        })
        .collect();
    let c = crate::db::open_week_read_lean(&path).unwrap().unwrap();
    let mine = history::Exported::lists(values.iter().copied().collect(), values.len());
    let (rows, next) = csv_rows(&c, span, i64::MIN, &mine).unwrap();
    assert!(next.is_some(), "a first call of several");
    assert!(rows.len() >= crate::building::moves::CSV_ROWS, "{}", rows.len());
    let listed = rows.capacity() * std::mem::size_of::<(i64, i64, CsvReading)>();
    let (mut pieces, mut longest, mut text) = (0, 0, 0);
    for p in CsvPieces::new(&rows, &fields) {
        pieces += 1;
        longest = longest.max(p.capacity());
        text += p.len();
    }
    let [statements, cache, schema, _] = super::tests::held_by(&c);
    let connection = (statements + cache + schema) as usize;
    // A map's room: each slot, and a byte of control for each.
    let slots = |n: usize, size: usize| n.next_power_of_two() * (size + 1);
    let named = slots(fields.capacity(), std::mem::size_of::<(i64, String)>())
        + fields.values().map(String::capacity).sum::<usize>()
        + slots(mine.ids.capacity(), std::mem::size_of::<i64>())
        + mine.sought.0.capacity();
    // hyper takes a piece while what it holds is below its buffer's size.
    const SERVER_BUFFER: usize = 8192 + 4096 * 100;
    let server = (SERVER_BUFFER - 1) / longest + 1;
    let held = connection + listed + named + (CSV_QUEUE + 1 + server) * longest;
    println!(
        "a CSV in flight, the typical home: one call of the writer {} rows, {listed} B listed; {text} B of lines in {pieces} pieces of at most {longest} B; the connection {connection} B; the values and their fields {named} B; {} pieces waiting, {server} of them the server's; {held} B in all",
        rows.len(),
        CSV_QUEUE + 1 + server
    );
    assert_eq!(CSV_QUEUE + 1 + server, 10, "ten pieces");
    assert!(longest <= crate::moving::PIECE + 512, "{longest}");
    assert_eq!(listed, 32 * rows.len(), "32 bytes a line, no room unused");
    assert!(held < 1_600_000, "{held}");
    drop(c);
    let _ = std::fs::remove_dir_all(dir);
}

/// The hourly purge meets a week's file that the CSV holds open, between
/// two of its calls of the writer. On Linux the file, its log and its index
/// go at once, and the CSV reads the file on to its end. On Windows, which
/// deletes no file a reader holds open, the file stays whole with its log
/// and its index, the CSV reads it on, the purge says so once and deletes
/// it at the first purge after the CSV let go of it. Either way the CSV
/// answers every row of the file, and no week is left waiting.
#[test]
fn a_week_the_csv_holds_open_when_the_purge_deletes_it() {
    let dir = super::tests::temp_dir();
    let mut d = dbs(&dir);
    let values: Vec<i64> = (1..=900).collect();
    let (week, path, written) = old_week(&mut d, &values);
    let logs = [path.with_extension("db-wal"), path.with_extension("db-shm")];
    let mine = history::Exported::lists(values.iter().copied().collect(), 1_900);
    let span = week_buckets(&path, i64::MIN, i64::MAX, SAMPLE_BUCKET).unwrap();
    let c = crate::db::open_week_read(&path).unwrap().unwrap();
    let (mut rows, mut next) = crate::building::moves::csv_rows(&c, span, i64::MIN, &mine).unwrap();
    assert!(next.is_some(), "a first call of several");
    let purged = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    if cfg!(windows) {
        assert!(purged.removed.is_empty(), "{purged:?}");
        assert_eq!(purged.failed.len(), 1, "{purged:?}");
        assert!(
            path.exists() && logs.iter().all(|l| l.exists()),
            "whole, with its log"
        );
    } else {
        assert_eq!(
            purged,
            crate::db::Purged {
                removed: vec![week.clone()],
                failed: Vec::new()
            }
        );
        assert!(!path.exists() && logs.iter().all(|l| !l.exists()));
    }
    while let Some(b) = next {
        let (more, after) = crate::building::moves::csv_rows(&c, (b, span.1), i64::MIN, &mine).unwrap();
        rows.extend(more);
        next = after;
    }
    assert_eq!(rows.len(), written, "every row of the file");
    assert!(rows.windows(2).all(|w| w[0].0 <= w[1].0), "in time order");
    let again = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    assert!(again.failed.is_empty(), "said once: {again:?}");
    drop(c);
    let after = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    if cfg!(windows) {
        assert_eq!(after.removed, vec![week]);
    } else {
        assert_eq!(after, crate::db::Purged::default());
    }
    assert!(d.unremoved.is_empty());
    drop(d);
    let _ = std::fs::remove_dir_all(dir);
}

/// A week's file the purge cannot delete (here a folder stands in for it,
/// as an open file does on Windows) is said once and keeps its log and its
/// index: it is tried again at each purge, and goes at the first that can
/// delete it. A log left without its file goes at the next purge.
#[test]
fn a_week_the_purge_cannot_delete_stays_whole_and_goes_later() {
    let dir = super::tests::temp_dir();
    let mut d = dbs(&dir);
    let (week, path, _) = old_week(&mut d, &[1, 2]);
    drop(d);
    let logs = [path.with_extension("db-wal"), path.with_extension("db-shm")];
    for l in &logs {
        std::fs::write(l, b"log").unwrap();
    }
    let kept = dir.join("kept.db");
    std::fs::rename(&path, &kept).unwrap();
    std::fs::create_dir_all(path.join("held")).unwrap();
    let mut d = dbs(&dir);
    let first = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    assert!(first.removed.is_empty(), "{first:?}");
    assert_eq!(first.failed.len(), 1, "{first:?}");
    assert_eq!(first.failed[0].0, week);
    assert!(logs.iter().all(|l| l.exists()), "its log and index stay with it");
    let second = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    assert_eq!(second, crate::db::Purged::default(), "said once");
    // Let go of: the next purge deletes it with its log.
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::rename(&kept, &path).unwrap();
    let third = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    assert_eq!(third.removed, vec![week.clone()]);
    assert!(!path.exists() && logs.iter().all(|l| !l.exists()));
    assert!(d.unremoved.is_empty());
    // A log whose file went without it.
    std::fs::write(&logs[0], b"log").unwrap();
    let fourth = d.purge_history(now(), crate::KEEP_HISTORY_MS);
    assert_eq!(fourth.removed, vec![week]);
    assert!(!logs[0].exists());
    drop(d);
    let _ = std::fs::remove_dir_all(dir);
}

/// The mean time of `n` runs of `f`, ms.
fn timed<T>(n: u32, mut f: impl FnMut() -> T) -> f64 {
    let started = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(f());
    }
    started.elapsed().as_secs_f64() * 1_000.0 / f64::from(n)
}

/// The shortest of `n` runs of `f`, ms: a long read measured on a machine
/// that does other work.
fn best<T>(n: u32, mut f: impl FnMut() -> T) -> f64 {
    (0..n).map(|_| timed(1, &mut f)).fold(f64::INFINITY, f64::min)
}

/// The readers' times on the plan's typical home (450 values, 30 totals, 5
/// on/off changes a minute, three weeks and a year of hourly rows), wave
/// 36's on the old files beside this program's on the upgraded ones, with
/// a value read once 5 days ago. Run by name with the optimised test
/// build: `cargo test --profile dev-fast -p homesm-core measure_the_readers
/// -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_the_readers() {
    let root = super::tests::temp_dir();
    let (old, new) = (root.join("old"), root.join("new"));
    std::fs::create_dir_all(old.join("history")).unwrap();
    let now = homesm_base::time::now_ms();
    super::tests::old_home(&old, now, 450, 30, 5);
    // A value read once, 5 days ago.
    let (quiet, at) = (9_999, now - 5 * DAY);
    Connection::open(old.join("history").join(format!("{}.db", week_name(at))))
        .unwrap()
        .execute(
            "INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, 1.5)",
            params![quiet, at],
        )
        .unwrap();
    copy_folder(&old, &new);
    run(&new, Layout::Old, now).unwrap();
    let (a, mut b) = (dbs(&old), dbs(&new));
    let n = 20;
    let report = |what: &str, wave36: f64, here: f64| {
        println!("{what}: wave 36 {wave36:.2} ms, here {here:.2} ms");
    };
    report(
        "the reading before now of a value read 5 days ago, without the model's time",
        timed(n, || wave36::before::<Option<f64>>(&a, "sample", "v", quiet, now)),
        timed(n, || history::read_number_before(&b, quiet, now, None)),
    );
    report(
        "the same, from the model's time",
        timed(n, || wave36::before::<Option<f64>>(&a, "sample", "v", quiet, now)),
        timed(n, || history::read_number_before(&b, quiet, now, Some(at))),
    );
    report(
        "the reading before now of a value no file holds",
        timed(n, || {
            wave36::before::<Option<f64>>(&a, "sample", "v", 77_777, now)
        }),
        timed(n, || history::read_number_before(&b, 77_777, now, None)),
    );
    report(
        "a day of a value read every minute",
        timed(n, || wave36::read_numbers(&a, 1, now - DAY, now, 10_000).len()),
        timed(n, || {
            history::read_numbers(&b, 1, now - DAY, now, 10_000)
                .unwrap()
                .len()
        }),
    );
    let parts: Vec<i64> = (1..=30).collect();
    report(
        "energy's hours of 30 totals over 400 days, the best of 3",
        best(3, || wave36::hours(&a, &parts, now - 400 * DAY, now).len()),
        best(3, || {
            history::read_hours(&b, &parts, now - 400 * DAY, now, history::MAX_POINTS)
                .unwrap()
                .len()
        }),
    );
    report(
        "the same, each part on its own",
        timed(5, || wave36::hours(&a, &parts, now - 400 * DAY, now).len()),
        timed(5, || {
            parts
                .iter()
                .map(|v| {
                    history::read_stats_at(&b, *v, (now - 400 * DAY, now), true, history::MAX_POINTS, now)
                        .unwrap()
                        .rows
                        .len()
                })
                .sum::<usize>()
        }),
    );
    for device in ["d_7", "d_none"] {
        let f = ActivityFilter {
            device: Some(device.into()),
            ..ActivityFilter::default()
        };
        report(
            &format!("the newest 100 entries of {device}"),
            timed(n, || wave36::read_activity(&a, &f, i64::MAX, 100, now).len()),
            timed(n, || {
                history::read_activity(&b, &f, i64::MAX, 100, now).unwrap().len()
            }),
        );
    }
    // The installation's 450 numbers and its 25 on/off values: a home that
    // has them all, one just at the half line of them and one just below
    // it, and a flat's 50.
    let numbers: Vec<i64> = (1..=450).collect();
    let onoff: Vec<i64> = (100_000..100_025).collect();
    let all: Vec<i64> = numbers.iter().chain(&onoff).copied().collect();
    let csv = |values: &[i64]| {
        let mine = history::Exported::lists(values.iter().copied().collect(), all.len());
        let how = if mine.whole {
            "whole buckets"
        } else {
            "each value sought"
        };
        (best(3, || csv_now(&b, now - 10 * DAY, now, &mine).len()), how)
    };
    for (what, values) in [
        (
            "a home that has all 475 values (450 numbers, 25 on/off)",
            all.clone(),
        ),
        (
            "a home of 238 of the 475 values, at the half line",
            all[..225].iter().chain(&onoff[..13]).copied().collect(),
        ),
        (
            "a home of 237 of them, just below it",
            all[..225].iter().chain(&onoff[..12]).copied().collect(),
        ),
        ("a flat's 50 of the 450 numbers", numbers[..50].to_vec()),
    ] {
        let (here, how) = csv(&values);
        report(
            &format!("the CSV of {what} over 10 days, {how}"),
            best(3, || wave36::csv(&a, now - 10 * DAY, now, &values).len()),
            here,
        );
    }
    // A flat of 50 values moving out: the longest call of the writer, of a
    // week's day and of each statistics table.
    let flat: Vec<i64> = (1..=50).collect();
    let (vals, devs) = (json!(flat).to_string(), json!(["d_1"]).to_string());
    let mut longest: std::collections::BTreeMap<&str, (f64, usize)> = Default::default();
    let mut time = |what: &'static str, started: std::time::Instant| {
        let e = longest.entry(what).or_default();
        e.0 = e.0.max(started.elapsed().as_secs_f64() * 1_000.0);
        e.1 += 1;
    };
    let all = std::time::Instant::now();
    for w in b.week_names() {
        for day in history::days_of_week(&w) {
            let started = std::time::Instant::now();
            let c = b.history_named(&w).unwrap();
            history::delete_day(c, day, "p_flat", &vals, &devs).unwrap();
            time("a day of a week's file", started);
        }
        let started = std::time::Instant::now();
        let week = week_of_file(Path::new(&format!("{w}.db"))).unwrap();
        history::delete_outside(b.history_named(&w).unwrap(), week, "p_flat", &vals, &devs).unwrap();
        time("a week's file outside its week", started);
    }
    for table in ["stat_5min", "stat_hour"] {
        let span = history::stat_span(&b.stats, table).unwrap();
        for chunk in span.map(|s| history::stat_chunks(table, s)).unwrap_or_default() {
            let started = std::time::Instant::now();
            history::delete_stats(&b.stats, table, chunk, &vals).unwrap();
            time(table, started);
        }
    }
    println!(
        "a flat of 50 values moving out: {:.0} ms in all; the longest call of the writer by what it deletes: {}",
        all.elapsed().as_secs_f64() * 1_000.0,
        longest
            .iter()
            .map(|(what, (ms, calls))| format!("{what} {ms:.0} ms ({calls} calls)"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    drop((a, b));
    sparse_home(&root.join("sparse"), now);
    let _ = std::fs::remove_dir_all(root);
}

/// The shortest of 3 CSVs of `mine` from `from`, as this program reads
/// them, file by file: its time, ms, and of its calls of the writer, the
/// longest, ms, and how many there were.
fn csv_calls(dbs: &Dbs, from: i64, now: i64, mine: &history::Exported) -> (f64, f64, usize) {
    let mut out = (f64::INFINITY, 0.0, 0);
    for _ in 0..3 {
        let (mut longest, mut calls) = (0.0f64, 0);
        let all = std::time::Instant::now();
        for path in dbs.history_files(from, now) {
            let Some(span) = week_buckets(&path, from, i64::MAX, SAMPLE_BUCKET) else {
                continue;
            };
            let c = crate::db::open_week_read(&path).unwrap().unwrap();
            let mut next = Some(span.0);
            while let Some(b) = next {
                let started = std::time::Instant::now();
                let (rows, after) = crate::building::moves::csv_rows(&c, (b, span.1), from, mine).unwrap();
                std::hint::black_box(rows);
                longest = longest.max(started.elapsed().as_secs_f64() * 1_000.0);
                calls += 1;
                next = after;
            }
        }
        let ms = all.elapsed().as_secs_f64() * 1_000.0;
        if ms < out.0 {
            out = (ms, longest, calls);
        }
    }
    out
}

/// A sparse home of 900 values in a building of 1,900, over a week's file:
/// a reading and a change of each value every 6 hours. The CSV's longest
/// call of the writer, each value sought, its rows and its seeks counted
/// toward [`crate::building::moves::CSV_ROWS`]; beside it, the longest call
/// of its move-out from that file.
fn sparse_home(dir: &Path, now: i64) {
    std::fs::create_dir_all(dir.join("history")).unwrap();
    let mut d = dbs(dir);
    let week = week_name(now - 7 * DAY);
    let (start, end) = week_of_file(Path::new(&format!("{week}.db"))).unwrap();
    let (home, all) = (900i64, 1_900i64);
    {
        let c = d.history_named(&week).unwrap();
        c.execute_batch("BEGIN").unwrap();
        let mut st = c
            .prepare(&format!(
                "INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3)"
            ))
            .unwrap();
        let mut sc = c
            .prepare(&format!(
                "INSERT INTO state_change (b, value_id, t, state, activity) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3, NULL)"
            ))
            .unwrap();
        for v in 1..=all {
            let mut t = start + (v * 7_919) % (6 * HOUR);
            while t + 1_000 <= end {
                st.execute(params![v, t, v as f64 / 10.0]).unwrap();
                sc.execute(params![v, t + 1_000, v % 2]).unwrap();
                t += 6 * HOUR;
            }
        }
        drop((st, sc));
        c.execute_batch("COMMIT").unwrap();
    }
    let values: Vec<i64> = (1..=home).collect();
    let mine = history::Exported::lists(values.iter().copied().collect(), all as usize);
    assert!(!mine.whole);
    let (ms, longest, calls) = csv_calls(&d, start, now, &mine);
    let (vals, devs) = (json!(values).to_string(), json!(["d_sparse"]).to_string());
    let mut out = (0.0f64, 0);
    for day in history::days_of_week(&week) {
        let started = std::time::Instant::now();
        let c = d.history_named(&week).unwrap();
        out.1 += history::delete_day(c, day, "p_sparse", &vals, &devs).unwrap();
        out.0 = out.0.max(started.elapsed().as_secs_f64() * 1_000.0);
    }
    println!(
        "a sparse home of {home} values in a building of {all}, a reading and a change of each every 6 hours, over a week: its CSV {ms:.0} ms in {calls} calls of the writer, the longest {longest:.1} ms; its move-out's longest call of the writer, a day of the week's file, {:.1} ms ({} rows deleted)",
        out.0, out.1
    );
    drop(d);
}

/// This thread's time on the processor, ns, and its minor page faults so
/// far, as Linux counts them (none elsewhere).
fn on_processor() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let t = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
    let ns = s
        .split_whitespace()
        .next()
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let after = t.rsplit_once(')').map(|x| x.1).unwrap_or_default();
    let faults = after
        .split_whitespace()
        .nth(7)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    (ns, faults)
}

/// Energy's stored hours of the plan's typical home's 30 totals over 400
/// days, on their own: the older program's statement of each part on the old files
/// beside this program's one statement for all of them on the upgraded
/// files, with the same answers; the best of 5 of each in one run, and the
/// shortest of 30 taken by turns, which this machine's other work moves
/// less. Then where the time goes: each way's statements, the steps of
/// SQLite's machine they took, their rows and how many ran; SQLite's work
/// alone (each row stepped to, nothing read of it); and the page faults of
/// a read, beside the same read with each part's list grown by turns. Run
/// by name with the optimised test build: `cargo test --profile dev-fast
/// -p homesm-core measure_energys_hours -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_energys_hours() {
    use rusqlite::StatementStatus;
    let root = super::tests::temp_dir();
    let (old, new) = (root.join("old"), root.join("new"));
    std::fs::create_dir_all(old.join("history")).unwrap();
    let now = homesm_base::time::now_ms();
    super::tests::old_home(&old, now, 450, 30, 5);
    copy_folder(&old, &new);
    run(&new, Layout::Old, now).unwrap();
    let (a, b) = (dbs(&old), dbs(&new));
    let parts: Vec<i64> = (1..=30).collect();
    let (from, to) = (now - 400 * DAY, now);
    let shown = |m: HashMap<i64, Vec<StatRow>>| -> Vec<(i64, String)> {
        sorted(m.into_iter().map(|(v, rows)| (v, format!("{rows:?}"))).collect())
    };
    assert_eq!(
        shown(wave36::hours(&a, &parts, from, to)),
        shown(history::read_hours(&b, &parts, from, to, history::MAX_POINTS).unwrap()),
        "the same hours"
    );
    let wave36 = || wave36::hours(&a, &parts, from, to).len();
    let here = || {
        history::read_hours(&b, &parts, from, to, history::MAX_POINTS)
            .unwrap()
            .len()
    };
    let (w5, h5) = (best(5, wave36), best(5, here));
    println!(
        "energy's hours of 30 totals over 400 days, the best of 5: wave 36 {w5:.1} ms, here {h5:.1} ms, {:.2} times",
        h5 / w5
    );
    // The same read with each part's list grown by turns, as the rows come.
    let hours = history::hours_sql();
    let (lo, hi) = (from / crate::db::HOUR_BUCKET, to / crate::db::HOUR_BUCKET);
    let list = json!(parts).to_string();
    let by_turns = || {
        let mut st = b.stats.prepare_cached(&hours).unwrap();
        let mut out: HashMap<i64, Vec<StatRow>> = parts.iter().map(|v| (*v, Vec::new())).collect();
        let rows = st
            .query_map(params![lo, hi, list, from, to], |r| {
                let v: i64 = r.get(9)?;
                Ok((v, history::stat_row(v, r)?))
            })
            .unwrap();
        for (v, r) in rows.flatten() {
            out.entry(v).or_default().push(r);
        }
        for rows in out.values_mut() {
            rows.sort_by_key(|r| r.start);
        }
        out.len()
    };
    let ways: [(&str, &dyn Fn() -> usize); 3] = [
        ("wave 36", &wave36),
        ("here", &here),
        ("lists grown by turns", &by_turns),
    ];
    let (mut wall, mut faults) = ([f64::INFINITY; 3], [0u64; 3]);
    for _ in 0..30 {
        for (k, (_, f)) in ways.iter().enumerate() {
            let (_, f0) = on_processor();
            let t = std::time::Instant::now();
            std::hint::black_box(f());
            wall[k] = wall[k].min(t.elapsed().as_secs_f64() * 1e3);
            faults[k] += on_processor().1 - f0;
        }
    }
    println!(
        "the shortest of 30 by turns: {}; here {:.2} times wave 36",
        ways.iter()
            .zip(wall.iter().zip(&faults))
            .map(|((name, _), (ms, pf))| format!("{name} {ms:.1} ms ({} page faults a read)", pf / 30))
            .collect::<Vec<_>>()
            .join(", "),
        wall[1] / wall[0]
    );
    // SQLite's work alone: each row stepped to, none of it read.
    let wave36_sql = "SELECT start, mean, min, max, sum, last, n, flags, high FROM stat_hour WHERE value_id = ?1 AND start >= ?2 AND start <= ?3 ORDER BY start LIMIT ?4";
    let steps = |c: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]| -> (u64, i64, i64) {
        let mut st = c.prepare_cached(sql).unwrap();
        let mut rows = st.query(args).unwrap();
        let mut n = 0;
        while rows.next().unwrap().is_some() {
            n += 1;
        }
        drop(rows);
        let vm = i64::from(st.get_status(StatementStatus::VmStep));
        let sorts = i64::from(st.get_status(StatementStatus::Sort));
        st.reset_status(StatementStatus::VmStep);
        st.reset_status(StatementStatus::Sort);
        (n, vm, sorts)
    };
    let limit = history::MAX_POINTS as i64;
    let wave36_alone = best(5, || {
        for v in &parts {
            steps(&a.stats, wave36_sql, &[v, &from, &to, &limit]);
        }
    });
    let here_alone = best(5, || steps(&b.stats, &hours, &[&lo, &hi, &list, &from, &to]));
    let (mut rows36, mut vm36) = (0, 0);
    for v in &parts {
        let (n, vm, sorts) = steps(&a.stats, wave36_sql, &[v, &from, &to, &limit]);
        assert_eq!(sorts, 0);
        (rows36, vm36) = (rows36 + n, vm36 + vm);
    }
    let (rows_here, vm_here, sorts) = steps(&b.stats, &hours, &[&lo, &hi, &list, &from, &to]);
    assert_eq!(sorts, 0);
    assert_eq!(rows36, rows_here);
    println!(
        "wave 36: {} statements of one part each, {rows36} rows, {vm36} steps of SQLite's machine ({:.1} a row), SQLite alone {wave36_alone:.1} ms",
        parts.len(),
        vm36 as f64 / rows36 as f64,
    );
    println!(
        "here: 1 statement of {} parts in {} days, {rows_here} rows, {vm_here} steps of SQLite's machine ({:.1} a row), SQLite alone {here_alone:.1} ms",
        parts.len(),
        hi - lo + 1,
        vm_here as f64 / rows_here as f64,
    );
    drop((a, b));
    let _ = std::fs::remove_dir_all(root);
}
