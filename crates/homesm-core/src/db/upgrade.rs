//! The upgrade of `stats.db` and the history files to the formats this
//! program writes ([`STATS_FORMAT`], [`HISTORY_FORMAT`]), at start, before
//! the writer opens any of them (architecture.md, "Storage"). Each file is
//! built again beside itself (`<name>.db.upgrading`), in the new key's
//! order, then put in its place: a power cut at any moment leaves either
//! the old file whole or the new one complete, and a build a stop left
//! behind is deleted at the next start, which upgrades the file again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use super::{
    ACTIVITY_BUCKET, CACHE_KIB, ENERGY_TABLES, FIVE_BUCKET, HISTORY_FORMAT, HISTORY_TABLES, HOUR_BUCKET,
    SAMPLE_BUCKET, STATS_FORMAT, STATS_TABLES,
};

/// Rows a chunk of the copy holds at most, in whole hours (whole days of
/// hourly rows): it is sorted into the new key's order in memory, within
/// about 4 MiB.
pub(crate) const CHUNK_ROWS: usize = 32_000;
/// Activity entries a chunk holds at most: far larger rows, which come in
/// their own order (their id's) and need no sort.
const ACTIVITY_ROWS: usize = 8_000;
/// What a file is built under beside itself: a name that does not end in
/// `.db`, so that a backup, the list of weeks and the purge never take it.
const BUILDING: &str = ".upgrading";

/// What `stats.db` holds before the writer opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// No statistics tables: made at [`STATS_FORMAT`].
    Fresh,
    /// Statistics tables and no format: keyed by value first, upgraded.
    Old,
    /// At format 1: the energy day rollup's tables are added.
    One,
    /// At [`STATS_FORMAT`].
    Current,
}

/// What the upgrade did to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// The file's name.
    pub file: String,
    /// Rows written into its new layout.
    pub rows: u64,
    /// Rows found outside the file's week: copied, never read.
    pub outside: u64,
}

/// The layout of `stats.db`, read before anything makes or changes a
/// table in it: none means a fresh file, statistics tables without a
/// `meta` table the old layout, and otherwise the format `meta` says. A
/// newer format stops the start here, before any file is touched.
pub fn stats_layout(path: &Path) -> Result<Layout, String> {
    if !path.exists() {
        return Ok(Layout::Fresh);
    }
    let e = |e: rusqlite::Error| format!("{}: {e}", path.display());
    let c = open_own(path)?;
    let found = (|| -> Result<Layout, String> {
        let tables = table_names(&c, "main").map_err(e)?;
        if tables.contains("meta") {
            return match format_of(&c, "main").map_err(e)? {
                Some(f) if f == STATS_FORMAT => Ok(Layout::Current),
                Some(1) => Ok(Layout::One),
                Some(f) if f > STATS_FORMAT => Err(format!(
                    "stats.db has format {f}, newer than this program's {STATS_FORMAT}: install a newer HomeSM"
                )),
                _ => Err("stats.db has a format no upgrade step exists for".into()),
            };
        }
        Ok(
            if ["stat_5min", "stat_hour", "stat_run"]
                .iter()
                .any(|t| tables.contains(*t))
            {
                Layout::Old
            } else {
                Layout::Fresh
            },
        )
    })();
    close(c, path)?;
    found
}

