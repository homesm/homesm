//! The upgrade at start: old files in, the new layouts out.

use super::*;
use crate::db::{Db, week_name, week_of_file};
use homesm_base::time::{DAY, HOUR, MINUTE, now_ms};
use rusqlite::config::DbConfig;

/// A history file of format 2, keyed by value first.
pub(super) const OLD_WEEK: &str = "
    CREATE TABLE sample (
        value_id INTEGER NOT NULL, t INTEGER NOT NULL, v REAL,
        PRIMARY KEY (value_id, t)) WITHOUT ROWID;
    CREATE TABLE state_change (
        value_id INTEGER NOT NULL, t INTEGER NOT NULL, state INTEGER NOT NULL,
        activity INTEGER, PRIMARY KEY (value_id, t)) WITHOUT ROWID;
    CREATE TABLE activity (
        id INTEGER PRIMARY KEY, t INTEGER NOT NULL, what TEXT NOT NULL,
        device TEXT, part TEXT, capability TEXT, value TEXT, data TEXT,
        outcome TEXT, cause_by TEXT, cause_id TEXT, parent TEXT, text TEXT, home TEXT);
    CREATE INDEX activity_by_device ON activity (device, t);
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    INSERT INTO meta (key, value) VALUES ('format', '2');";

/// `stats.db` as the older program left it: no format, keyed by value first.
pub(super) const OLD_STATS: &str = "
    CREATE TABLE stat_5min (
        value_id INTEGER NOT NULL, start INTEGER NOT NULL,
        mean REAL, min REAL, max REAL, sum REAL, last REAL,
        n INTEGER, flags INTEGER NOT NULL DEFAULT 0, high REAL,
        PRIMARY KEY (value_id, start)) WITHOUT ROWID;
    CREATE TABLE stat_hour (
        value_id INTEGER NOT NULL, start INTEGER NOT NULL,
        mean REAL, min REAL, max REAL, sum REAL, last REAL,
        n INTEGER, flags INTEGER NOT NULL DEFAULT 0, high REAL,
        PRIMARY KEY (value_id, start)) WITHOUT ROWID;
    CREATE TABLE stat_run (
        value_id INTEGER PRIMARY KEY, start INTEGER NOT NULL, run TEXT NOT NULL);";

pub(super) fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-upgrade-{}", homesm_base::ids::random(6)));
    std::fs::create_dir_all(dir.join("history")).unwrap();
    dir
}

/// A connection to a test's own file, in WAL mode, whose log is not
/// written into the file when it closes: what it writes after a
/// checkpoint stays only in the log.
fn keep_log(path: &Path) -> Connection {
    let c = Connection::open(path).unwrap();
    c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    c
}

fn log_len(path: &Path) -> u64 {
    std::fs::metadata(beside(path, "-wal")).map_or(0, |m| m.len())
}

/// The start of the hour of `t`.
fn hour_of(t: i64) -> i64 {
    t - t.rem_euclid(HOUR)
}

/// A week's file of format 2: five values read every minute and a state
/// changed every half hour over the whole week, 20,000 activity entries of
/// two devices, a reading of the week before (outside the file's week),
/// and the last hour's readings, a change and an entry only in the log.
fn old_week(path: &Path) {
    let (start, end) = week_of_file(path).unwrap();
    let c = keep_log(path);
    c.execute_batch(OLD_WEEK).unwrap();
    let fill = |from: i64, to: i64| {
        c.execute_batch("BEGIN").unwrap();
        let mut sample = c
            .prepare_cached("INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, ?3)")
            .unwrap();
        let mut state = c
            .prepare_cached("INSERT INTO state_change (value_id, t, state, activity) VALUES (10, ?1, ?2, ?3)")
            .unwrap();
        let mut t = from;
        while t < to {
            for v in 1..=5 {
                sample
                    .execute(params![v, t, (t / MINUTE % 1000) as f64 / 10.0])
                    .unwrap();
            }
            if t % (30 * MINUTE) == 0 {
                state
                    .execute(params![t, t / (30 * MINUTE) % 2, t * 1000])
                    .unwrap();
            }
            t += MINUTE;
        }
        drop((sample, state));
        c.execute_batch("COMMIT").unwrap();
    };
    fill(start, end - HOUR);
    c.execute_batch("BEGIN").unwrap();
    let every = (end - start - HOUR) / 20_000;
    let mut entry = c
        .prepare_cached(
            "INSERT INTO activity (id, t, what, device, part, capability, value, data, home)
             VALUES (?1, ?2, 'change', ?3, 'main', 'onoff', 'on', '{\"x\":1}', ?4)",
        )
        .unwrap();
    for i in 0..20_000 {
        let t = start + i * every;
        entry
            .execute(params![
                t * 1000 + i % 1000,
                t,
                if i % 2 == 0 { "d_a" } else { "d_b" },
                if i % 3 == 0 { "p_flat" } else { "p_home" }
            ])
            .unwrap();
    }
    drop(entry);
    c.execute(
        "INSERT INTO sample (value_id, t, v) VALUES (1, ?1, 99.0)",
        params![start - HOUR],
    )
    .unwrap();
    c.execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    // The last hour, in the log alone.
    fill(end - HOUR, end);
    c.execute(
        "INSERT INTO activity (id, t, what, device, home) VALUES (?1, ?2, 'change', 'd_a', 'p_home')",
        params![(end - 1) * 1000, end - 1],
    )
    .unwrap();
    drop(c);
    assert!(log_len(path) > 0, "rows only in the log");
}

/// A week's file of format 1: activity entries with no home, and no table
/// of readings.
fn format_1_week(path: &Path) {
    let (start, _) = week_of_file(path).unwrap();
    let c = Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE activity (
            id INTEGER PRIMARY KEY, t INTEGER NOT NULL, what TEXT NOT NULL,
            device TEXT, part TEXT, capability TEXT, value TEXT, data TEXT,
            outcome TEXT, cause_by TEXT, cause_id TEXT, parent TEXT, text TEXT);
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta (key, value) VALUES ('format', '1');",
    )
    .unwrap();
    for i in 0..10 {
        let t = start + i * HOUR;
        c.execute(
            "INSERT INTO activity (id, t, what, device) VALUES (?1, ?2, 'change', 'd_lamp')",
            params![t * 1000, t],
        )
        .unwrap();
    }
}

