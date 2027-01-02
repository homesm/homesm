//! What history writes (docs/targets.md, "Targets"; architecture.md, "How
//! large"): SQLite's bytes a day for the typical home, counted as
//! `what_a_change_writes` counts a change, for each file and table; and
//! what history not yet written holds in memory (docs/targets.md, "The
//! memory budget").

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use homesm_base::time::parse_rfc3339;
use rusqlite::Connection;

use super::*;

/// A page of a file, and a frame of its write-ahead log: the page and its
/// header.
const PAGE: u64 = 4096;
const FRAME: u64 = PAGE + 24;
/// The log is copied into its file when it holds this many frames, as the
/// core's connections do it (`wal_autocheckpoint = 256`).
const CHECKPOINT_AT: usize = 256;

/// The plan's typical home: 450 numeric values with statistics, the first
/// 30 of them totals; the first 150 change at every report, the rest
/// repeat and are stored every 5 minutes; every value reports once a
/// minute; 5 of 100 on/off values change a minute, each with an activity
/// entry.
const VALUES: i64 = 450;
const TOTALS: i64 = 30;
const CHANGING: i64 = 150;
const ONOFF: i64 = 100;
const CHANGES: i64 = 5;
/// On/off values are `ONOFF_FROM + 1` to `ONOFF_FROM + ONOFF`.
const ONOFF_FROM: i64 = 1_000;
/// Minutes between two changes of an on/off value: each changes once in
/// them.
const ONOFF_PERIOD: i64 = ONOFF / CHANGES;

/// Days filled before the count, and hours counted.
const FILL_DAYS: i64 = 3;
const HOURS: i64 = 12;
/// Minutes through the history before the count, uncounted: a repeating
/// value's first report is one of them, a fifth of them in each.
const WARM: i64 = 6;

/// The first measured figures, SQLite's bytes a day: the week's file,
/// `stats.db` with the hourly purge of 5-minute rows, and `state.db`'s last
/// known readings. A change may write at most 10 % more.
const FIRST_WEEK: u64 = 69_345_328;
const FIRST_STATS: u64 = 64_337_136;
const FIRST_LAST: u64 = 18_240_768;

/// Monday 2 November 2026: the fill, the minutes before the count and the
/// count are all in that week's file.
fn monday() -> i64 {
    parse_rfc3339("2026-11-02T00:00:00Z").unwrap()
}

/// When value `v` reports in minute `m` (minutes from Monday): spread over
/// the minute's first 45 s.
fn t_of(m: i64, v: i64) -> i64 {
    monday() + m * MINUTE + v * 100
}

/// A total's step a minute, in Wh: 150 to 390 W.
fn step(v: i64) -> f64 {
    2.5 + (v % 5) as f64
}

/// Value `v`'s reading in minute `m`: a total climbs, a changing value
/// differs from its last, a repeating value stays.
fn reading(v: i64, m: i64) -> f64 {
    if v <= TOTALS {
        (((10_000 + v * 1_000) as f64 + m as f64 * step(v)) * 10.0).round() / 10.0
    } else if v <= CHANGING {
        (20 + v % 7) as f64 + ((m * 37 + v * 11) % 200) as f64 / 100.0
    } else {
        18.5 + (v % 9) as f64
    }
}

/// Whether the fill stores value `v`'s reading of minute `m`, as the
/// history does: a changing value's every one, a repeat every 5 minutes.
fn stored(v: i64, m: i64) -> bool {
    v <= CHANGING || m % 5 == v % 5
}

/// The on/off changes of minute `m`: (value, time, state), one device after
/// another, each turned on and off in turn.
fn changes(m: i64) -> Vec<(i64, i64, i64)> {
    (0..CHANGES)
        .map(|k| {
            let i = m * CHANGES + k;
            let dev = i % ONOFF;
            (
                ONOFF_FROM + 1 + dev,
                monday() + m * MINUTE + 500 + k * 10_000,
                (i / ONOFF) % 2,
            )
        })
        .collect()
}

fn device(v: i64) -> String {
    format!("d_{:010}", v - ONOFF_FROM)
}

/// What SQLite writes for one file: each frame its commits append to the
/// log, and each page copied into the file when the log reaches
/// [`CHECKPOINT_AT`] frames (a page in the log more than once is copied
/// once); of it apart, what the hourly purge of 5-minute rows writes: its
/// frames, and the pages copied that only it put in the log since the
/// last copy.
struct Log {
    wal: PathBuf,
    /// Bytes of the log read so far.
    read: u64,
    /// The page of each frame since the last copy, and whether the purge
    /// appended it.
    pages: Vec<(u32, bool)>,
    counting: bool,
    commits: u64,
    copies: u64,
    /// By page: frames appended, and times copied into the file.
    frames: HashMap<u32, u64>,
    copied: HashMap<u32, u64>,
    /// The purge's commits, frames, and pages copied for it alone.
    purge_commits: u64,
    purge_frames: u64,
    purge_copied: u64,
}

