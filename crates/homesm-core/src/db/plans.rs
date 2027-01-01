//! Every statement that reads or deletes history and statistics seeks: no
//! `SCAN` of `sample`, `state_change`, `activity` or a `stat_*` table and no
//! `TEMP B-TREE` in SQLite's plan, on the layouts this program writes
//! ([`HISTORY_TABLES`], [`STATS_TABLES`]). No file is analysed, so a plan
//! here is the plan on any file.
//!
//! Exempt, and not checked:
//! - the upgrade's copy (db/upgrade.rs): each chunk is sorted into the new
//!   key's order in memory, at most [`super::upgrade::CHUNK_ROWS`] rows, and
//!   its counts and the activity's spans are one pass over the old file;
//! - the full scans no key serves, untouched: presence's history of a
//!   person and its delete (presence.rs, `HISTORY_SQL`, `delete_history`),
//!   hunches' entries of a period (hunches.rs, `read_seen`), and replay's
//!   reads by time (replay.rs, `read_activity`, `presence_at`);
//! - a move-out's deletes from a week's file left at an older format
//!   (history.rs, `delete_home_older`), on that layout, keyed by value.
//!
//! A statement that takes a list of values (a move-out's deletes, energy's
//! hours, the exports' buckets) seeks each of them: a search of `sample`,
//! `state_change` or a statistics table on its buckets alone, which reads
//! every value's rows there, is found too ([`BY_VALUE`]). Not held to it,
//! and checked only to seek:
//! - a move-out's delete of activity: it reads every entry of its hours
//!   for their home;
//! - a move-out's deletes of a week's file's rows outside its week, and a
//!   package's reads of them (history.rs, `delete_outside_sql`,
//!   `outside_sql`): two searches of a range of buckets each, below the
//!   week and above it, which read every value's rows there; an upgraded
//!   file may hold such rows, and normally the ranges hold none;
//! - the exports' reads of whole buckets (history.rs, `Exported`), taken
//!   only when the home holds at least half of the installation's values:
//!   the other homes' rows are then fewer than the seeks would be.
//!
//! The exports' reads of a bucket of their home's values make the order
//! they need (time) in Rust.

use rusqlite::Connection;

use super::{HISTORY_TABLES, STATS_TABLES};

/// The tables no statement may scan.
const DATA: [&str; 11] = [
    "sample",
    "state_change",
    "activity",
    "stat_5min",
    "stat_hour",
    "stat_run",
    "energy_day",
    "energy_profile",
    "energy_redo",
    "energy_sum",
    "energy_month",
];

/// The statements that take a list of values, each of which they seek
/// ([`not_by_value`]).
const BY_VALUE: [&str; 9] = [
    "a move-out's readings of a day",
    "a move-out's changes of a day",
    "a move-out's hourly rows",
    "a move-out's 5-minute rows",
    "hourly rows of many values (energy)",
    "a bucket of readings",
    "a bucket of changes",
    "a bucket of hourly rows",
    "a bucket of 5-minute rows",
];