/// The run the older program stores, of a reading at `seen`.
fn run_doc(seen: i64) -> String {
    format!(r#"{{"seen":{seen},"at":{}}}"#, seen - MINUTE)
}

/// `stats.db` as the older program left it, at `now`:
/// - totals 1, 2 and 3 with hourly rows over 400 days and 5-minute rows
///   over 12 days (two of them older than the purge keeps); 1 with its run
///   stored for its newest 5 minutes, 2 with no run, 3 with its run stored
///   for an older 5 minutes; 1 also with rows 30 days after the clock;
/// - 4, a measurement, as 1;
/// - 5, a total with only hourly rows; 6, time on (no level);
/// - 7, a run with no rows;
/// - another table with an index;
/// - 2's newest 5 minutes and an hourly row of 3 only in the log.
fn old_stats(path: &Path, now: i64) {
    let c = keep_log(path);
    c.execute_batch(OLD_STATS).unwrap();
    let five = hour_of(now) - 2 * HOUR;
    let total = |c: &Connection, table: &str, v: i64, start: i64, k: i64| {
        c.execute(
            &format!(
                "INSERT INTO {table} (value_id, start, sum, last, n, flags, high) VALUES (?1, ?2, 1.5, ?3, 3, ?4, ?5)"
            ),
            params![
                v,
                start,
                1_000.0 + k as f64,
                if k % 7 == 0 { 2 } else { 0 },
                (k % 11 == 0).then_some(5_000.0)
            ],
        )
        .unwrap();
    };
    let measured = |c: &Connection, table: &str, v: i64, start: i64| {
        c.execute(
            &format!(
                "INSERT INTO {table} (value_id, start, mean, min, max, last, n) VALUES (?1, ?2, 21.5, 20.0, 23.0, 22.0, 5)"
            ),
            params![v, start],
        )
        .unwrap();
    };
    c.execute_batch("BEGIN").unwrap();
    for k in 0..400 * 24 {
        let start = hour_of(now) - (k + 1) * HOUR;
        for v in 1..=3 {
            total(&c, "stat_hour", v, start, k);
        }
        measured(&c, "stat_hour", 4, start);
        if k < 48 {
            total(&c, "stat_hour", 5, start, k);
            c.execute(
                "INSERT INTO stat_hour (value_id, start, mean, sum) VALUES (6, ?1, 80.0, 0.5)",
                params![start],
            )
            .unwrap();
        }
    }
    for k in 0..12 * 288 {
        let start = five - k * 5 * MINUTE;
        for v in 1..=3 {
            if !(v == 2 && k == 0) {
                total(&c, "stat_5min", v, start, k);
            }
        }
        measured(&c, "stat_5min", 4, start);
    }
    let ahead = hour_of(now) + 30 * DAY;
    total(&c, "stat_hour", 1, ahead, 0);
    total(&c, "stat_5min", 1, ahead, 0);
    for (v, start, seen) in [
        (1, five, five + 4 * MINUTE),
        (3, five - HOUR, five - HOUR + 2 * MINUTE),
        (7, five, five + MINUTE),
    ] {
        c.execute(
            "INSERT INTO stat_run (value_id, start, run) VALUES (?1, ?2, ?3)",
            params![v, start, run_doc(seen)],
        )
        .unwrap();
    }
    c.execute_batch(
        "CREATE TABLE extra (k TEXT PRIMARY KEY, v TEXT);
         CREATE INDEX extra_by_v ON extra (v);
         INSERT INTO extra (k, v) VALUES ('a', 'one'), ('b', 'two');
         COMMIT; PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .unwrap();
    // In the log alone.
    total(&c, "stat_5min", 2, five, 0);
    total(&c, "stat_hour", 3, hour_of(now), 0);
    drop(c);
    assert!(log_len(path) > 0, "rows only in the log");
}

/// Every row of a query, as text, in order: what a file holds, compared
/// before and after.
fn rows_of(path: &Path, sql: &str) -> Vec<String> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    // Reading leaves the log as it is.
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    let mut st = c.prepare(sql).unwrap();
    let n = st.column_count();
    st.query_map([], |r| {
        let mut out = Vec::new();
        for i in 0..n {
            out.push(format!("{:?}", r.get::<_, rusqlite::types::Value>(i)?));
        }
        Ok(out.join(","))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn one(path: &Path, sql: &str) -> String {
    rows_of(path, sql).join(";")
}

const SAMPLES: &str = "SELECT value_id, t, v FROM sample ORDER BY value_id, t";
const STATES: &str = "SELECT value_id, t, state, activity FROM state_change ORDER BY value_id, t";
const ACTIVITY: &str = "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home FROM activity ORDER BY id";
const STAT_ROWS: &str = "start, mean, min, max, sum, last, n, flags, high";

/// An old week's file and an old `stats.db`, with rows in every table and
/// some only in their logs, are upgraded at start: every row is still
/// there, in its bucket; the formats are 3 and 1 and the old index is gone;
/// the 5-minute rows older than the purge keeps are not copied; `stat_run`
/// says where each total's newest rows are, and the seeds read through it
/// are those the older program read on the old file, but for the run the older program kept of
/// a total whose newest rows are after the clock; a week the purge would delete is
/// deleted, a week of format 1 with no table of readings upgraded, and the
/// rows outside a file's week counted. Run again, nothing changes.
#[tokio::test(flavor = "current_thread")]
async fn old_files_are_upgraded_at_start() {
    let dir = temp_dir();
    let now = now_ms();
    let week = dir.join("history").join(format!("{}.db", week_name(now)));
    let before = dir
        .join("history")
        .join(format!("{}.db", week_name(now - 7 * DAY)));
    let gone = dir
        .join("history")
        .join(format!("{}.db", week_name(now - 35 * DAY)));
    let stats = dir.join("stats.db");
    old_week(&week);
    format_1_week(&before);
    format_1_week(&gone);
    old_stats(&stats, now);
    let (start, end) = week_of_file(&week).unwrap();
    let samples = rows_of(&week, SAMPLES);
    let states = rows_of(&week, STATES);
    let activity = rows_of(&week, ACTIVITY);
    let cut = now - crate::KEEP_HISTORY_MS;
    let hours = rows_of(
        &stats,
        &format!("SELECT value_id, {STAT_ROWS} FROM stat_hour ORDER BY value_id, start"),
    );
    let fives = rows_of(
        &stats,
        &format!("SELECT value_id, {STAT_ROWS} FROM stat_5min WHERE start >= {cut} ORDER BY value_id, start"),
    );
    assert!(
        one(
            &stats,
            &format!("SELECT count(*) FROM stat_5min WHERE start < {cut}")
        ) != "Integer(0)",
        "rows to cut"
    );
    let totals = [1, 2, 3, 5, 7, 8];
    // The older program's seeds; 1's run is of its newest 5 minutes by the clock,
    // which stat_run's pointer, at its newest row after the clock, does
    // not name: the upgrade keeps no run of it.
    let (wave_36, with_1) = {
        let c = Connection::open(&stats).unwrap();
        c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .unwrap();
        let mut s = crate::history::read_seeds_keyed_by_value(&c, &totals, now);
        let with_1 = crate::history::seeds_used(&s);
        s.runs.retain(|r| r.value_id() != 1);
        (crate::history::seeds_used(&s), with_1)
    };
    assert_ne!(
        wave_36, with_1,
        "1's run goes with its newest 5 minutes by the clock"
    );
    assert!(log_len(&stats) > 0 && log_len(&week) > 0);

    let done = run(&dir, stats_layout(&stats).unwrap(), now).unwrap();
    let by_file = |f: &str| done.iter().find(|d| d.file == f).cloned();
    let w = by_file(&format!("{}.db", week_name(now))).unwrap();
    assert_eq!(w.outside, 1, "the reading of the week before: {done:?}");
    assert_eq!(
        w.rows as usize,
        samples.len() + states.len() + activity.len(),
        "{done:?}"
    );
    assert!(by_file("stats.db").is_some(), "{done:?}");
    assert!(
        by_file(&format!("{}.db", week_name(now - 7 * DAY))).is_some(),
        "{done:?}"
    );
    assert!(!gone.exists(), "a week the purge deletes goes, not upgraded");
    for f in [&week, &stats, &before] {
        assert!(!beside(f, "-wal").exists() && !beside(f, BUILDING).exists());
    }

    // The week's file: the same rows, each in its bucket.
    assert_eq!(rows_of(&week, SAMPLES), samples);
    assert_eq!(rows_of(&week, STATES), states);
    assert_eq!(rows_of(&week, ACTIVITY), activity);
    for (sql, what) in [
        (
            format!("SELECT count(*) FROM sample WHERE b <> t / {SAMPLE_BUCKET}"),
            "samples",
        ),
        (
            format!("SELECT count(*) FROM state_change WHERE b <> t / {SAMPLE_BUCKET}"),
            "states",
        ),
        (
            format!("SELECT count(*) FROM activity WHERE h <> t / {ACTIVITY_BUCKET}"),
            "activity",
        ),
    ] {
        assert_eq!(one(&week, &sql), "Integer(0)", "{what}");
    }
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    assert_eq!(
        one(
            &week,
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = 'activity'"
        ),
        "Text(\"CREATE INDEX activity_by_device ON activity (h, device)\")"
    );
    // The week of format 1: its entries, with no home, and empty tables of readings.
    assert_eq!(
        one(&before, "SELECT count(*), count(home) FROM activity"),
        "Integer(10),Integer(0)"
    );
    assert_eq!(one(&before, "SELECT count(*) FROM sample"), "Integer(0)");
    assert_eq!(
        one(&before, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );

    // stats.db: every hourly row, the 5-minute rows the purge keeps.
    assert_eq!(
        rows_of(
            &stats,
            &format!("SELECT value_id, {STAT_ROWS} FROM stat_hour ORDER BY value_id, start")
        ),
        hours
    );
    assert_eq!(
        rows_of(
            &stats,
            &format!("SELECT value_id, {STAT_ROWS} FROM stat_5min ORDER BY value_id, start")
        ),
        fives
    );
    assert_eq!(
        one(
            &stats,
            &format!(
                "SELECT (SELECT count(*) FROM stat_hour WHERE d <> start / {HOUR_BUCKET}),
                        (SELECT count(*) FROM stat_5min WHERE q <> start / {FIVE_BUCKET})"
            )
        ),
        "Integer(0),Integer(0)"
    );
    assert_eq!(
        one(&stats, "SELECT value FROM meta WHERE key = 'format'"),
        format!("Text(\"{STATS_FORMAT}\")")
    );
    assert_eq!(
        one(&stats, "SELECT k, v FROM extra ORDER BY k"),
        "Text(\"a\"),Text(\"one\");Text(\"b\"),Text(\"two\")"
    );
    assert_eq!(
        one(
            &stats,
            "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'extra' AND sql IS NOT NULL"
        ),
        "Text(\"extra_by_v\")"
    );
    // Where each total's newest rows are, whatever the clock (1's after
    // it); a run only with its own 5 minutes.
    let five = hour_of(now) - 2 * HOUR;
    let hour = hour_of(now) - HOUR;
    let ahead = hour_of(now) + 30 * DAY;
    assert_eq!(
        rows_of(
            &stats,
            "SELECT value_id, start, run, h_start FROM stat_run ORDER BY value_id"
        ),
        vec![
            format!("Integer(1),Integer({ahead}),Null,Integer({ahead})"),
            format!("Integer(2),Integer({five}),Null,Integer({hour})"),
            format!("Integer(3),Integer({five}),Null,Integer({})", hour_of(now)),
            format!("Integer(5),Null,Null,Integer({hour})"),
            "Integer(7),Null,Null,Null".to_owned(),
        ]
    );
    // And where each total's oldest hourly rows are: none for 7.
    assert_eq!(
        one(
            &stats,
            "SELECT count(*), count(h_first) FROM stat_run
             WHERE h_first IS (SELECT min(start) FROM stat_hour WHERE stat_hour.value_id = stat_run.value_id)"
        ),
        "Integer(5),Integer(4)"
    );
    // The seeds read through it are the older program's rows: 1's pointers after the
    // clock are none, and its newest rows by the clock are walked to.
    {
        let c = Connection::open(&stats).unwrap();
        let seeds = crate::history::read_seeds_at(&c, &totals, now).unwrap();
        assert!(seeds.runs.is_empty(), "{seeds:?}");
        assert_eq!(crate::history::seeds_used(&seeds), wave_36);
    }

    // Through the core's readers.
    let db = Db::open(&dir).unwrap();
    let read = db
        .call(move |dbs| crate::history::read_numbers(dbs, 1, start - DAY, end + DAY, 100_000))
        .await
        .unwrap();
    assert_eq!(read.len(), 7 * 24 * 60, "not the one outside the week");
    assert!(read.windows(2).all(|w| w[0].0 < w[1].0));
    let f = crate::history::ActivityFilter {
        device: Some("d_b".into()),
        ..Default::default()
    };
    let read = db
        .call(move |dbs| crate::history::read_activity(dbs, &f, i64::MAX, 50, now))
        .await
        .unwrap();
    assert_eq!(read.len(), 50);
    assert!(read.iter().all(|a| a.device.as_deref() == Some("d_b")));
    assert!(read.windows(2).all(|w| w[0].id > w[1].id), "newest first");
    drop(db);

    // Again: nothing to do, and nothing changes.
    assert_eq!(run(&dir, stats_layout(&stats).unwrap(), now).unwrap(), vec![]);
    assert_eq!(rows_of(&week, SAMPLES), samples);
    assert_eq!(rows_of(&week, ACTIVITY), activity);
    let _ = std::fs::remove_dir_all(dir);
}

/// An upgrade at a start whose clock is an hour behind (a hub that booted
/// with its saved time) points `stat_run` at each total's newest rows all
/// the same: the seeds at that start are those the older program read then, its
/// newest rows by that clock, and at the next start, with the clock right
/// and no row written in between, those the older program read then, the newest
/// rows with their run.
#[test]
fn an_upgrade_with_the_clock_behind_points_at_the_newest_rows() {
    let dir = temp_dir();
    let stats = dir.join("stats.db");
    let real = homesm_base::time::parse_rfc3339("2026-11-04T10:17:00Z").unwrap();
    let behind = real - HOUR;
    // The newest 5 minutes and the running hour, as a stop wrote them.
    let five = real - real.rem_euclid(5 * MINUTE) - 5 * MINUTE;
    let c = Connection::open(&stats).unwrap();
    c.execute_batch(OLD_STATS).unwrap();
    c.execute_batch("BEGIN").unwrap();
    let total = |table: &str, v: i64, start: i64, k: i64| {
        c.execute(
            &format!(
                "INSERT INTO {table} (value_id, start, sum, last, n, flags, high) VALUES (?1, ?2, 0.5, ?3, 5, ?4, ?5)"
            ),
            params![
                v,
                start,
                2_000.0 - k as f64,
                if k % 5 == 0 { 2 } else { 0 },
                (k % 7 == 0).then_some(9_000.0)
            ],
        )
        .unwrap();
    };
    // 1 and 2 report up to now, 1 with the run of its newest 5 minutes;
    // 3 went silent two days ago, with its run.
    for (v, last) in [(1, five), (2, five), (3, five - 2 * DAY)] {
        for k in 0..3 * 24 {
            total("stat_hour", v, hour_of(last) - k * HOUR, k);
        }
        for k in 0..2 * 288 {
            total("stat_5min", v, last - k * 5 * MINUTE, k);
        }
        if v != 2 {
            c.execute(
                "INSERT INTO stat_run (value_id, start, run) VALUES (?1, ?2, ?3)",
                params![v, last, run_doc(last + 4 * MINUTE)],
            )
            .unwrap();
        }
    }
    c.execute_batch("COMMIT").unwrap();
    drop(c);
    assert!(
        hour_of(five) > behind && five > behind,
        "the newest rows are after the clock"
    );
    let old = dir.join("stats.db.wave36");
    std::fs::copy(&stats, &old).unwrap();
    let totals = [1, 2, 3];
    let wave_36 = |now: i64| {
        let c = Connection::open(&old).unwrap();
        crate::history::seeds_used(&crate::history::read_seeds_keyed_by_value(&c, &totals, now))
    };

    let done = run(&dir, stats_layout(&stats).unwrap(), behind).unwrap();
    assert_eq!(done.len(), 1, "{done:?}");
    let run_of = |s: i64| format!("Text({:?})", run_doc(s + 4 * MINUTE));
    let old3 = five - 2 * DAY;
    assert_eq!(
        rows_of(
            &stats,
            "SELECT value_id, start, run, h_start FROM stat_run ORDER BY value_id"
        ),
        vec![
            format!(
                "Integer(1),Integer({five}),{},Integer({})",
                run_of(five),
                hour_of(five)
            ),
            format!("Integer(2),Integer({five}),Null,Integer({})", hour_of(five)),
            format!(
                "Integer(3),Integer({old3}),{},Integer({})",
                run_of(old3),
                hour_of(old3)
            ),
        ],
        "the newest rows, whatever the clock"
    );
    let c = Connection::open(&stats).unwrap();
    for now in [behind, real] {
        let seeds = crate::history::read_seeds_at(&c, &totals, now).unwrap();
        assert_eq!(crate::history::seeds_used(&seeds), wave_36(now), "at {now}");
    }
    // With the clock right: 1's newest 5 minutes, with its run.
    let seeds = crate::history::read_seeds_at(&c, &totals, real).unwrap();
    assert_eq!(
        seeds
            .runs
            .iter()
            .map(crate::history::Run::value_id)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    assert!(
        seeds
            .rows
            .iter()
            .any(|(hour, r)| !hour && r.value_id == 1 && r.start == five)
    );
    drop(c);
    let _ = std::fs::remove_dir_all(dir);
}

/// Builds a stop left behind, with their logs, are deleted at the next
/// start, and the upgrade runs again and completes.
#[tokio::test(flavor = "current_thread")]
async fn a_build_left_behind_is_deleted_and_made_again() {
    let dir = temp_dir();
    let now = now_ms();
    let stats = dir.join("stats.db");
    old_stats(&stats, now);
    let week = dir.join("history").join(format!("{}.db", week_name(now)));
    let c = Connection::open(&week).unwrap();
    c.execute_batch(OLD_WEEK).unwrap();
    drop(c);
    let left = [
        beside(&stats, BUILDING),
        beside(&beside(&stats, BUILDING), "-wal"),
        beside(&beside(&stats, BUILDING), "-journal"),
        beside(&week, BUILDING),
        beside(&beside(&week, BUILDING), "-shm"),
    ];
    for f in &left {
        std::fs::write(f, b"not a database").unwrap();
    }
    drop(Db::open(&dir).unwrap());
    for f in &left {
        assert!(!f.exists(), "{}", f.display());
    }
    assert_eq!(
        one(&stats, "SELECT value FROM meta WHERE key = 'format'"),
        format!("Text(\"{STATS_FORMAT}\")")
    );
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A power cut after the old file's log is removed and before the new one
/// takes its name leaves the old file whole, its log's rows in it; the
/// start stops for `stats.db`, goes on for a week's file, and the next
/// start upgrades both.
#[tokio::test(flavor = "current_thread")]
async fn a_power_cut_before_the_rename_leaves_a_readable_file() {
    let now = now_ms();
    let (a, b) = (temp_dir(), temp_dir());
    let stats = a.join("stats.db");
    old_stats(&stats, now);
    let week = b.join("history").join(format!("{}.db", week_name(now)));
    old_week(&week);
    let five = "SELECT value_id, start, sum FROM stat_5min ORDER BY value_id, start";
    let fives = rows_of(&stats, five);
    // Those the upgrade keeps, well within the time the purge keeps.
    let kept = format!(
        "SELECT value_id, start, sum FROM stat_5min WHERE start >= {} ORDER BY value_id, start",
        now - crate::KEEP_HISTORY_MS + HOUR
    );
    let fives_kept = rows_of(&stats, &kept);
    let samples = rows_of(&week, SAMPLES);
    CUT.with(|c| c.set(true));
    let e = Db::open(&a).err().unwrap();
    assert!(e.contains("stats.db cannot be upgraded"), "{e}");
    // A week's file: the start goes on, the file left as it was.
    drop(Db::open(&b).unwrap());
    CUT.with(|c| c.set(false));
    for (f, sql, rows, format) in [
        (
            &stats,
            five,
            &fives,
            "SELECT count(*) FROM sqlite_master WHERE name = 'meta'",
        ),
        (
            &week,
            SAMPLES,
            &samples,
            "SELECT value FROM meta WHERE key = 'format'",
        ),
    ] {
        assert!(!beside(f, "-wal").exists(), "{}: its log went", f.display());
        assert!(beside(f, BUILDING).exists(), "{}: the build stays", f.display());
        assert_eq!(&rows_of(f, sql), rows, "{}", f.display());
        assert!(
            ["Integer(0)", "Text(\"2\")"].contains(&one(f, format).as_str()),
            "{}: the old format",
            f.display()
        );
    }
    drop(Db::open(&a).unwrap());
    drop(Db::open(&b).unwrap());
    assert_eq!(rows_of(&stats, &kept), fives_kept);
    assert_eq!(rows_of(&week, SAMPLES), samples);
    assert_eq!(
        one(&stats, "SELECT value FROM meta WHERE key = 'format'"),
        format!("Text(\"{STATS_FORMAT}\")")
    );
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    assert!(!beside(&stats, BUILDING).exists() && !beside(&week, BUILDING).exists());
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

/// A folder that cannot be synced after a rename that worked leaves each
/// file upgraded: the start goes on, `stats.db` at format 1 and the week's
/// file at format 3, and the next start has nothing to do.
#[test]
fn a_folder_not_synced_after_the_rename_leaves_the_file_upgraded() {
    let dir = temp_dir();
    let now = now_ms();
    let stats = dir.join("stats.db");
    old_stats(&stats, now);
    let week = dir.join("history").join(format!("{}.db", week_name(now)));
    old_week(&week);
    let samples = rows_of(&week, SAMPLES);
    NO_SYNC.with(|c| c.set(true));
    let done = run(&dir, stats_layout(&stats).unwrap(), now);
    NO_SYNC.with(|c| c.set(false));
    let done = done.unwrap();
    assert_eq!(done.len(), 2, "{done:?}");
    assert_eq!(
        one(&stats, "SELECT value FROM meta WHERE key = 'format'"),
        format!("Text(\"{STATS_FORMAT}\")")
    );
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    assert_eq!(rows_of(&week, SAMPLES), samples);
    assert!(!beside(&stats, BUILDING).exists() && !beside(&week, BUILDING).exists());
    assert_eq!(run(&dir, stats_layout(&stats).unwrap(), now).unwrap(), vec![]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A fresh folder gets the new layouts with no upgrade: `stats.db` at
/// format 1, and a week's file at format 3 when it is first written.
#[tokio::test(flavor = "current_thread")]
async fn a_fresh_folder_gets_the_new_layout() {
    let dir = temp_dir();
    let now = now_ms();
    let stats = dir.join("stats.db");
    assert_eq!(stats_layout(&stats).unwrap(), Layout::Fresh);
    assert_eq!(run(&dir, Layout::Fresh, now).unwrap(), vec![]);
    let db = Db::open(&dir).unwrap();
    db.call(move |dbs| dbs.history(now).map(|_| ())).await.unwrap();
    drop(db);
    assert_eq!(stats_layout(&stats).unwrap(), Layout::Current);
    assert_eq!(
        one(&stats, "SELECT value FROM meta WHERE key = 'format'"),
        format!("Text(\"{STATS_FORMAT}\")")
    );
    assert_eq!(
        one(
            &stats,
            "SELECT count(*) FROM pragma_table_info('stat_5min') WHERE name = 'q' AND pk = 1"
        ),
        "Integer(1)"
    );
    let week = dir.join("history").join(format!("{}.db", week_name(now)));
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    assert_eq!(run(&dir, Layout::Current, now).unwrap(), vec![]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A `stats.db` of a newer format stops the start before anything is
/// touched; a week's file of a newer format is left as it is, unread and
/// unwritten, and the start goes on.
#[tokio::test(flavor = "current_thread")]
async fn a_newer_stats_file_stops_the_start_and_a_newer_week_is_left() {
    let dir = temp_dir();
    let now = now_ms();
    let stats = dir.join("stats.db");
    let week = dir.join("history").join(format!("{}.db", week_name(now)));
    let c = Connection::open(&week).unwrap();
    c.execute_batch(OLD_WEEK).unwrap();
    c.execute_batch("UPDATE meta SET value = '4' WHERE key = 'format';")
        .unwrap();
    c.execute(
        "INSERT INTO sample (value_id, t, v) VALUES (1, ?1, 1.0)",
        params![now],
    )
    .unwrap();
    drop(c);
    let c = Connection::open(&stats).unwrap();
    c.execute_batch(&format!(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta (key, value) VALUES ('format', '{}');
             CREATE TABLE stat_hour (anything);",
        STATS_FORMAT + 1
    ))
    .unwrap();
    drop(c);
    let e = Db::open(&dir).err().unwrap();
    assert!(e.contains("newer") && e.contains("install a newer HomeSM"), "{e}");
    assert!(!dir.join("home.db").exists(), "nothing touched");
    assert_eq!(
        one(&stats, "SELECT value FROM meta"),
        format!("Text(\"{}\")", STATS_FORMAT + 1)
    );
    assert_eq!(one(&week, "SELECT value FROM meta"), "Text(\"4\")");
    std::fs::remove_file(&stats).unwrap();
    let db = Db::open(&dir).unwrap();
    let read = db
        .call(move |dbs| crate::history::read_numbers(dbs, 1, now - DAY, now + DAY, 10))
        .await
        .unwrap();
    assert!(read.is_empty(), "{read:?}");
    let e = db
        .call(move |dbs| dbs.history(now).map(|_| ()))
        .await
        .err()
        .unwrap();
    assert!(crate::db::is_not_current(&e), "{e}");
    drop(db);
    assert_eq!(one(&week, "SELECT value FROM meta"), "Text(\"4\")");
    assert_eq!(one(&week, "SELECT count(*) FROM sample"), "Integer(1)");
    let _ = std::fs::remove_dir_all(dir);
}

/// A week's file left at format 2 (its upgrade at start failed) is deleted
/// from in its own layout: after a flat's move-out and a person's presence
/// delete, and its upgrade at a later start, none of the flat's readings,
/// changes and activity and none of the person's presence is there, and the
/// rest is. A week's file of a newer format is not deleted from, and both
/// say which.
#[tokio::test(flavor = "current_thread")]
async fn a_week_left_at_an_older_format_is_deleted_from() {
    let h = crate::api::tests::home().await;
    let c = &h.core;
    let now = now_ms();
    let history = c.cfg.data_dir.join("history");
    let week = history.join(format!("{}.db", week_name(now - 7 * DAY)));
    let newer = history.join(format!("{}.db", week_name(now + 7 * DAY)));
    for (path, format) in [(&week, "2"), (&newer, "4")] {
        assert!(!path.exists());
        let (start, _) = week_of_file(path).unwrap();
        let w = Connection::open(path).unwrap();
        w.execute_batch(OLD_WEEK).unwrap();
        w.execute("UPDATE meta SET value = ?1 WHERE key = 'format'", [format])
            .unwrap();
        // 1 and 3 are the flat's; 2 and 4 stay.
        for (v, k, x) in [(1, 1, 1.0), (1, 2, 2.0), (2, 1, 5.0)] {
            w.execute(
                "INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, ?3)",
                params![v, start + k * MINUTE, x],
            )
            .unwrap();
        }
        for (v, s) in [(3, 1), (4, 0)] {
            w.execute(
                "INSERT INTO state_change (value_id, t, state) VALUES (?1, ?2, ?3)",
                params![v, start + MINUTE, s],
            )
            .unwrap();
        }
        for (id, what, device, home, data) in [
            (1, "change", Some("d_flat"), Some("p_flat"), None),
            (2, "change", Some("d_home"), Some("p_home"), None),
            (
                3,
                "command",
                Some("d_shared"),
                Some("p_home"),
                Some(r#"{"asked_in":"p_flat"}"#),
            ),
            (
                4,
                "person",
                None,
                Some("p_home"),
                Some(r#"{"person":"pe_amy","home":"p_home"}"#),
            ),
            (
                5,
                "person",
                None,
                Some("p_home"),
                Some(r#"{"person":"pe_bo","home":"p_home"}"#),
            ),
            (6, "change", Some("d_home"), None, None),
        ] {
            w.execute(
                "INSERT INTO activity (id, t, what, device, data, home) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, start + id * MINUTE, what, device, data, home],
            )
            .unwrap();
        }
    }
    let before_newer = [SAMPLES, STATES, ACTIVITY].map(|sql| rows_of(&newer, sql));

    let (n, left) = crate::building::moves::delete_history(c, "p_flat", &["d_flat".to_owned()], &[1, 3])
        .await
        .unwrap();
    assert_eq!(n, 5, "two readings, a change, the flat's entry and its command");
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(
        left[0].contains(&format!("{}.db", week_name(now + 7 * DAY))),
        "{left:?}"
    );
    let e =
        c.db.call(|dbs| crate::presence::delete_history(dbs, "pe_amy"))
            .await
            .err()
            .unwrap();
    assert!(e.contains(&format!("{}.db", week_name(now + 7 * DAY))), "{e}");
    assert_eq!(
        [SAMPLES, STATES, ACTIVITY].map(|sql| rows_of(&newer, sql)),
        before_newer,
        "the newer file is not touched"
    );

    // A later start upgrades the older file.
    let done = run(&c.cfg.data_dir, Layout::Current, now).unwrap();
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(
        one(&week, "SELECT value FROM meta WHERE key = 'format'"),
        "Text(\"3\")"
    );
    let (start, _) = week_of_file(&week).unwrap();
    let span = (start, start + DAY);
    for (v, want) in [(1, 0), (2, 1)] {
        let read =
            c.db.call(move |dbs| crate::history::read_numbers(dbs, v, span.0, span.1, 100))
                .await
                .unwrap();
        assert_eq!(read.len(), want, "{v}: {read:?}");
    }
    for (v, want) in [(3, 0), (4, 1)] {
        let read =
            c.db.call(move |dbs| crate::history::read_states(dbs, v, span.0, span.1, 100))
                .await
                .unwrap();
        assert_eq!(read.len(), want, "{v}: {read:?}");
    }
    assert_eq!(
        rows_of(&week, "SELECT id FROM activity ORDER BY id"),
        ["Integer(2)", "Integer(5)", "Integer(6)"]
    );
}

/// A flat's rows outside a week's file's week, which a file upgraded at
/// start holds (copied, never read), go at its move-out: after it a raw
/// read of the file, not clipped to the week, finds none of the flat's
/// readings, changes and activity, and the other home's rows outside the
/// week are still there.
#[tokio::test(flavor = "current_thread")]
async fn a_move_out_deletes_the_flat_s_rows_outside_a_week() {
    let h = crate::api::tests::home().await;
    let c = &h.core;
    let now = now_ms();
    let week = c
        .cfg
        .data_dir
        .join("history")
        .join(format!("{}.db", week_name(now - 7 * DAY)));
    let (start, end) = week_of_file(&week).unwrap();
    let w = Connection::open(&week).unwrap();
    w.execute_batch(OLD_WEEK).unwrap();
    // 1 and 3 are the flat's values, 2 and 4 the other home's; each has a
    // row in the week, an hour before it and an hour after it, and so has
    // each home's activity: the flat's device's, the other home's, and
    // the flat's command to a shared device.
    for (k, t) in [start + MINUTE, start - HOUR, end + HOUR].into_iter().enumerate() {
        for v in [1, 2] {
            w.execute(
                "INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, ?3)",
                params![v, t, k as f64],
            )
            .unwrap();
        }
        for v in [3, 4] {
            w.execute(
                "INSERT INTO state_change (value_id, t, state) VALUES (?1, ?2, 1)",
                params![v, t],
            )
            .unwrap();
        }
        for (i, what, device, home, data) in [
            (0, "change", "d_flat", "p_flat", None),
            (1, "change", "d_home", "p_home", None),
            (
                2,
                "command",
                "d_shared",
                "p_home",
                Some(r#"{"asked_in":"p_flat"}"#),
            ),
        ] {
            w.execute(
                "INSERT INTO activity (id, t, what, device, data, home) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![t * 1000 + i, t, what, device, data, home],
            )
            .unwrap();
        }
    }
    drop(w);
    let done = run(&c.cfg.data_dir, Layout::Current, now).unwrap();
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0].outside, 2 * (2 + 2 + 3), "{done:?}");

    let (n, left) = crate::building::moves::delete_history(c, "p_flat", &["d_flat".to_owned()], &[1, 3])
        .await
        .unwrap();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(
        n,
        3 * 4,
        "a reading, a change, an entry and a command at each moment"
    );
    let times = [start - HOUR, start + MINUTE, end + HOUR];
    assert_eq!(
        rows_of(&week, "SELECT value_id, t FROM sample ORDER BY t, value_id"),
        times.map(|t| format!("Integer(2),Integer({t})"))
    );
    assert_eq!(
        rows_of(&week, "SELECT value_id, t FROM state_change ORDER BY t, value_id"),
        times.map(|t| format!("Integer(4),Integer({t})"))
    );
    assert_eq!(
        rows_of(&week, "SELECT t, device, home FROM activity ORDER BY id"),
        times.map(|t| format!("Integer({t}),Text(\"d_home\"),Text(\"p_home\")"))
    );
}

/// The chunks of a copy take whole buckets up to the limit, and cut a
/// bucket that holds more by its values, in the new key's order, every row
/// in one chunk.
#[test]
fn chunks_hold_whole_buckets_or_runs_of_values() {
    let counts: BTreeMap<i64, usize> = [(-1, 10), (0, 20_000), (1, 20_000), (3, 70_000), (4, 5)]
        .into_iter()
        .collect();
    let ids: Vec<i64> = (1..=9).collect();
    let all = (i64::MIN, i64::MAX);
    let got: Vec<(i64, i64, (i64, i64))> = chunks(&counts, 10, &ids)
        .into_iter()
        .map(|c| (c.from, c.to, (c.first, c.last)))
        .collect();
    assert_eq!(
        got,
        vec![
            (-10, 10, all),
            (10, 30, all),
            (30, 40, (1, 3)),
            (30, 40, (4, 6)),
            (30, 40, (7, 9)),
            (40, 50, all),
        ]
    );
}

/// The room each file is checked for holds what its new layout grows to,
/// as `measure_the_upgrade` measured it: a week's file of the typical home
/// from 61.9 to 71.5 MB and of the stress load from 340.2 to 392.0 MB (15 %
/// more), `stats.db` of the stress load from 1,787 to 1,860 MB (4 %).
#[test]
fn the_room_an_upgrade_needs_holds_what_each_file_grows_to() {
    const MB: u64 = 100_000;
    for (old, new, week) in [(619, 715, true), (3402, 3920, true), (17_870, 18_600, false)] {
        let need = room_needed(old * MB, week);
        assert!(need >= new * MB, "{old}: {need} for {new}");
    }
    // Neither more than needed by far.
    assert_eq!(room_needed(1_000, true), 1_200);
    assert_eq!(room_needed(1_000, false), 1_100);
}

/// What SQLite holds for a connection, in bytes (`sqlite3_db_status`): its
/// prepared statements, its cache of pages and its schema; and the most
/// slots of its lookaside it has used.
#[allow(unsafe_code)]
pub(super) fn held_by(c: &rusqlite::Connection) -> [i32; 4] {
    let status = |op: i32| {
        let (mut now, mut most) = (0, 0);
        // SAFETY: `c` is open and used by nothing else meanwhile; SQLite
        // writes the two counts and keeps neither pointer.
        let rc = unsafe { rusqlite::ffi::sqlite3_db_status(c.handle(), op, &mut now, &mut most, 0) };
        assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
        (now, most)
    };
    [
        status(rusqlite::ffi::SQLITE_DBSTATUS_STMT_USED).0,
        status(rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED).0,
        status(rusqlite::ffi::SQLITE_DBSTATUS_SCHEMA_USED).0,
        status(rusqlite::ffi::SQLITE_DBSTATUS_LOOKASIDE_USED).1,
    ]
}

/// SQLite's own memory: in use, and its high-water mark since the last
/// reset (`reset` resets it).
#[allow(unsafe_code)]
pub(super) fn sqlite_memory(reset: bool) -> (i64, i64) {
    // SAFETY: both read SQLite's counters of its own allocations, and the
    // second resets its high-water mark; neither takes a pointer.
    unsafe {
        (
            rusqlite::ffi::sqlite3_memory_used(),
            rusqlite::ffi::sqlite3_memory_highwater(i32::from(reset)),
        )
    }
}

/// The process's peak resident memory, KiB, where the system says it
/// (Linux), and a reset of it.
fn peak_rss(reset: bool) -> Option<u64> {
    if reset {
        let _ = std::fs::write("/proc/self/clear_refs", "5");
    }
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// A home's old files at `now`: three weeks of `values` values, a third
/// reported changed every minute and the rest stored every 5 minutes as
/// repeats, `changes` on/off changes a minute with an activity entry each;
/// a year of hourly rows and ten and a half days of 5-minute rows of every
/// value, the first `totals` of them totals, each with its run.
pub(super) fn old_home(dir: &Path, now: i64, values: i64, totals: i64, changes: i64) -> u64 {
    let mut rows = 0u64;
    for k in 0..3 {
        let path = dir
            .join("history")
            .join(format!("{}.db", week_name(now - k * 7 * DAY)));
        let (start, last) = week_of_file(&path).unwrap();
        let c = Connection::open(&path).unwrap();
        c.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")
            .unwrap();
        c.execute_batch(OLD_WEEK).unwrap();
        c.execute_batch("BEGIN").unwrap();
        {
            let mut st = c
                .prepare_cached("INSERT INTO sample (value_id, t, v) VALUES (?1, ?2, ?3)")
                .unwrap();
            for v in 1..=values {
                let every = if v <= values / 3 { MINUTE } else { 5 * MINUTE };
                let mut t = start + (v % 60) * 1_000;
                while t <= last {
                    st.execute(params![v, t, (t / 1_000 % 10_000) as f64 + v as f64])
                        .unwrap();
                    rows += 1;
                    t += every;
                }
            }
            // On/off values, each changing every 5 minutes.
            let onoff = 5 * changes;
            let mut st = c
                .prepare_cached(
                    "INSERT INTO state_change (value_id, t, state, activity) VALUES (?1, ?2, ?3, ?4)",
                )
                .unwrap();
            for v in 0..onoff {
                let mut t = start + v * (5 * MINUTE / onoff);
                while t <= last {
                    st.execute(params![100_000 + v, t, t / (5 * MINUTE) % 2, t * 1_000])
                        .unwrap();
                    rows += 1;
                    t += 5 * MINUTE;
                }
            }
            let mut st = c
                .prepare_cached(
                    "INSERT INTO activity (id, t, what, device, part, capability, value, data, cause_by, home)
                     VALUES (?1, ?2, 'change', ?3, 'main', 'onoff', 'on', '{\"on\":true,\"was\":false}', 'device', 'p_home')",
                )
                .unwrap();
            let mut t = start;
            let mut i = 0;
            while t <= last {
                st.execute(params![t * 1_000 + i % 1_000, t, format!("d_{}", i % onoff)])
                    .unwrap();
                rows += 1;
                i += 1;
                t += 5 * MINUTE / onoff;
            }
        }
        c.execute_batch("COMMIT; PRAGMA journal_mode = WAL;").unwrap();
    }
    let c = Connection::open(dir.join("stats.db")).unwrap();
    c.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")
        .unwrap();
    c.execute_batch(OLD_STATS).unwrap();
    c.execute_batch("BEGIN").unwrap();
    {
        let put = |table: &str, v: i64, start: i64| {
            if v <= totals {
                c.prepare_cached(&format!(
                    "INSERT INTO {table} (value_id, start, sum, last, n, flags) VALUES (?1, ?2, 12.5, ?3, 60, 0)"
                ))
                .unwrap()
                .execute(params![v, start, start as f64 / 1e5])
                .unwrap();
            } else {
                c.prepare_cached(&format!(
                    "INSERT INTO {table} (value_id, start, mean, min, max, last, n, flags) VALUES (?1, ?2, 21.5, 20.0, 23.0, 22.0, 60, 0)"
                ))
                .unwrap()
                .execute(params![v, start])
                .unwrap();
            }
        };
        let hour = hour_of(now);
        for v in 1..=values {
            for k in (1..=365 * 24).rev() {
                put("stat_hour", v, hour - k * HOUR);
                rows += 1;
            }
            for k in (1..=(10 * 288 + 144)).rev() {
                put("stat_5min", v, hour - k * 5 * MINUTE);
                rows += 1;
            }
        }
        for v in 1..=totals {
            c.execute(
                "INSERT INTO stat_run (value_id, start, run) VALUES (?1, ?2, ?3)",
                params![v, hour - 5 * MINUTE, run_doc(hour - MINUTE)],
            )
            .unwrap();
        }
    }
    c.execute_batch("COMMIT; PRAGMA journal_mode = WAL;").unwrap();
    rows
}

/// The upgrade's time and SQLite's memory, for the plan's typical home
/// (450 values, 30 totals, 5 on/off changes a minute) and the stress load
/// (2,450 values, 150 totals, 25 changes a minute): three weeks' files and
/// a year of hourly rows each, of which the start upgrades what its purge
/// keeps (a week that ended more than 10 days ago is deleted instead). Run
/// by name with the optimised test build:
/// `cargo test --profile dev-fast -p homesm-core measure_the_upgrade -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_the_upgrade() {
    for (what, values, totals, changes) in [("typical home", 450, 30, 5), ("stress load", 2_450, 150, 25)] {
        let dir = temp_dir();
        let now = now_ms();
        let made = Instant::now();
        let rows = old_home(&dir, now, values, totals, changes);
        println!(
            "{what}: {rows} rows made in {:.1} s",
            made.elapsed().as_secs_f64()
        );
        let mut files: Vec<PathBuf> = vec![dir.join("stats.db")];
        for w in super::super::week_names_in(&dir).iter().rev() {
            if super::super::week_is_past(w, now, crate::KEEP_HISTORY_MS) {
                println!("{what}: {w}.db left out, as the start's purge deletes it");
                continue;
            }
            files.push(dir.join("history").join(format!("{w}.db")));
        }
        let all = Instant::now();
        let mut peak_sqlite = 0;
        let mut peak_process = 0;
        for f in &files {
            let size = std::fs::metadata(f).map_or(0, |m| m.len());
            let (used, _) = sqlite_memory(true);
            let rss = peak_rss(true);
            let started = Instant::now();
            let done = if f.ends_with("stats.db") {
                upgrade_stats(f, now)
            } else {
                upgrade_week(f)
            }
            .unwrap();
            let secs = started.elapsed().as_secs_f64();
            let (_, high) = sqlite_memory(false);
            let rss_after = peak_rss(false);
            peak_sqlite = peak_sqlite.max(high - used);
            println!(
                "{what}: {} {:.1} MB -> {:.1} MB, {} rows in {secs:.2} s; SQLite's high-water {:.2} MiB over {:.2} MiB in use; peak resident {:?} KiB (before {:?})",
                done.file,
                size as f64 / 1e6,
                std::fs::metadata(f).map_or(0, |m| m.len()) as f64 / 1e6,
                done.rows,
                (high - used) as f64 / 1_048_576.0,
                used as f64 / 1_048_576.0,
                rss_after,
                rss,
            );
            if let (Some(a), Some(b)) = (rss, rss_after) {
                peak_process = peak_process.max(b.saturating_sub(a));
            }
        }
        println!(
            "{what}: all in {:.1} s; SQLite's high-water at most {:.2} MiB over what it held; the process's peak at most {peak_process} KiB over its resident memory before",
            all.elapsed().as_secs_f64(),
            peak_sqlite as f64 / 1_048_576.0
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