impl Log {
    fn new(db: &Path) -> Log {
        let mut wal = db.as_os_str().to_owned();
        wal.push("-wal");
        Log {
            wal: wal.into(),
            read: 0,
            pages: Vec::new(),
            counting: false,
            commits: 0,
            copies: 0,
            frames: HashMap::new(),
            copied: HashMap::new(),
            purge_commits: 0,
            purge_frames: 0,
            purge_copied: 0,
        }
    }

    /// After a write: the frames its commit appended, and the copy into the
    /// file when the log holds [`CHECKPOINT_AT`].
    fn committed(&mut self, conn: &Connection) {
        self.appended(conn, false);
    }

    /// After a call of the purge of 5-minute rows, as [`Log::committed`].
    fn purged(&mut self, conn: &Connection) {
        self.appended(conn, true);
    }

    fn appended(&mut self, conn: &Connection, purge: bool) {
        let mut f = std::fs::File::open(&self.wal).unwrap();
        let start = self.read.max(32);
        f.seek(SeekFrom::Start(start)).unwrap();
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        let n = buf.len() as u64 / FRAME;
        for i in 0..n as usize {
            let at = i * FRAME as usize;
            let page = u32::from_be_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
            self.pages.push((page, purge));
        }
        self.read = start + n * FRAME;
        if n > 0 && self.counting {
            if purge {
                self.purge_commits += 1;
            } else {
                self.commits += 1;
            }
        }
        if self.pages.len() >= CHECKPOINT_AT {
            self.copy(conn);
        }
    }

    /// Copies the log into the file (`wal_checkpoint(TRUNCATE)`), counting
    /// each page once.
    fn copy(&mut self, conn: &Connection) {
        if self.counting && !self.pages.is_empty() {
            // Each page, and whether only the purge put it in the log.
            let mut once: HashMap<u32, bool> = HashMap::new();
            for (p, purge) in &self.pages {
                *self.frames.entry(*p).or_default() += 1;
                self.purge_frames += u64::from(*purge);
                once.entry(*p)
                    .and_modify(|only| *only &= *purge)
                    .or_insert(*purge);
            }
            for (p, only) in once {
                *self.copied.entry(p).or_default() += 1;
                self.purge_copied += u64::from(only);
            }
            self.copies += 1;
        }
        let (busy, _, _): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(busy, 0, "{}", self.wal.display());
        assert_eq!(std::fs::metadata(&self.wal).map_or(0, |m| m.len()), 0);
        self.read = 0;
        self.pages.clear();
    }

    fn bytes(&self) -> u64 {
        self.frames.values().sum::<u64>() * FRAME + self.copied.values().sum::<u64>() * PAGE
    }

    /// Of [`Log::bytes`], the purge's: its frames, and the pages it alone
    /// put in the log.
    fn purge_bytes(&self) -> u64 {
        self.purge_frames * FRAME + self.purge_copied * PAGE
    }

    /// The bytes by table (or index) of the pages, as the file's pages
    /// belong to them now; a page of none is the file's free list.
    fn by_table(&self, conn: &Connection) -> BTreeMap<String, u64> {
        let owner: HashMap<u32, String> = pages_of(conn)
            .into_iter()
            .flat_map(|(name, pages)| pages.into_iter().map(move |p| (p, name.clone())))
            .collect();
        let mut out = BTreeMap::new();
        let name = |p: &u32| owner.get(p).cloned().unwrap_or_else(|| "(free list)".into());
        for (p, n) in &self.frames {
            *out.entry(name(p)).or_default() += n * FRAME;
        }
        for (p, n) in &self.copied {
            *out.entry(name(p)).or_default() += n * PAGE;
        }
        out
    }
}

/// The pages of each table and index of a file (`dbstat`); page 1, the
/// file's header, is `sqlite_schema`'s.
fn pages_of(conn: &Connection) -> BTreeMap<String, Vec<u32>> {
    let mut st = conn.prepare("SELECT name, pageno FROM dbstat").unwrap();
    let mut out: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))
        .unwrap();
    for r in rows {
        let (name, page) = r.unwrap();
        out.entry(name).or_default().push(page);
    }
    out
}

/// Each table's bytes in its file and its rows.
fn sizes(conn: &Connection, tables: &[&str]) -> BTreeMap<String, (u64, u64)> {
    let pages = pages_of(conn);
    tables
        .iter()
        .map(|t| {
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            let mut bytes = pages.get(*t).map_or(0, |p| p.len() as u64) * PAGE;
            if *t == "activity" {
                bytes += pages.get("activity_by_device").map_or(0, |p| p.len() as u64) * PAGE;
            }
            ((*t).to_owned(), (bytes, rows as u64))
        })
        .collect()
}