/// The format of an open history file: none for a file with no tables
/// (one just made), 0 for tables with no format, and -1 for a format that
/// is no number.
pub fn week_format(c: &Connection) -> rusqlite::Result<Option<i64>> {
    let tables = table_names(c, "main")?;
    if tables.is_empty() {
        return Ok(None);
    }
    if !tables.contains("meta") {
        return Ok(Some(0));
    }
    let f: Option<String> = c
        .query_row("SELECT value FROM main.meta WHERE key = 'format'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(Some(f.map_or(0, |f| f.parse().unwrap_or(-1))))
}

/// Upgrades `stats.db` (when `stats` says it is of the old layout) and then
/// every week's history file, newest first, deleting first the weeks the
/// hourly purge would delete. Builds a stop left behind go first. A
/// `stats.db` that cannot be upgraded stops the start; a week's file that
/// cannot be, or one of a newer format, is logged and left as it is, and
/// is neither read nor written. `now` is the clock's.
pub fn run(dir: &Path, stats: Layout, now: i64) -> Result<Vec<Done>, String> {
    let history = dir.join("history");
    remove_builds(dir);
    remove_builds(&history);
    let mut done = Vec::new();
    if stats == Layout::Old {
        let path = dir.join("stats.db");
        let d = room_for(&path, false)
            .and_then(|_| upgrade_stats(&path, now))
            .map_err(|e| {
                format!(
                    "stats.db cannot be upgraded to format {STATS_FORMAT} and is left as it is, so the core does not start: {e}"
                )
            })?;
        done.push(d);
    }
    if stats == Layout::One {
        let path = dir.join("stats.db");
        add_energy_tables(&path).map_err(|e| {
            format!("stats.db cannot be upgraded to format {STATS_FORMAT} and is left as it is, so the core does not start: {e}")
        })?;
        done.push(Done {
            file: file_name(&path),
            rows: 0,
            outside: 0,
        });
    }
    for w in super::week_names_in(dir) {
        if super::week_is_past(&w, now, crate::KEEP_HISTORY_MS)
            && let Err(e) = super::remove_week(dir, &w)
        {
            tracing::warn!("history: {w}.db could not be deleted, and is upgraded: {e}");
        }
    }
    for w in super::week_names_in(dir).iter().rev() {
        let path = history.join(format!("{w}.db"));
        match week_to_upgrade(&path) {
            Ok(false) => {}
            Ok(true) => match room_for(&path, true).and_then(|_| upgrade_week(&path)) {
                Ok(d) => done.push(d),
                Err(e) => tracing::warn!(
                    "history: {w}.db cannot be upgraded to format {HISTORY_FORMAT} and is left as it is, neither read nor written: {e}"
                ),
            },
            Err(e) => tracing::warn!("history: {w}.db cannot be read, and is left as it is: {e}"),
        }
    }
    Ok(done)
}

/// Whether a week's file is of an older format, to be upgraded. One of a
/// newer or an unknown format is logged.
fn week_to_upgrade(path: &Path) -> Result<bool, String> {
    let c = open_own(path)?;
    let f = week_format(&c).map_err(|e| e.to_string());
    close(c, path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(match f? {
        None => false,
        Some(f) if f == HISTORY_FORMAT => false,
        Some(f) if f > HISTORY_FORMAT => {
            tracing::warn!(
                "history: {name} has format {f}, newer than this program's {HISTORY_FORMAT}: it is left as it is and not read"
            );
            false
        }
        Some(f @ 0..) => {
            tracing::debug!("history: {name} has format {f}");
            true
        }
        Some(_) => {
            tracing::warn!(
                "history: {name} has a format no upgrade step exists for: it is left as it is and not read"
            );
            false
        }
    })
}

/// Builds a week's file again at [`HISTORY_FORMAT`].
fn upgrade_week(path: &Path) -> Result<Done, String> {
    let started = Instant::now();
    let file = file_name(path);
    let week = super::week_of_file(path);
    let (rows, outside) = rebuild(path, HISTORY_TABLES, |c| copy_week(c, week))?;
    tracing::info!(
        "history: {file} upgraded to format {HISTORY_FORMAT}: {rows} rows in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    if outside > 0 {
        tracing::warn!("history: {file} holds {outside} rows outside its week, which are not read");
    }
    Ok(Done { file, rows, outside })
}

/// Builds `stats.db` again at [`STATS_FORMAT`]: hourly rows whole,
/// 5-minute rows those the hourly purge keeps (the newer of `now` less
/// [`crate::KEEP_HISTORY_MS`]), `stat_run` set from the old tables, and
/// every other table as it is.
fn upgrade_stats(path: &Path, now: i64) -> Result<Done, String> {
    let started = Instant::now();
    let (rows, _) = rebuild(path, STATS_TABLES, |c| copy_stats(c, now))?;
    tracing::info!(
        "stats.db upgraded to format {STATS_FORMAT}: {rows} rows in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    Ok(Done {
        file: file_name(path),
        rows,
        outside: 0,
    })
}

/// Format 1 to 2: the energy day rollup's tables ([`ENERGY_TABLES`]) and
/// the new format, in one transaction, in place (no row moves). Its days
/// get their documents from the hourly rows once the core runs.
fn add_energy_tables(path: &Path) -> Result<(), String> {
    let c = open_own(path)?;
    let r = c
        .execute_batch(&format!(
            "BEGIN; {ENERGY_TABLES}
             UPDATE meta SET value = '{STATS_FORMAT}' WHERE key = 'format'; COMMIT;"
        ))
        .map_err(|e| format!("{}: {e}", path.display()));
    close(c, path)?;
    tracing::info!("stats.db upgraded to format {STATS_FORMAT}: the energy day rollup's tables added");
    r
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Builds `path` again beside itself with `tables`, `copy` filling them
/// from the old file (attached as `old`), then puts it in the old one's
/// place: the new file closed and on the disk, the old one's log written
/// into it (or it is left as it is), its log removed, the new file
/// renamed over it and the folder synced ([`place`]). Answers what `copy`
/// answers.
fn rebuild(
    path: &Path,
    tables: &str,
    copy: impl FnOnce(&Connection) -> Result<(u64, u64), String>,
) -> Result<(u64, u64), String> {
    let new = beside(path, BUILDING);
    remove_with_logs(&new);
    let built = build(&new, path, tables, copy);
    let placed = built.and_then(|r| place(&new, path).map(|_| r));
    if placed.is_err() {
        #[cfg(test)]
        if CUT.with(std::cell::Cell::get) {
            // A power cut just before the rename: the build stays.
            return placed;
        }
        remove_with_logs(&new);
    }
    placed
}

/// The new file built and closed, in WAL mode as the writer opens it.
fn build(
    new: &Path,
    old: &Path,
    tables: &str,
    copy: impl FnOnce(&Connection) -> Result<(u64, u64), String>,
) -> Result<(u64, u64), String> {
    let e = |e: rusqlite::Error| format!("{}: {e}", new.display());
    let c = Connection::open_with_flags(
        new,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(e)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o600))
            .map_err(|x| format!("{}: {x}", new.display()))?;
    }
    let r = (|| -> Result<(u64, u64), String> {
        // Pages written once: no journal, no sync until it is whole.
        c.execute_batch(&format!(
            "PRAGMA main.journal_mode = OFF; PRAGMA main.synchronous = OFF;
             PRAGMA temp_store = MEMORY; PRAGMA main.cache_size = -{CACHE_KIB};"
        ))
        .map_err(e)?;
        c.execute_batch(tables).map_err(e)?;
        c.execute("ATTACH DATABASE ?1 AS old", [old.to_string_lossy()])
            .map_err(e)?;
        let copied = c
            .execute_batch(&format!("PRAGMA old.cache_size = -{CACHE_KIB};"))
            .map_err(e)
            .and_then(|_| copy(&c));
        let detached = c.execute_batch("DETACH DATABASE old").map_err(e);
        let copied = copied?;
        detached?;
        c.execute_batch("PRAGMA main.journal_mode = WAL;").map_err(e)?;
        Ok(copied)
    })();
    let closed = c.close().map_err(|(_, x)| format!("{}: {x}", new.display()));
    let r = r?;
    closed?;
    // Its log is empty: nothing was written after it began.
    for log in ["-wal", "-shm"] {
        remove_file(&beside(new, log))?;
    }
    Ok(r)
}