/// The lines of a statement's plan, its parameters bound to nothing.
fn plan(c: &Connection, sql: &str) -> Vec<String> {
    let mut st = c
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap_or_else(|e| panic!("{e}: {sql}"));
    let nulls = vec![rusqlite::types::Value::Null; st.parameter_count()];
    st.query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Why a plan's line does not seek, if it does not.
fn not_a_seek(line: &str) -> Option<String> {
    if line.contains("TEMP B-TREE") {
        return Some("a sort".into());
    }
    let scanned = line.strip_prefix("SCAN ")?.split([' ', '(']).next()?;
    let table = scanned.rsplit('.').next()?;
    DATA.contains(&table).then(|| format!("a scan of {table}"))
}

/// Why a plan's line of a statement that takes a list of values reads the
/// rows of other values too, if it does: a search of a table keyed by a
/// bucket and a value on the bucket alone.
fn not_by_value(line: &str) -> Option<String> {
    let rest = line.strip_prefix("SEARCH ")?;
    let table = rest.split([' ', '(']).next()?.rsplit('.').next()?;
    if !["sample", "state_change", "stat_5min", "stat_hour"].contains(&table) {
        return None;
    }
    // With no constraint, a seek of the first or the last row (min, max).
    let (_, keys) = rest.split_once('(')?;
    (!keys.contains("value_id=")).then(|| format!("a search of {table} by its buckets alone"))
}

/// Each statement's plan seeks, and each of [`BY_VALUE`] seeks its values;
/// the ones that do not are named.
fn all_seek(c: &Connection, statements: &[(&str, String)]) {
    let mut bad = Vec::new();
    for (name, sql) in statements {
        let lines = plan(c, sql);
        // Shown with --nocapture.
        println!(
            "{name}:
  {}",
            lines.join(
                "
  "
            )
        );
        for l in &lines {
            let by_value = || BY_VALUE.contains(name).then(|| not_by_value(l)).flatten();
            if let Some(why) = not_a_seek(l).or_else(by_value) {
                bad.push(format!("{name}: {why} ({l})\n  {}", lines.join("\n  ")));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn a_plan_that_scans_or_sorts_is_found() {
    for (line, bad) in [
        ("SCAN sample", true),
        ("SCAN old.sample", true),
        ("SCAN activity USING COVERING INDEX activity_by_device", true),
        ("USE TEMP B-TREE FOR ORDER BY", true),
        ("SCAN bk", false),
        ("SCAN json_each VIRTUAL TABLE INDEX 0:", false),
        ("SEARCH sample USING PRIMARY KEY (b=? AND value_id=?)", false),
        ("SCAN CONSTANT ROW", false),
    ] {
        assert_eq!(not_a_seek(line).is_some(), bad, "{line}");
    }
    for (line, bad) in [
        ("SEARCH sample USING PRIMARY KEY (b>? AND b<?)", true),
        ("SEARCH stat_5min USING PRIMARY KEY (q=?)", true),
        ("SEARCH stat_hour USING PRIMARY KEY (d=? AND value_id=?)", false),
        (
            "SEARCH state_change USING PRIMARY KEY (b=? AND value_id=?)",
            false,
        ),
        (
            "SEARCH activity USING INDEX activity_by_device (h>? AND h<?)",
            false,
        ),
        ("SEARCH stat_run USING INTEGER PRIMARY KEY (rowid=?)", false),
        ("SEARCH stat_hour USING PRIMARY KEY", false),
    ] {
        assert_eq!(not_by_value(line).is_some(), bad, "{line}");
    }
}

#[test]
fn every_read_and_delete_of_a_week_s_file_seeks() {
    use crate::history as h;
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(HISTORY_TABLES).unwrap();
    let [day_samples, day_states, day_activity] = h::delete_day_sql();
    let [out_samples, out_states, out_activity] = h::delete_outside_sql();
    let statements: Vec<(&str, String)> = vec![
        ("a range of readings", h::range_sql("sample", "v")),
        ("a range of changes", h::range_sql("state_change", "state")),
        ("the reading before", h::before_sql("sample", "v")),
        ("the change before", h::before_sql("state_change", "state")),
        ("activity", h::activity_sql()),
        ("a device's activity", h::device_activity_sql()),
        ("a bucket of readings", h::bucket_sql("sample", "v", true)),
        (
            "a bucket of changes",
            h::bucket_sql("state_change", "state", true),
        ),
        ("a whole bucket of readings", h::bucket_sql("sample", "v", false)),
        (
            "a whole bucket of changes",
            h::bucket_sql("state_change", "state", false),
        ),
        (
            "a package's activity",
            crate::moving::package::HOME_ACTIVITY_SQL.to_owned(),
        ),
        ("a move-out's readings of a day", day_samples),
        ("a move-out's changes of a day", day_states),
        ("a move-out's activity of a day", day_activity),
        ("a move-out's readings outside the week", out_samples),
        ("a move-out's changes outside the week", out_states),
        ("a move-out's activity outside the week", out_activity),
        (
            "a package's readings outside the week",
            h::outside_sql("sample", "v"),
        ),
        (
            "a package's changes outside the week",
            h::outside_sql("state_change", "state"),
        ),
    ];
    all_seek(&c, &statements);
}

#[test]
fn every_read_and_delete_of_stats_db_seeks() {
    use crate::energy::days as d;
    use crate::history as h;
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(STATS_TABLES).unwrap();
    let [pointers, hour_at, hour_walk, five_walk, fives_of_hour] = h::seeds_sql();
    let [oldest, purge] = super::PURGE_SQL;
    let statements: Vec<(&str, String)> = vec![
        ("hourly rows of a value", h::stats_range_sql("stat_hour")),
        ("5-minute rows of a value", h::stats_range_sql("stat_5min")),
        ("hourly rows of many values (energy)", h::hours_sql()),
        ("a seed's pointers", pointers),
        ("a seed's hour", hour_at),
        ("a seed's newest hour by the clock", hour_walk),
        ("a seed's newest 5 minutes by the clock", five_walk),
        ("a seed's hour of 5 minutes", fives_of_hour),
        ("energy's first hour of a meter", crate::energy::first_hour_sql()),
        (
            "where a meter's first hour can be",
            crate::energy::FIRST_HOUR_FROM_SQL.to_owned(),
        ),
        ("energy's price before", crate::energy::newest_before_sql()),
        ("energy's prices ahead", crate::energy::ahead_sql()),
        (
            "energy's 5-minute rows of quarter hours",
            crate::energy::quarters::fives_sql(),
        ),
        (
            "energy's hourly means of a share",
            crate::energy::quarters::hour_means_sql(),
        ),
        ("replay's hourly means", crate::replay::hourly_sql()),
        ("the buckets of hourly rows", h::stat_span_sql("stat_hour")),
        ("the buckets of 5-minute rows", h::stat_span_sql("stat_5min")),
        ("a bucket of hourly rows", h::stat_bucket_sql("stat_hour", true)),
        ("a bucket of 5-minute rows", h::stat_bucket_sql("stat_5min", true)),
        (
            "a whole bucket of hourly rows",
            h::stat_bucket_sql("stat_hour", false),
        ),
        (
            "a whole bucket of 5-minute rows",
            h::stat_bucket_sql("stat_5min", false),
        ),
        ("a move-out's hourly rows", h::delete_stats_sql("stat_hour")),
        ("a move-out's 5-minute rows", h::delete_stats_sql("stat_5min")),
        ("a move-out's pointers", h::DELETE_RUNS_SQL.to_owned()),
        ("the purge's oldest bucket", oldest.to_owned()),
        ("the purge of a bucket", purge.to_owned()),
        ("the history's write of an hour", h::WRITE_HOUR.to_owned()),
        (
            "a fix's write of an hour",
            crate::energy::fixes::PUT_SQL.to_owned(),
        ),
        (
            "a fix's hour taken out again",
            crate::energy::fixes::DROP_SQL.to_owned(),
        ),
        ("a pointer lowered", h::LOWER_FIRST.to_owned()),
        (
            "an import's record",
            crate::energy::brought::RECORD_SQL.to_owned(),
        ),
        (
            "an import's record written",
            crate::energy::brought::PUT_RECORD_SQL.to_owned(),
        ),
        (
            "an import's record taken out",
            crate::energy::brought::DROP_RECORD_SQL.to_owned(),
        ),
        (
            "a move-out's import records",
            crate::energy::brought::DROP_RECORDS_SQL.to_owned(),
        ),
        (
            "an hour brought in",
            crate::energy::brought::PUT_HOUR_SQL.to_owned(),
        ),
        (
            "the hours brought in taken out",
            crate::energy::brought::drop_hours_sql(),
        ),
        ("a home's day summaries", d::sums_sql()),
        ("a home's days' capacity figures", d::peaks_sql()),
        ("a home's day summary", d::SUM_SQL.to_owned()),
        ("a home's day summary's format", d::SUM_FORMAT_SQL.to_owned()),
        ("a home's newest day document", d::newest_sql()),
        ("a home's day document", d::DOC_SQL.to_owned()),
        ("a home's day profile", d::PROFILE_SQL.to_owned()),
        ("a home's mark of days to make again", d::MARK_SQL.to_owned()),
        ("a home's mark taken away", d::UNMARK_SQL.to_owned()),
        ("a home's day documents deleted", d::delete_sql("energy_day")),
        ("a home's day summaries deleted", d::delete_sql("energy_sum")),
        ("a home's day profiles deleted", d::delete_sql("energy_profile")),
        ("a home's month summaries", d::months_sql()),
        ("a home's months' capacity figures", d::month_peaks_sql()),
        ("a home's month summaries deleted", d::delete_months_sql()),
    ];
    all_seek(&c, &statements);
}