/// Fills the week's file, `stats.db` and `state.db` with every row of the
/// typical home from Monday up to minute `to`, the 5-minute rows from as
/// far back as they are kept ([`crate::KEEP_HISTORY_MS`]), inserted in the
/// order of each table's key; with `on_time`, each on/off part's hours of
/// time on too.
fn fill(dbs: &mut Dbs, to: i64, on_time: bool) {
    let week = dbs.history(monday()).unwrap();
    week.execute_batch("BEGIN").unwrap();
    {
        let mut st = week
            .prepare(&format!(
                "INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3)"
            ))
            .unwrap();
        let mut sc = week
            .prepare(&format!(
                "INSERT INTO state_change (b, value_id, t, state, activity) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3, NULL)"
            ))
            .unwrap();
        let per = SAMPLE_BUCKET / MINUTE;
        for b in 0..(to + per - 1) / per {
            let minutes = b * per..((b + 1) * per).min(to);
            for v in 1..=VALUES {
                for m in minutes.clone() {
                    if stored(v, m) {
                        st.execute(params![v, t_of(m, v), reading(v, m)]).unwrap();
                    }
                }
            }
            let mut ch: Vec<(i64, i64, i64)> = minutes.flat_map(changes).collect();
            ch.sort();
            for (v, t, s) in ch {
                sc.execute(params![v, t, s]).unwrap();
            }
        }
        let mut st = week
            .prepare(&format!(
                "INSERT INTO activity (id, t, what, device, part, capability, value, data, home, h)
                 VALUES (?1, ?2, 'change', ?3, 'main', 'onoff', 'on', ?4, ?5, ?2 / {ACTIVITY_BUCKET})"
            ))
            .unwrap();
        let mut seq = 0;
        for m in 0..to {
            for (v, t, s) in changes(m) {
                seq = (seq + 1) % 1000;
                let data = if s == 1 { "true" } else { "false" };
                st.execute(params![
                    t * 1000 + seq,
                    t,
                    device(v),
                    data,
                    crate::model::FIRST_HOME
                ])
                .unwrap();
            }
        }
    }
    week.execute_batch("COMMIT").unwrap();

    // Periods that ended by minute `to`, in the order of each key.
    let end = monday() + to * MINUTE;
    let stats = &dbs.stats;
    stats.execute_batch("BEGIN").unwrap();
    for (table, col, bucket, len, from) in [
        (
            "stat_5min",
            "q",
            FIVE_BUCKET,
            5 * MINUTE,
            end - crate::KEEP_HISTORY_MS,
        ),
        ("stat_hour", "d", HOUR_BUCKET, HOUR, monday()),
    ] {
        let mut st = stats
            .prepare(&format!(
                "INSERT INTO {table} ({col}, value_id, start, mean, min, max, sum, last, n, flags)
                 VALUES (?2 / {bucket}, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)"
            ))
            .unwrap();
        let per = len / MINUTE;
        let mut q = from / bucket;
        while q * bucket < end {
            for v in 1..=VALUES {
                let mut start = q * bucket;
                while start < (q + 1) * bucket && start + len <= end {
                    let m = (start - monday()) / MINUTE + per;
                    if v <= TOTALS {
                        let sum = step(v) * per as f64;
                        st.execute(params![
                            v,
                            start,
                            None::<f64>,
                            None::<f64>,
                            None::<f64>,
                            sum,
                            reading(v, m),
                            per
                        ])
                        .unwrap();
                    } else {
                        let x = reading(v, m);
                        st.execute(params![v, start, x, x - 0.5, x + 0.5, None::<f64>, x, per])
                            .unwrap();
                    }
                    start += len;
                }
            }
            // Each on/off part's time on, half of each hour.
            if on_time && table == "stat_hour" {
                for v in ONOFF_FROM + 1..=ONOFF_FROM + ONOFF {
                    let mut start = q * bucket;
                    while start < (q + 1) * bucket && start + len <= end {
                        st.execute(params![
                            v,
                            start,
                            None::<f64>,
                            None::<f64>,
                            None::<f64>,
                            0.5,
                            None::<f64>,
                            None::<i64>
                        ])
                        .unwrap();
                        start += len;
                    }
                }
            }
            q += 1;
        }
    }
    let five = (end - 5 * MINUTE) - (end - 5 * MINUTE).rem_euclid(5 * MINUTE);
    let hour = (end - HOUR) - (end - HOUR).rem_euclid(HOUR);
    for v in 1..=TOTALS {
        stats
            .execute(
                "INSERT INTO stat_run (value_id, start, run, h_start) VALUES (?1, ?2, NULL, ?3)",
                params![v, five, hour],
            )
            .unwrap();
    }
    stats.execute_batch("COMMIT").unwrap();

    let last: Vec<_> = (1..=VALUES)
        .map(|v| {
            (
                v,
                Some(reading(v, to - 1).to_string()),
                "fresh",
                t_of(to - 1, v),
                t_of(to - 1, v),
                None,
            )
        })
        .chain((1..=ONOFF).map(|d| (ONOFF_FROM + d, Some("false".to_owned()), "fresh", end, end, None)))
        .collect();
    crate::core::write_last(dbs, last).unwrap();
}

/// What one file wrote in the count: its bytes, by table; its commits,
/// frames appended, copies of the log and pages copied; of its bytes, the
/// purge's of 5-minute rows, and the purge's commits.
struct Wrote {
    bytes: u64,
    tables: BTreeMap<String, u64>,
    commits: u64,
    frames: u64,
    copies: u64,
    copied: u64,
    purge_bytes: u64,
    purge_commits: u64,
    purge_frames: u64,
}