/// Puts the built file `new` in the place of `path`. Once the rename is
/// done the file is upgraded: a folder that then cannot be synced is
/// logged, and the start goes on (a power cut before the folder is on the
/// disk leaves the old file whole, built again at the next start).
fn place(new: &Path, path: &Path) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(new)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", new.display()))?;
    checkpoint(path)?;
    for log in ["-wal", "-shm"] {
        remove_file(&beside(path, log))?;
    }
    #[cfg(test)]
    if CUT.with(std::cell::Cell::get) {
        return Err("a power cut, before the rename".into());
    }
    std::fs::rename(new, path).map_err(|e| format!("{}: {e}", path.display()))?;
    let synced = sync_folder(path);
    #[cfg(test)]
    let synced = if NO_SYNC.with(std::cell::Cell::get) {
        Err("a folder that cannot be synced".to_owned())
    } else {
        synced
    };
    if let Err(e) = synced {
        tracing::warn!(
            "{} is upgraded, and its folder could not be synced: {e}; a power cut before it is on the disk leaves the old file, upgraded again at the next start",
            path.display()
        );
    }
    Ok(())
}

/// Writes the old file's log into it, on a connection of its own: only
/// when SQLite says every frame went (busy 0, all of the log), the old file
/// is whole without its log.
fn checkpoint(path: &Path) -> Result<(), String> {
    let c = open_own(path)?;
    let r: rusqlite::Result<(i64, i64, i64)> = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    });
    close(c, path)?;
    let (busy, log, done) = r.map_err(|e| format!("{}: {e}", path.display()))?;
    if busy != 0 || log != done {
        return Err(format!(
            "{}: its log was not all written into it (busy {busy}, {done} of {log} frames)",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn sync_folder(path: &Path) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(not(unix))]
fn sync_folder(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Fills a week's new tables from `old`: samples and state changes in
/// chunks of whole buckets of the new key ([`chunks`]), each value's rows of
/// a chunk with one seek, then sorted into the new key's order; activity
/// entries in their order, by id.
/// Answers the rows copied, and those outside the week (`week`, its first
/// and last moment).
fn copy_week(c: &Connection, week: Option<(i64, i64)>) -> Result<(u64, u64), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let old = table_names(c, "old").map_err(e)?;
    let outside_of = |t: i64| week.is_some_and(|(start, end)| t < start || t > end);
    let (mut rows, mut outside) = (0u64, 0u64);
    c.execute_batch("CREATE TEMP TABLE vals (id INTEGER PRIMARY KEY);")
        .map_err(e)?;
    for (table, cols) in [("sample", "v"), ("state_change", "state, activity")] {
        if !old.contains(table) {
            continue;
        }
        let ids = values(c, table)?;
        let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
        {
            let mut st = c.prepare(&format!("SELECT t FROM old.{table}")).map_err(e)?;
            let mut q = st.query([]).map_err(e)?;
            while let Some(r) = q.next().map_err(e)? {
                let t: i64 = r.get(0).map_err(e)?;
                *counts.entry(t.div_euclid(SAMPLE_BUCKET)).or_default() += 1;
                outside += u64::from(outside_of(t));
            }
        }
        let mut st = c
            .prepare(&format!(
                "INSERT INTO main.{table} (b, value_id, t, {cols})
                 SELECT t / {SAMPLE_BUCKET}, value_id, t, {cols} FROM old.{table}
                 WHERE value_id IN (SELECT id FROM temp.vals WHERE id >= ?3 AND id <= ?4)
                   AND t >= ?1 AND t < ?2 ORDER BY 1, 2, 3"
            ))
            .map_err(e)?;
        for ch in chunks(&counts, SAMPLE_BUCKET, &ids) {
            rows += st
                .execute(params![ch.from, ch.to, ch.first, ch.last])
                .map_err(e)? as u64;
        }
    }
    if old.contains("activity") {
        // A week begun by format 1 has no homes: its entries are the first
        // home's, as they were read.
        let home = if c.prepare("SELECT home FROM old.activity LIMIT 0").is_ok() {
            "home"
        } else {
            "NULL"
        };
        let mut spans: Vec<(i64, i64)> = Vec::new();
        {
            let mut st = c
                .prepare("SELECT id, t FROM old.activity ORDER BY id")
                .map_err(e)?;
            let mut q = st.query([]).map_err(e)?;
            let mut n = 0;
            while let Some(r) = q.next().map_err(e)? {
                let (id, t): (i64, i64) = (r.get(0).map_err(e)?, r.get(1).map_err(e)?);
                outside += u64::from(outside_of(t));
                match spans.last_mut() {
                    Some(s) if n < ACTIVITY_ROWS => s.1 = id,
                    _ => {
                        spans.push((id, id));
                        n = 0;
                    }
                }
                n += 1;
            }
        }
        let mut st = c
            .prepare(&format!(
                "INSERT INTO main.activity
                   (id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home, h)
                 SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text,
                   {home}, t / {ACTIVITY_BUCKET}
                 FROM old.activity WHERE id >= ?1 AND id <= ?2 ORDER BY id"
            ))
            .map_err(e)?;
        for (lo, hi) in spans {
            rows += st.execute(params![lo, hi]).map_err(e)? as u64;
        }
    }
    if old.contains("meta") {
        c.execute_batch(
            "INSERT INTO main.meta (key, value) SELECT key, value FROM old.meta WHERE key <> 'format';",
        )
        .map_err(e)?;
    }
    c.execute(
        "INSERT INTO main.meta (key, value) VALUES ('format', ?1)",
        [HISTORY_FORMAT.to_string()],
    )
    .map_err(e)?;
    Ok((rows, outside))
}

/// Fills `stats.db`'s new tables from `old`, as [`copy_week`] does: hourly
/// rows, and 5-minute rows from `now` less [`crate::KEEP_HISTORY_MS`] on, with `n`, `flags` and `high` as the
/// old file had them (none, 0, none where it had no such column);
/// `stat_run` from the old tables; then every other table as it is.
fn copy_stats(c: &Connection, now: i64) -> Result<(u64, u64), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let old = table_names(c, "old").map_err(e)?;
    let has = |table: &str, col: &str| {
        c.prepare(&format!("SELECT {col} FROM old.{table} LIMIT 0"))
            .is_ok()
    };
    let mut rows = 0u64;
    c.execute_batch("CREATE TEMP TABLE vals (id INTEGER PRIMARY KEY);")
        .map_err(e)?;
    let cut = now - crate::KEEP_HISTORY_MS;
    let mut totals: BTreeSet<i64> = BTreeSet::new();
    for (table, col, len, from) in [
        ("stat_hour", "d", HOUR_BUCKET, None),
        ("stat_5min", "q", FIVE_BUCKET, Some(cut)),
    ] {
        if !old.contains(table) {
            continue;
        }
        let ids = values(c, table)?;
        totals.extend(newest_totals(c, table, &ids)?);
        let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
        {
            let mut st = c
                .prepare(&format!(
                    "SELECT start FROM old.{table} WHERE value_id IN (SELECT id FROM temp.vals) AND start >= ?1"
                ))
                .map_err(e)?;
            let mut q = st.query([from.unwrap_or(i64::MIN)]).map_err(e)?;
            while let Some(r) = q.next().map_err(e)? {
                let start: i64 = r.get(0).map_err(e)?;
                *counts.entry(start.div_euclid(len)).or_default() += 1;
            }
        }
        let n = if has(table, "n") { "n" } else { "NULL" };
        let flags = if has(table, "flags") {
            "coalesce(flags, 0)"
        } else {
            "0"
        };
        let high = if has(table, "high") { "high" } else { "NULL" };
        let mut st = c
            .prepare(&format!(
                "INSERT INTO main.{table} ({col}, value_id, start, mean, min, max, sum, last, n, flags, high)
                 SELECT start / {len}, value_id, start, mean, min, max, sum, last, {n}, {flags}, {high}
                 FROM old.{table}
                 WHERE value_id IN (SELECT id FROM temp.vals WHERE id >= ?3 AND id <= ?4)
                   AND start >= ?1 AND start < ?2 AND start >= ?5
                 ORDER BY 1, 2, 3"
            ))
            .map_err(e)?;
        for ch in chunks(&counts, len, &ids) {
            rows += st
                .execute(params![
                    ch.from,
                    ch.to,
                    ch.first,
                    ch.last,
                    from.unwrap_or(i64::MIN)
                ])
                .map_err(e)? as u64;
        }
    }
    rows += stat_runs(c, &old, &totals)?;
    // Every other table, as it is.
    let others: Vec<(String, String)> = {
        let mut st = c
            .prepare(
                "SELECT name, sql FROM old.sqlite_master WHERE type = 'table' AND sql IS NOT NULL
                   AND name NOT IN ('stat_5min', 'stat_hour', 'stat_run', 'meta') AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(e)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(e)?
            .collect::<rusqlite::Result<_>>()
            .map_err(e)?
    };
    for (name, sql) in &others {
        let q = name.replace('"', "\"\"");
        c.execute_batch(sql).map_err(e)?;
        rows += c
            .execute(&format!("INSERT INTO main.\"{q}\" SELECT * FROM old.\"{q}\""), [])
            .map_err(e)? as u64;
    }
    let indexes: Vec<String> = {
        let mut st = c
            .prepare(
                "SELECT sql FROM old.sqlite_master WHERE type = 'index' AND sql IS NOT NULL
                   AND tbl_name NOT IN ('stat_5min', 'stat_hour', 'stat_run', 'meta')",
            )
            .map_err(e)?;
        st.query_map([], |r| r.get(0))
            .map_err(e)?
            .collect::<rusqlite::Result<_>>()
            .map_err(e)?
    };
    for sql in &indexes {
        c.execute_batch(sql).map_err(e)?;
    }
    c.execute(
        "INSERT INTO main.meta (key, value) VALUES ('format', ?1)",
        [STATS_FORMAT.to_string()],
    )
    .map_err(e)?;
    Ok((rows, 0))
}

/// The values whose newest row of `table` is a total's (no mean, a
/// level): a total's rows say so themselves.
fn newest_totals(c: &Connection, table: &str, ids: &[i64]) -> Result<Vec<i64>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut st = c
        .prepare(&format!(
            "SELECT mean IS NULL AND last IS NOT NULL FROM old.{table}
             WHERE value_id = ?1 ORDER BY start DESC LIMIT 1"
        ))
        .map_err(e)?;
    let mut out = Vec::new();
    for v in ids {
        if st
            .query_row(params![v], |r| r.get::<_, bool>(0))
            .optional()
            .map_err(e)?
            == Some(true)
        {
            out.push(*v);
        }
    }
    Ok(out)
}

/// `stat_run` from the old tables: for every total and every row the old
/// `stat_run` had, the start of its newest 5-minute and hourly rows,
/// whatever the clock says, the run stored for the newest 5 minutes (a
/// run stored for an older row is none), and the start of its oldest
/// hourly row. A pointer after the clock at this
/// start is none to the seeds then ([`crate::history::read_seeds`]), which
/// find the newest rows by the clock, as the old layout gave them; once
/// the clock is past it, it names the newest rows, as the old layout gives
/// them then, though no row was written in between.
fn stat_runs(c: &Connection, old: &BTreeSet<String>, totals: &BTreeSet<i64>) -> Result<u64, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut runs: BTreeMap<i64, (Option<i64>, Option<String>)> = BTreeMap::new();
    if old.contains("stat_run") {
        let mut st = c
            .prepare("SELECT value_id, start, run FROM old.stat_run")
            .map_err(e)?;
        let all = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, (r.get(1)?, r.get(2)?))))
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        runs.extend(all);
    }
    let mut five = newest_of(c, old, "stat_5min")?;
    let mut hour = newest_of(c, old, "stat_hour")?;
    let mut first = old
        .contains("stat_hour")
        .then(|| c.prepare("SELECT min(start) FROM old.stat_hour WHERE value_id = ?1"))
        .transpose()
        .map_err(e)?;
    let mut put = c
        .prepare(
            "INSERT INTO main.stat_run (value_id, start, run, h_start, h_first) VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .map_err(e)?;
    let values: BTreeSet<i64> = totals.iter().copied().chain(runs.keys().copied()).collect();
    let mut n = 0;
    for v in values {
        let start = newest_start(&mut five, v)?;
        let h_start = newest_start(&mut hour, v)?;
        // The oldest hourly row's start: one seek of the old key.
        let h_first: Option<i64> = match &mut first {
            Some(st) => st.query_row([v], |r| r.get(0)).map_err(e)?,
            None => None,
        };
        let run = runs
            .get(&v)
            .filter(|(s, _)| s.is_some() && *s == start)
            .and_then(|(_, r)| r.clone());
        n += put.execute(params![v, start, run, h_start, h_first]).map_err(e)? as u64;
    }
    Ok(n)
}