impl Wrote {
    fn of(l: &Log, conn: &Connection) -> Wrote {
        Wrote {
            bytes: l.bytes(),
            tables: l.by_table(conn),
            commits: l.commits,
            frames: l.frames.values().sum(),
            copies: l.copies,
            copied: l.copied.values().sum(),
            purge_bytes: l.purge_bytes(),
            purge_commits: l.purge_commits,
            purge_frames: l.purge_frames,
        }
    }
}

/// What the three files wrote (the week's, `stats.db`, `state.db`), and
/// each table's bytes and rows in its file before and after the count, and
/// the 5-minute rows the purge deleted in it.
struct Measured {
    files: [Wrote; 3],
    before: BTreeMap<String, (u64, u64)>,
    after: BTreeMap<String, (u64, u64)>,
    dropped: u64,
    purged: u64,
}

/// The fill, then minutes through the history: `WARM` uncounted, then
/// [`HOURS`] counted, written every [`FLUSH_EVERY`] as the core writes
/// them (`write_last`, then `History::write`), with the purge of 5-minute
/// rows once an hour as the core runs it, each file's log copied at
/// [`CHECKPOINT_AT`] frames. With `on_time`, the on/off parts count their
/// time on as an estimated part's do ([`History::on_time`]), from
/// [`ONOFF_PERIOD`] before those minutes: each has changed once by then, so
/// each counts every hour of the count.
fn measure(dbs: &mut Dbs, on_time: bool) -> Measured {
    let week_path = dbs
        .dir
        .join("history")
        .join(format!("{}.db", crate::db::week_name(monday())));
    let off = "PRAGMA wal_autocheckpoint = 0";
    dbs.history(monday()).unwrap().execute_batch(off).unwrap();
    dbs.state.execute_batch(off).unwrap();
    dbs.stats.execute_batch(off).unwrap();
    let counted = (FILL_DAYS * DAY / MINUTE) - WARM;
    fill(dbs, counted, on_time);
    let mut logs = [
        Log::new(&week_path),
        Log::new(&dbs.dir.join("stats.db")),
        Log::new(&dbs.dir.join("state.db")),
    ];
    let copy_all = |dbs: &mut Dbs, logs: &mut [Log; 3]| {
        logs[0].copy(dbs.history(monday()).unwrap());
        logs[1].copy(&dbs.stats);
        logs[2].copy(&dbs.state);
    };
    copy_all(dbs, &mut logs);
    let tables = |dbs: &mut Dbs| {
        let mut out = sizes(
            dbs.history(monday()).unwrap(),
            &["sample", "state_change", "activity"],
        );
        out.extend(sizes(&dbs.stats, &["stat_5min", "stat_hour", "stat_run"]));
        out
    };

    let mut h = History::default();
    if on_time {
        for m in counted - WARM - ONOFF_PERIOD..counted - WARM {
            for (v, t, s) in changes(m) {
                h.on_time(v, t, OnInput::On(Some(s == 1)));
            }
        }
    }
    let mut last: BTreeMap<i64, (Option<String>, i64, i64)> = BTreeMap::new();
    let mut since: HashMap<i64, (String, i64)> = HashMap::new();
    let mut before = BTreeMap::new();
    let mut purged = 0;
    let flush_every = FLUSH_EVERY / MINUTE;
    for m in counted - WARM..counted + HOURS * 60 {
        if m == counted {
            // The count starts with every log copied into its file.
            copy_all(dbs, &mut logs);
            for l in &mut logs {
                l.counting = true;
            }
            before = tables(dbs);
        }
        for v in 1..=VALUES {
            // A repeating value's first report: a fifth of them in each of
            // the first minutes, so that a fifth is stored each minute.
            if v > CHANGING && m < counted - WARM + v % 5 {
                continue;
            }
            let kind = if v <= TOTALS {
                StatKind::Total(TotalRule::of(Some("watt_hour"), false, false))
            } else {
                StatKind::Measurement
            };
            let (t, x) = (t_of(m, v), reading(v, m));
            h.number(v, t, Some(x), Some(kind));
            let data = x.to_string();
            let s = match since.get(&v) {
                Some((d, s)) if *d == data => *s,
                _ => t,
            };
            since.insert(v, (data.clone(), s));
            last.insert(v, (Some(data), t, s));
        }
        for (v, t, s) in changes(m) {
            h.state(v, t, s, None);
            if on_time {
                h.on_time(v, t, OnInput::On(Some(s == 1)));
            }
            let on = json!(s == 1);
            h.activity(
                t,
                "change",
                (Some(&device(v)), Some("main"), Some("onoff"), Some("on")),
                Some(&on),
                None,
                None,
                None,
                crate::model::FIRST_HOME,
            );
            last.insert(v, (Some(on.to_string()), t, t));
        }
        if (m + 1 - (counted - WARM)) % flush_every == 0 {
            let now = monday() + (m + 1) * MINUTE;
            let rows = std::mem::take(&mut last)
                .into_iter()
                .map(|(v, (d, at, s))| (v, d, "fresh", at, s, None))
                .collect();
            crate::core::write_last(dbs, rows).unwrap();
            logs[2].committed(&dbs.state);
            let pending = h.take(false, now);
            let (batch, pending) = h.hold(pending, now);
            let w = History::write(&pending, dbs, now);
            h.done(batch, w).unwrap();
            logs[0].committed(dbs.history(monday()).unwrap());
            logs[1].committed(&dbs.stats);
        }
        // Once an hour, as the core's loop runs it: the 5-minute rows older
        // than they are kept, a 15-minute bucket of every value a call.
        if m >= counted && (m + 1 - counted) % 60 == 0 {
            let cutoff = monday() + (m + 1) * MINUTE - crate::KEEP_HISTORY_MS;
            while let Some(n) = dbs.purge_stat_5min(cutoff).unwrap() {
                purged += n as u64;
                logs[1].purged(&dbs.stats);
            }
        }
    }
    copy_all(dbs, &mut logs);
    let after = tables(dbs);
    Measured {
        files: [
            Wrote::of(&logs[0], dbs.history(monday()).unwrap()),
            Wrote::of(&logs[1], &dbs.stats),
            Wrote::of(&logs[2], &dbs.state),
        ],
        before,
        after,
        dropped: h.dropped,
        purged,
    }
}