/// The statement that finds the start of a value's newest row of an old
/// table (one seek of its key), when the old file has the table.
fn newest_of<'c>(
    c: &'c Connection,
    old: &BTreeSet<String>,
    table: &str,
) -> Result<Option<rusqlite::Statement<'c>>, String> {
    if !old.contains(table) {
        return Ok(None);
    }
    c.prepare(&format!(
        "SELECT start FROM old.{table} WHERE value_id = ?1 ORDER BY start DESC LIMIT 1"
    ))
    .map(Some)
    .map_err(|e| e.to_string())
}

/// The start of a value's newest row ([`newest_of`]).
fn newest_start(st: &mut Option<rusqlite::Statement<'_>>, v: i64) -> Result<Option<i64>, String> {
    match st {
        Some(st) => st
            .query_row(params![v], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

/// Fills `temp.vals` with the values `old`'s `table` holds, one seek each
/// (a skip-scan written out), and answers them.
fn values(c: &Connection, table: &str) -> Result<Vec<i64>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    c.execute_batch(&format!(
        "DELETE FROM temp.vals;
         INSERT INTO temp.vals (id)
           WITH RECURSIVE v(id) AS (
             SELECT min(value_id) FROM old.{table}
             UNION ALL SELECT (SELECT min(value_id) FROM old.{table} WHERE value_id > v.id) FROM v WHERE v.id IS NOT NULL)
           SELECT id FROM v WHERE id IS NOT NULL;"
    ))
    .map_err(e)?;
    let mut st = c.prepare("SELECT id FROM temp.vals ORDER BY id").map_err(e)?;
    st.query_map([], |r| r.get(0))
        .map_err(e)?
        .collect::<rusqlite::Result<_>>()
        .map_err(e)
}

/// A chunk of a copy: the rows from `from` to before `to` of the values
/// from `first` to `last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chunk {
    from: i64,
    to: i64,
    first: i64,
    last: i64,
}

/// The chunks of a copy, in the new key's order: whole buckets of the new
/// key (of `len`, counted in `counts` by their number), as many as hold at
/// most [`CHUNK_ROWS`] rows; a bucket that holds more on its own is cut into
/// runs of its values (`ids`, in order), as many as its rows need, which the
/// key keeps in order within a bucket. Together they cover every row
/// counted.
fn chunks(counts: &BTreeMap<i64, usize>, len: i64, ids: &[i64]) -> Vec<Chunk> {
    let at = |k: i64| k.saturating_mul(len);
    let whole = |from: i64, to: i64| Chunk {
        from: at(from),
        to: at(to),
        first: i64::MIN,
        last: i64::MAX,
    };
    let mut out = Vec::new();
    let mut first: Option<i64> = None;
    let mut rows = 0;
    for (&k, &n) in counts {
        if let Some(f) = first
            && rows + n > CHUNK_ROWS
        {
            out.push(whole(f, k));
            first = None;
            rows = 0;
        }
        if n > CHUNK_ROWS {
            let per = ids.len().div_ceil(n.div_ceil(CHUNK_ROWS)).max(1);
            for g in ids.chunks(per) {
                out.push(Chunk {
                    first: g[0],
                    last: g[g.len() - 1],
                    ..whole(k, k.saturating_add(1))
                });
            }
            continue;
        }
        first.get_or_insert(k);
        rows += n;
    }
    if let (Some(f), Some(&last)) = (first, counts.keys().next_back()) {
        out.push(whole(f, last.saturating_add(1)));
    }
    out
}

/// The names of the tables of a schema of `c`.
pub(crate) fn table_names(c: &Connection, schema: &str) -> rusqlite::Result<BTreeSet<String>> {
    let mut st = c.prepare(&format!(
        "SELECT name FROM {schema}.sqlite_master WHERE type = 'table'"
    ))?;
    st.query_map([], |r| r.get(0))?.collect()
}

/// The format a schema's `meta` table holds; none for none or no number.
fn format_of(c: &Connection, schema: &str) -> rusqlite::Result<Option<i64>> {
    let f: Option<String> = c
        .query_row(
            &format!("SELECT value FROM {schema}.meta WHERE key = 'format'"),
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(f.and_then(|f| f.parse().ok()))
}

/// A file that is there, opened on a connection of the upgrade's own.
fn open_own(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("{}: {e}", path.display()))
}

/// Closes a connection, saying when SQLite could not.
fn close(c: Connection, path: &Path) -> Result<(), String> {
    c.close().map_err(|(_, e)| format!("{}: {e}", path.display()))
}

/// The room a file's new layout needs beside it, from its size and its
/// log's (`size`): a week's file grows by about 15 % (the bucket column,
/// about 4 bytes on a sample's row of 26), so it needs a fifth more;
/// `stats.db` grows by about 4 %, and needs a tenth more
/// (`measure_the_upgrade`).
pub(crate) fn room_needed(size: u64, week: bool) -> u64 {
    size + if week { size / 5 } else { size / 10 }
}

/// Room for a file's new layout beside it ([`room_needed`]), a week's
/// (`week`) or `stats.db`. Where the free space cannot be read, there is
/// room.
fn room_for(path: &Path, week: bool) -> Result<(), String> {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let need = room_needed(size(path) + size(&beside(path, "-wal")), week);
    match free_space(path.parent().unwrap_or(Path::new("."))) {
        Some(free) if free < need => Err(format!("it needs {need} bytes beside it, and {free} are free")),
        _ => Ok(()),
    }
}

/// The room left on the disk that holds `dir`; `None` where it cannot be read.
#[cfg(unix)]
#[allow(clippy::useless_conversion, clippy::unnecessary_cast)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    let s = nix::sys::statvfs::statvfs(dir).ok()?;
    Some((s.blocks_available() as u64).saturating_mul(s.fragment_size() as u64))
}

#[cfg(not(unix))]
pub(crate) fn free_space(_dir: &Path) -> Option<u64> {
    None
}

/// `path` with `suffix` after its name: `stats.db-wal`, `stats.db.upgrading`.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Removes a file that may not be there.
fn remove_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Removes a file and the logs SQLite may have left beside it.
fn remove_with_logs(path: &Path) {
    for s in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(beside(path, s));
    }
}

/// Removes the builds a stop left in a folder, with their logs.
fn remove_builds(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name()
            .to_string_lossy()
            .contains(&format!(".db{BUILDING}"))
        {
            tracing::info!("{}: a build a stop left is removed", e.path().display());
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
thread_local! {
    /// For a test: the upgrade stops as a power cut would, after the old
    /// file's log is removed and before the rename.
    pub(crate) static CUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// For a test: the folder's sync after the rename fails.
    pub(crate) static NO_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod answers;
#[cfg(test)]
mod tests;