/// What history writes a day for the plan's typical home, in SQLite's
/// bytes: three days filled in the order of the keys (the 5-minute rows as
/// far back as they are kept), then 12 hours of readings through the
/// history, written every 2 minutes, with the hourly purge of 5-minute
/// rows; each file's frames appended to its log by each commit, and its
/// distinct pages copied into the file at each copy of 256 frames. Apart,
/// on a line of its own and outside the bounds: what the same home writes
/// more when its 100 on/off parts count their time on, counted on a
/// second folder beside the first.
#[tokio::test]
async fn what_history_writes() {
    let started = Instant::now();
    let dirs = [0, 1]
        .map(|_| std::env::temp_dir().join(format!("homesm-history-bytes-{}", homesm_base::ids::random(8))));
    let dbs = dirs.clone().map(|d| crate::db::Db::open(&d).unwrap());
    let (r, timed) = tokio::join!(
        dbs[0].call(|dbs| Ok(measure(dbs, false))),
        dbs[1].call(|dbs| Ok(measure(dbs, true)))
    );
    let (r, timed) = (r.unwrap(), timed.unwrap());
    let day = |b: u64| b * 24 / HOURS as u64;
    let mb = |b: u64| day(b) as f64 / 1e6;
    println!(
        "what history writes a day: {VALUES} values with statistics, {TOTALS} of them totals, {CHANGING} changing at every report, the rest stored every 5 minutes; {CHANGES} on/off changes a minute; written every {} minutes",
        FLUSH_EVERY / MINUTE
    );
    let names = [
        format!("history/{}.db", crate::db::week_name(monday())),
        "stats.db".to_owned(),
        "state.db, the last known readings".to_owned(),
    ];
    for (file, w) in names.iter().zip(&r.files) {
        println!(
            "  {file}: {:.1} MB a day ({} bytes): {} commits a day, {:.1} frames each; {} copies of the log a day, {:.1} pages each",
            mb(w.bytes),
            day(w.bytes),
            day(w.commits),
            (w.frames - w.purge_frames) as f64 / w.commits.max(1) as f64,
            day(w.copies),
            w.copied as f64 / w.copies.max(1) as f64,
        );
        for (t, b) in &w.tables {
            let t = if t == "sqlite_schema" {
                "page 1: the file's header and its schema"
            } else {
                t
            };
            println!("    {t}: {:.2} MB", mb(*b));
        }
    }
    let [week, stats, state] = &r.files;
    println!(
        "  of stats.db, the hourly purge of 5-minute rows: {:.1} MB a day ({} bytes): {} calls a day, {:.1} frames each, {} rows deleted a day",
        mb(stats.purge_bytes),
        day(stats.purge_bytes),
        day(stats.purge_commits),
        stats.purge_frames as f64 / stats.purge_commits.max(1) as f64,
        day(r.purged),
    );
    println!(
        "  history and statistics: {:.1} MB a day; with the last known readings {:.1} MB",
        mb(week.bytes + stats.bytes),
        mb(week.bytes + stats.bytes + state.bytes)
    );
    for (t, (bytes, rows)) in &r.after {
        let (b0, r0) = r.before.get(t).copied().unwrap_or_default();
        // The purge deletes as many 5-minute rows as are written.
        let purged = if t == "stat_5min" { r.purged } else { 0 };
        let grown = (rows + purged).saturating_sub(r0);
        if grown > 0 && purged > 0 {
            println!(
                "  {t}: {} rows a day, as many deleted, {:.1} bytes a row in the file",
                day(grown),
                *bytes as f64 / *rows as f64
            );
        } else if grown > 0 {
            println!(
                "  {t}: {} rows a day, {:.1} bytes a row as written, {:.1} in the file",
                day(grown),
                bytes.saturating_sub(b0) as f64 / grown as f64,
                *bytes as f64 / *rows as f64
            );
        }
    }
    let more = |i: usize| timed.files[i].bytes.saturating_sub(r.files[i].bytes);
    let grown = |m: &Measured| m.after["stat_hour"].1 - m.before["stat_hour"].1;
    let hours_on = grown(&timed).saturating_sub(grown(&r));
    println!(
        "  apart, time on of the {ONOFF} on/off parts: {:.1} MB a day more ({} bytes): stats.db {:.1} MB, the week's file {:.1} MB, state.db {:.1} MB; {} hours of time on a day",
        mb(more(0) + more(1) + more(2)),
        day(more(0) + more(1) + more(2)),
        mb(more(1)),
        mb(more(0)),
        mb(more(2)),
        day(hours_on)
    );
    println!("  measured in {:.1} s", started.elapsed().as_secs_f64());
    assert_eq!((r.dropped, timed.dropped), (0, 0));
    assert_eq!(day(hours_on), (ONOFF * 24) as u64, "each part's every hour");
    // The rows of the typical home, a day: every one written.
    let rows = |t: &str| {
        let (_, after) = r.after[t];
        day(after + if t == "stat_5min" { r.purged } else { 0 } - r.before[t].1)
    };
    assert_eq!(
        rows("sample"),
        (CHANGING * 1440 + (VALUES - CHANGING) * 288) as u64
    );
    assert_eq!(rows("state_change"), (CHANGES * 1440) as u64);
    assert_eq!(rows("activity"), (CHANGES * 1440) as u64);
    assert_eq!(rows("stat_5min"), (VALUES * 288) as u64);
    assert_eq!(day(r.purged), (VALUES * 288) as u64, "as many as are written");
    assert_eq!(rows("stat_hour"), (VALUES * 24) as u64);
    for (what, now, first) in [
        ("the week's file", day(week.bytes), FIRST_WEEK),
        ("stats.db", day(stats.bytes), FIRST_STATS),
        ("state.db's last known readings", day(state.bytes), FIRST_LAST),
    ] {
        assert!(now > 0, "{what}");
        assert!(
            now * 10 <= first * 11,
            "{what}: {now} bytes a day, more than 10 % over {first}"
        );
    }
    drop(dbs);
    for d in dirs {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// What an activity entry holds in memory: itself and its texts, each text
/// as the allocator gives it, rounded up to 8 bytes.
fn entry_bytes(a: &ActivityRow) -> usize {
    let text = |s: &String| s.capacity().div_ceil(8) * 8;
    std::mem::size_of::<ActivityRow>()
        + text(&a.what)
        + [
            &a.device,
            &a.part,
            &a.capability,
            &a.value,
            &a.data,
            &a.outcome,
            &a.cause_by,
            &a.cause_id,
            &a.parent,
            &a.text,
            &a.home,
        ]
        .into_iter()
        .flatten()
        .map(text)
        .sum::<usize>()
}

/// What a batch holds in memory: the places its lists hold (as they grew),
/// and its activity entries' texts.
fn batch_bytes(p: &Pending) -> usize {
    use std::mem::size_of;
    p.samples.capacity() * size_of::<(i64, i64, Option<f64>)>()
        + p.states.capacity() * size_of::<(i64, i64, i64, Option<i64>)>()
        + p.activity.capacity() * size_of::<ActivityRow>()
        + p.activity
            .iter()
            .map(|a| entry_bytes(a) - size_of::<ActivityRow>())
            .sum::<usize>()
        + p.stats.capacity() * size_of::<(bool, StatRow)>()
        + p.runs.capacity() * size_of::<Run>()
        + p.on_time.capacity() * size_of::<StatRow>()
}

/// What the buffer filling holds in memory: as [`batch_bytes`], of the
/// lists not taken yet.
fn buffer_bytes(h: &History) -> usize {
    use std::mem::size_of;
    h.samples.capacity() * size_of::<(i64, i64, Option<f64>)>()
        + h.states.capacity() * size_of::<(i64, i64, i64, Option<i64>)>()
        + h.activity.capacity() * size_of::<ActivityRow>()
        + h.activity
            .iter()
            .map(|a| entry_bytes(a) - size_of::<ActivityRow>())
            .sum::<usize>()
        + h.finished.capacity() * size_of::<(bool, StatRow)>()
        + h.runs.capacity() * size_of::<Run>()
        + h.on_rows.capacity() * size_of::<StatRow>()
}

/// 10,000 activity entries of the typical home's changes, the `k`th
/// 10,000 of them.
fn entries(h: &mut History, k: i64) {
    for i in k * MAX_PENDING as i64..(k + 1) * MAX_PENDING as i64 {
        change_entry(h, monday() + i * 100, ONOFF_FROM + 1 + i % ONOFF, i % 2 == 0);
    }
}

/// The typical home's change of an on/off value, as the core records it.
fn change_entry(h: &mut History, t: i64, v: i64, on: bool) {
    let cause = homesm_base::Cause::new(homesm_base::CauseBy::Device, device(v));
    h.activity(
        t,
        "change",
        (Some(&device(v)), Some("main"), Some("onoff"), Some("on")),
        Some(&json!(on)),
        None,
        Some(&cause),
        None,
        crate::model::FIRST_HOME,
    );
}

/// The memory budget of unwritten history in a typical home
/// (docs/targets.md, "The memory budget"): two of its largest batches.
const UNWRITTEN_BUDGET: usize = 3 * 1024 * 1024 / 10;

/// Each of the totals `values` read at `t` and again 7 days later: each
/// spreads what it counted over the hours and 5-minute periods between,
/// all of them ended at once.
fn gap(h: &mut History, values: std::ops::RangeInclusive<i64>, t: i64) {
    let kind = || StatKind::Total(TotalRule::of(Some("watt_hour"), false, false));
    for v in values.clone() {
        h.number(v, t, Some(10_000.0), Some(kind()));
    }
    for v in values {
        h.number(
            v,
            t + MAX_SPREAD,
            Some(10_000.0 + 7.0 * 24.0 * 50.0),
            Some(kind()),
        );
    }
}

/// What history not yet written holds in memory (docs/targets.md, "The
/// memory budget"): each
/// kind of entry's bytes; the typical home's batches of 2 minutes over two
/// hours, the mean and the largest, two of which are the budget; and the
/// worst case at the limits: two batches of 10,000 activity entries (the
/// largest kind) or of readings, one filling and one taken; a failed write
/// of such a batch while as many wait, the moment it is given back
/// (itself, not a copy) and the buffer it is put back into; 10,000
/// summaries and 10,000 hours of time on waiting while writes fail; and a
/// failed write right after a 7-day gap of the typical home's 30 totals,
/// while 5 more totals' gap ended since: the summaries go to
/// [`MAX_FINISHED`] before the lists are put together. The lists hold no
/// room they do not use: a batch taken or put back none, a buffer filling
/// none past [`MAX_PENDING`] places.
#[test]
fn what_unwritten_history_holds() {
    use std::mem::size_of;
    let a_reading = size_of::<(i64, i64, Option<f64>)>();
    let a_change = size_of::<(i64, i64, i64, Option<i64>)>();
    let summary = size_of::<(bool, StatRow)>();
    let on_row = size_of::<StatRow>();
    let run = size_of::<Run>();
    let mut h = History::default();
    change_entry(&mut h, monday(), ONOFF_FROM + 1, true);
    let entry = entry_bytes(&h.take(false, monday() + MINUTE).activity[0]);
    println!(
        "a reading {a_reading} B, a state change {a_change} B, an activity entry of a change {entry} B ({} of it the entry's own), a summary {summary} B, an hour of time on {on_row} B, a run {run} B",
        size_of::<ActivityRow>()
    );

    // The typical home, written every 2 minutes for two hours.
    let mut h = History::default();
    let mut sizes = Vec::new();
    let every = FLUSH_EVERY / MINUTE;
    for m in 0..120 + 6 {
        for v in 1..=VALUES {
            let kind = if v <= TOTALS {
                StatKind::Total(TotalRule::of(Some("watt_hour"), false, false))
            } else {
                StatKind::Measurement
            };
            h.number(v, t_of(m, v), Some(reading(v, m)), Some(kind));
        }
        for (v, t, s) in changes(m) {
            h.state(v, t, s, None);
            change_entry(&mut h, t, v, s == 1);
        }
        if (m + 1) % every == 0 {
            let p = h.take(false, monday() + (m + 1) * MINUTE);
            // The first minutes store every value once: not counted. Each
            // batch by the summaries it holds: none, 5 minutes', an hour's.
            if m >= 6 {
                let kind = if p.stats.iter().any(|(hour, _)| *hour) {
                    2
                } else {
                    usize::from(!p.stats.is_empty())
                };
                sizes.push((kind, batch_bytes(&p)));
            }
        }
    }
    let mean = |of: &dyn Fn(usize) -> bool| {
        let s: Vec<usize> = sizes.iter().filter(|(k, _)| of(*k)).map(|(_, b)| *b).collect();
        s.iter().sum::<usize>() as f64 / s.len().max(1) as f64 / 1e3
    };
    let largest = sizes.iter().map(|(_, b)| *b).max().unwrap_or_default();
    println!(
        "the typical home's batch of 2 minutes: {:.0} KB on average; {:.0} KB with no summary, {:.0} KB with 5 minutes' summaries, {:.0} KB with an hour's too; the largest {largest} B, two of them {} B of the budget's {UNWRITTEN_BUDGET} B",
        mean(&|_| true),
        mean(&|k| k == 0),
        mean(&|k| k == 1),
        mean(&|k| k == 2),
        2 * largest
    );

    // At the limits: 10,000 activity entries filling, then taken; as many
    // readings.
    let mut h = History::default();
    entries(&mut h, 0);
    assert!(h.activity.capacity() <= MAX_PENDING, "{}", h.activity.capacity());
    let filling = buffer_bytes(&h);
    let p = h.take(false, monday() + DAY);
    assert_eq!(p.activity.capacity(), p.activity.len(), "a batch taken");
    let taken = batch_bytes(&p);
    let mut h = History::default();
    for v in 0..MAX_PENDING as i64 {
        h.number(v, monday(), Some(1.5), None);
    }
    let readings = buffer_bytes(&h) + batch_bytes(&h.take(false, monday() + DAY));
    // A write of 10,000 activity entries fails while 10,000 more wait: for
    // a moment the batch, which the write gives back itself, and the
    // buffer; then the buffer, the oldest 10,000 dropped, in the batch's
    // own list.
    let mut h = History::default();
    entries(&mut h, 0);
    let (batch, pending) = {
        let p = h.take(false, monday() + DAY);
        h.hold(p, monday() + DAY)
    };
    entries(&mut h, 1);
    let moment = batch_bytes(&pending) + buffer_bytes(&h);
    let list = pending.activity.as_ptr();
    let mut failed = Write {
        failed: Some(("full".into(), Some(i64::MIN))),
        ..Write::default()
    };
    assert!(failed.give_back(pending).is_none());
    assert!(h.done(batch, failed).is_err());
    assert_eq!((h.activity.len(), h.dropped), (MAX_PENDING, MAX_PENDING as u64));
    assert_eq!(h.activity.capacity(), MAX_PENDING, "put back");
    assert_eq!(h.activity.as_ptr(), list, "in the batch's own list, not a copy");
    let put_back = buffer_bytes(&h);
    let waiting = MAX_FINISHED * (summary + on_row);

    // A write fails right after a 7-day gap of the 30 totals, its batch
    // holding their spread rows and 10,000 activity entries, while 10,000
    // entries more wait with the spread of 5 more totals' gap, which ended
    // since, and 10,000 hours of time on. Put back, the summaries keep to
    // their limit before the lists are put together: the oldest 5-minute
    // ones go, with their runs.
    let mut h = History::default();
    gap(&mut h, 1..=TOTALS, monday());
    entries(&mut h, 0);
    let (batch, pending) = {
        let p = h.take(false, monday() + 8 * DAY);
        h.hold(p, monday() + 8 * DAY)
    };
    let spread = pending.stats.len();
    let spread_bytes = spread * summary + pending.runs.capacity() * run;
    gap(&mut h, TOTALS + 1..=TOTALS + 5, monday());
    entries(&mut h, 1);
    let ended_since = h.finished.len();
    let after_gap = batch_bytes(&pending) + buffer_bytes(&h) + MAX_FINISHED * on_row;
    let dropped = h.dropped;
    let mut failed = Write {
        failed: Some(("full".into(), Some(i64::MIN))),
        ..Write::default()
    };
    assert!(failed.give_back(pending).is_none());
    assert!(h.done(batch, failed).is_err());
    assert_eq!(h.finished.len(), MAX_FINISHED, "kept to the limit");
    assert_eq!(h.finished.capacity(), MAX_FINISHED, "no room it does not use");
    let summaries_dropped = spread + ended_since - MAX_FINISHED;
    assert!(h.dropped - dropped >= summaries_dropped as u64);
    let five: HashSet<(i64, i64)> = h
        .finished
        .iter()
        .filter(|(hour, _)| !*hour)
        .map(|(_, r)| (r.value_id, r.start))
        .collect();
    assert!(
        h.runs.iter().all(|r| five.contains(&(r.value_id, r.start))),
        "no run without its row"
    );
    // The oldest 5-minute rows went first: every hourly row of the gap stays.
    assert_eq!(
        h.finished.iter().filter(|(hour, _)| *hour).count(),
        (TOTALS as usize + 5) * 7 * 24
    );
    let after_gap_back = buffer_bytes(&h) + MAX_FINISHED * on_row;
    println!(
        "at the limits: 10,000 activity entries {:.1} MB filling, {:.1} MB taken, two batches {:.1} MB; two of readings {:.2} MB; a failed write of 10,000 entries while as many wait {:.1} MB for a moment, then the buffer {:.1} MB; 10,000 summaries and 10,000 hours of time on waiting while writes fail {:.1} MB, {:.1} MB in all; a 7-day gap of {TOTALS} totals spread {:.1} MB ({} rows a total); a failed write right after it while 5 more totals' gap waits {:.1} MB for a moment, then the buffer {:.1} MB, its {} summaries kept to {MAX_FINISHED}",
        filling as f64 / 1e6,
        taken as f64 / 1e6,
        (filling + taken) as f64 / 1e6,
        readings as f64 / 1e6,
        moment as f64 / 1e6,
        put_back as f64 / 1e6,
        waiting as f64 / 1e6,
        (filling + taken + waiting) as f64 / 1e6,
        spread_bytes as f64 / 1e6,
        spread / TOTALS as usize,
        after_gap as f64 / 1e6,
        after_gap_back as f64 / 1e6,
        spread + ended_since
    );
    // The figures of docs/targets.md, so that a change of them is seen.
    assert_eq!((a_reading, a_change), (32, 40));
    assert!(2 * largest <= UNWRITTEN_BUDGET, "two of {largest} B");
    assert!(filling + taken < 8_000_000, "{}", filling + taken);
    assert!(moment < 8_000_000, "{moment}");
    assert!(filling + taken + waiting < 11_000_000);
    assert!(after_gap < 21_000_000, "{after_gap}");
}
