//! The core's SQLite files (architecture.md, "Storage") and the one thread
//! that writes them. Every database call runs on that thread: the async
//! side sends a closure and awaits its answer.
//!
//! Files in the data folder:
//! - `home.db`: what the home is (places, people, tokens, the clients and
//!   connections of AI assistants that signed in from away, modules, devices,
//!   the parts of replaced devices and their replacements, values' numbers,
//!   automation documents, notifications, lists' kinds, items and what
//!   they remember, a building's
//!   homes and memberships, the rooms of radios and the homes of networks,
//!   each home's chat settings and each person's own, `chat_home` and
//!   `chat_person`, a row only once written; no message, member or mark)
//!   and the record
//!   of changes. Full durability: a change is on disk before it is confirmed.
//! - `secrets.db`: what must not be read from a copy of `home.db` alone:
//!   the second step of each person who signs in with one (its secret, the
//!   hashes of its recovery codes) and the tokens of the links this home
//!   holds to other homes. Readable only by the core's own user.
//! - `state.db`: the last known reading of every value, written in batches.
//! - `history/<year>-W<week>.db`: samples, state changes and activity, one
//!   file per ISO week, written in batches; old weeks are deleted whole.
//!   Each table's key starts with a bucket of time ([`HISTORY_TABLES`]).
//! - `stats.db`: 5-minute and hourly summaries, keyed by a bucket of time
//!   first ([`STATS_TABLES`]), and where each total's newest rows are
//!   (`stat_run`); the 5-minute ones are kept as long as history and
//!   deleted by the hourly purge in batches.
//! - `list-photos/<item>`: the photo of a list's item, a file each
//!   (`lists::more`), written whole, in every backup.
//! - `chat/<home>/chat.db`, with `chat/<home>/pictures/` beside it: one
//!   folder for each home that turned chat on (architecture.md, "Inside a
//!   chat file"). Opened when used, by the writer, at most
//!   [`MAX_CHAT_OPEN`] at once, the one used longest ago closed for
//!   another; full durability, a small cache. Its tables are
//!   [`CHAT_TABLES`]. A home that never turned chat on has no folder.
//!
//! `stats.db` and the history files are upgraded at start to the layouts
//! this program writes, before the writer opens them ([`upgrade`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::{Connection, OpenFlags, params};
use tokio::sync::oneshot;

use crate::model::{DeviceRec, ValueKey};

mod line;
#[cfg(test)]
mod plans;
pub(crate) mod upgrade;

/// The format of `home.db` this program writes. Upgrades from older
/// formats are steps in [`migrate_home`], one after another. Format 2: a
/// person may have no sign-in (`person.user` and `password_hash` may be
/// empty) and has a colour. Format 3: every device, document, screen, tool's
/// token and change has its home. Format 4: a building's homes (`home`),
/// memberships (`membership`) and installation rights (`person.installation`).
/// Format 5: groups of people (`person_group`) and who is in which
/// (`group_member`); a person's rights are their own besides their group's.
/// Format 6: a person may be in several groups of a home (`group_member`
/// keyed by home, person and group). Format 7: a group may sit inside
/// another (`person_group.parent`). Format 8: lists have a kind
/// (`list`), items who added and ticked them off, a position and when they
/// last changed, and what a list remembers is kept (`list_remembered`).
/// Format 9: a person's presence settings say whether their own phone says
/// where they are and whether they show on the map (`person_presence.position`),
/// and each home's zones for people are kept (`zones`). Format 10: calendars
/// have an owner, the people they are for, levels, grants, a colour, a mark,
/// whether they are trusted, a synced one's interval between reads, what
/// their owner shares and a change counter with tombstones of removed
/// events (`calendar_tombstone`); a synced event's people, colour,
/// place's point, icon, star and linked lists are the core's own
/// (`calendar_synced`); events have an icon, a star and linked lists of
/// HomeSM's own, their own time zone, an end's zone, a place with its
/// point and zone,
/// people, tags, colour, status, busy and private flags, reminders, a
/// holiday-aware repeat, changed occurrences, attendees, when and by whom
/// they were made and changed, their sequence, the rule that wrote them,
/// their copies in other calendars and the counter of their last change;
/// the places events were given are kept (`calendar_place`, the last 50 of
/// a home); each person keeps their calendar view (`calendar_view`), and a household
/// whether a calendar may set its holiday by itself. Format 11: a token
/// keeps whether its connections from outside agreed a post-quantum key
/// exchange (`token.pq`: 0 from the first that did not, 1 while every one
/// did, or null while it was never
/// used from outside). Format 12: energy is a switch of each home
/// (`energy_home`, a row for each home with energy on); the upgrade leaves
/// a mark by which the next load turns it on for each home that had energy
/// in use (energy/switch.rs). Format 13: how HomeSM shows things to a
/// person (`person.region`), their language and the calendar's first day of
/// the week among it. Format 14: whether a home's or a person's holidays
/// take in the school holidays (`holiday_area.school`).
pub const HOME_FORMAT: i64 = 14;
/// The format of history files this program writes and reads
/// ([`HISTORY_TABLES`]); a file of an older format is upgraded at start
/// ([`upgrade`]), and one that is not at this format is neither written
/// nor read. Format 2 gave activity entries their home (`activity.home`);
/// format 3 leads each key with a bucket of time.
pub const HISTORY_FORMAT: i64 = 3;
/// The format of `stats.db` this program writes ([`STATS_TABLES`]); a file
/// made before it had one is upgraded at start, and a newer one stops it.
/// Format 2: the energy day rollup's tables ([`ENERGY_TABLES`]), added to a
/// file of format 1 at start.
pub const STATS_FORMAT: i64 = 2;
/// A `sample` or `state_change` row's bucket (`b`) is its time divided by
/// this, truncated: 10 minutes. SQL computes it in every write
/// (`?2 / 600000`); Rust computes ranges for reads with the same `/`.
pub const SAMPLE_BUCKET: i64 = 10 * homesm_base::time::MINUTE;
/// An activity entry's hour (`activity.h`), as [`SAMPLE_BUCKET`].
pub const ACTIVITY_BUCKET: i64 = homesm_base::time::HOUR;
/// A 5-minute row's bucket (`q`), from its `start`: 15 minutes.
pub const FIVE_BUCKET: i64 = 15 * homesm_base::time::MINUTE;
/// An hourly row's bucket (`d`), from its `start`: a day.
pub const HOUR_BUCKET: i64 = homesm_base::time::DAY;
/// The tables of a history file at [`HISTORY_FORMAT`]. Each key starts
/// with time, so that a batch's rows go to the pages at the end of each
/// table, not to a page of every value; the bucket columns have no
/// default, so an older program's insert fails rather than writes a row
/// into bucket 0. The index of a device's entries keeps its name.
pub const HISTORY_TABLES: &str = "
    CREATE TABLE sample (
        b INTEGER NOT NULL, value_id INTEGER NOT NULL, t INTEGER NOT NULL, v REAL,
        PRIMARY KEY (b, value_id, t)) WITHOUT ROWID;
    CREATE TABLE state_change (
        b INTEGER NOT NULL, value_id INTEGER NOT NULL, t INTEGER NOT NULL, state INTEGER NOT NULL,
        activity INTEGER, PRIMARY KEY (b, value_id, t)) WITHOUT ROWID;
    CREATE TABLE activity (
        id INTEGER PRIMARY KEY, t INTEGER NOT NULL, what TEXT NOT NULL,
        device TEXT, part TEXT, capability TEXT, value TEXT, data TEXT,
        outcome TEXT, cause_by TEXT, cause_id TEXT, parent TEXT, text TEXT, home TEXT,
        h INTEGER NOT NULL);
    CREATE INDEX activity_by_device ON activity (h, device);
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);";
/// The tables of `stats.db` at [`STATS_FORMAT`], keyed by a bucket of
/// time first as [`HISTORY_TABLES`] are. `stat_run` is where each total's
/// newest rows are: the newest 5-minute row's start and the run at its end
/// (`start`, `run`), and the newest hourly row's start (`h_start`), each
/// NULL for none; and where its oldest hourly rows can be (`h_first`, no
/// later than the oldest start of its hourly rows ever written; NULL for
/// none written).
pub const STATS_TABLES: &str = "
    CREATE TABLE stat_5min (
        q INTEGER NOT NULL, value_id INTEGER NOT NULL, start INTEGER NOT NULL,
        mean REAL, min REAL, max REAL, sum REAL, last REAL,
        n INTEGER, flags INTEGER NOT NULL DEFAULT 0, high REAL,
        PRIMARY KEY (q, value_id, start)) WITHOUT ROWID;
    CREATE TABLE stat_hour (
        d INTEGER NOT NULL, value_id INTEGER NOT NULL, start INTEGER NOT NULL,
        mean REAL, min REAL, max REAL, sum REAL, last REAL,
        n INTEGER, flags INTEGER NOT NULL DEFAULT 0, high REAL,
        PRIMARY KEY (d, value_id, start)) WITHOUT ROWID;
    CREATE TABLE stat_run (
        value_id INTEGER PRIMARY KEY, start INTEGER, run TEXT, h_start INTEGER, h_first INTEGER);
    CREATE TABLE energy_day (
        day INTEGER NOT NULL, home TEXT NOT NULL, doc BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE energy_profile (
        day INTEGER NOT NULL, home TEXT NOT NULL, doc BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE energy_redo (home TEXT PRIMARY KEY, from_day INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE energy_import (value_id INTEGER PRIMARY KEY, own_first INTEGER NOT NULL, doc TEXT NOT NULL);
    CREATE TABLE energy_sum (
        day INTEGER NOT NULL, home TEXT NOT NULL, format INTEGER NOT NULL,
        top_hour INTEGER, top_hour_wh REAL, top_quarter INTEGER, top_quarter_wh REAL,
        peak_quarter INTEGER, peak_quarter_wh REAL, sum BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE energy_month (
        month INTEGER NOT NULL, home TEXT NOT NULL, format INTEGER NOT NULL,
        top1 INTEGER, top1_wh REAL, top2 INTEGER, top2_wh REAL, top3 INTEGER, top3_wh REAL,
        top_quarter INTEGER, top_quarter_wh REAL, peak_quarter INTEGER, peak_quarter_wh REAL,
        sum BLOB NOT NULL,
        PRIMARY KEY (month, home)) WITHOUT ROWID;
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);";
/// Tables of `stats.db` added within its format, made at each start where a
/// file lacks them: each meter's history brought in (energy/brought.rs),
/// the charging sessions (energy/sessions.rs), each closed day's summary
/// beside its document, and each closed month's summary (energy/days.rs).
pub const ADDED_STATS: &str = "
    CREATE TABLE IF NOT EXISTS energy_import (
        value_id INTEGER PRIMARY KEY, own_first INTEGER NOT NULL, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS energy_sum (
        day INTEGER NOT NULL, home TEXT NOT NULL, format INTEGER NOT NULL,
        top_hour INTEGER, top_hour_wh REAL, top_quarter INTEGER, top_quarter_wh REAL,
        peak_quarter INTEGER, peak_quarter_wh REAL, sum BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_month (
        month INTEGER NOT NULL, home TEXT NOT NULL, format INTEGER NOT NULL,
        top1 INTEGER, top1_wh REAL, top2 INTEGER, top2_wh REAL, top3 INTEGER, top3_wh REAL,
        top_quarter INTEGER, top_quarter_wh REAL, peak_quarter INTEGER, peak_quarter_wh REAL,
        sum BLOB NOT NULL,
        PRIMARY KEY (month, home)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_session (
        home TEXT NOT NULL, device TEXT NOT NULL, part TEXT NOT NULL, start INTEGER NOT NULL,
        end_at INTEGER, doc TEXT,
        PRIMARY KEY (home, device, part, start)) WITHOUT ROWID;";
/// The day rollup's tables of `stats.db` (energy/days.rs), as format 2
/// added them: each closed local day's document and profile of each home,
/// keyed by the day, then the home, and each home's mark of the days that
/// wait to be made again.
pub const ENERGY_TABLES: &str = "
    CREATE TABLE energy_day (
        day INTEGER NOT NULL, home TEXT NOT NULL, doc BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE energy_profile (
        day INTEGER NOT NULL, home TEXT NOT NULL, doc BLOB NOT NULL,
        PRIMARY KEY (day, home)) WITHOUT ROWID;
    CREATE TABLE energy_redo (home TEXT PRIMARY KEY, from_day INTEGER NOT NULL) WITHOUT ROWID;";
/// What a history file that is not at [`HISTORY_FORMAT`] answers when it
/// is opened to be written ([`Dbs::history_named`]): an error of its own,
/// so that a writer can tell it from a failed write ([`is_not_current`]).
pub const NOT_CURRENT: &str = "a history file not at the current format";

/// Whether an error is [`NOT_CURRENT`]'s.
pub fn is_not_current(e: &str) -> bool {
    e.contains(NOT_CURRENT)
}

/// `IN` the buckets `lo` to `hi` (SQL expressions), one seek each: a value's
/// rows in a range are read bucket by bucket, in the key's order, with no
/// sort before a `LIMIT`. A range whose `lo` is past its `hi` still lists
/// `lo`; the readers skip such a range themselves.
pub fn buckets(lo: &str, hi: &str) -> String {
    format!(
        "(WITH RECURSIVE bk(x) AS (SELECT {lo} UNION ALL SELECT x + 1 FROM bk WHERE x < {hi}) SELECT x FROM bk)"
    )
}

/// [`buckets`] within those `table` holds in `col` (two seeks): a range far
/// beyond the rows lists no bucket that cannot hold one, and an empty table
/// none.
pub fn buckets_within(table: &str, col: &str, lo: &str, hi: &str) -> String {
    format!(
        // A statement of SQL laid out with the source's line ends, inside
        // the parentheses of `IN`.
        // text-spaces: meant
        "(WITH RECURSIVE r(lo, hi) AS (SELECT max({lo}, (SELECT min({col}) FROM {table})), min({hi}, (SELECT max({col}) FROM {table}))),
          bk(x) AS (SELECT lo FROM r UNION ALL SELECT x + 1 FROM bk, r WHERE x < r.hi)
          SELECT x FROM bk)"
    )
}
/// SQLite page cache per connection, in KiB (negative cache_size). Five
/// connections stay within the 3 MiB of the memory budget (docs/targets.md).
const CACHE_KIB: i64 = 512;
/// Jobs that wait for the writer thread before a call waits for a place (db/line.rs).
pub(crate) const QUEUE: usize = 1024;
/// `secrets.db` holds a few rows: a small cache, within the 3 MiB.
const SECRETS_CACHE_KIB: i64 = 64;
/// The format of `secrets.db`.
pub const SECRETS_FORMAT: i64 = 1;
/// The format of a chat file this program writes ([`CHAT_TABLES`]).
pub const CHAT_FORMAT: i64 = 1;
/// Chat files open at once: a building's busiest homes. A fifth closes the
/// one used longest ago (architecture.md, "Inside a chat file").
pub const MAX_CHAT_OPEN: usize = 4;
/// The page cache of a chat file's connection, in KiB, writing or reading:
/// 4 writing and 2 reading take 384 KiB of the 3 MiB all files share.
pub const CHAT_CACHE_KIB: i64 = 64;
/// The page cache of the connection a CSV being sent keeps to a week's
/// file between two calls of the writer, in KiB, as a chat file's reader's
/// ([`open_week_read_lean`]).
pub const CSV_CACHE_KIB: i64 = 64;
/// Statements `home.db`'s connection keeps prepared (rusqlite's cache, the
/// one used longest ago dropped for a new one). A plain change of the home
/// runs 12 (`PATCH /people/{id}`: the person and their groups read before
/// and after, 3, the change, and the record of changes' 8,
/// `changes::record`), which this holds with room for a request's own
/// between two changes; each statement kept holds about 1 to 5 KiB of
/// SQLite's memory for as long as the core runs.
pub const HOME_STATEMENTS: usize = 16;
/// Statements a chat file's writing connection keeps prepared. A message's
/// round is 9 (its step and what the writer tells the connections after
/// it), and a person's overview read between two messages brings 5 or 6
/// more. With 8 kept every message prepares its round anew (20 statements
/// prepared a round with the overview's, and 19 % more processor time a
/// message on the PC than with 16); with 12 an overview read pushes half
/// the round out (12 a round); with 16 none of the round (8.5 a round,
/// all of them the overview's own); in a stream of messages alone 12 and
/// 16 cost the same (tests_budget.rs,
/// `the_chat_files_connection_at_three_statement_caches`, and the bench).
/// They count among the file's memory: at 16, 71 KB of the
/// 150 KB SQLite holds for the connection with its pages (66 KB) and its
/// schema (13 KB); at 12, 56 KB of 135 KB; at 8, 46 KB of 125 KB.
pub const CHAT_STATEMENTS: usize = 16;
/// Statements the core's other files keep prepared (`state.db`, `stats.db`,
/// `secrets.db`, the history's weeks): a few writes each, made in batches;
/// rusqlite's own number. A file opened for one read and closed after it
/// ([`open_read`], [`open_chat_read`]) keeps rusqlite's too: its cache ends
/// with it.
const FILE_STATEMENTS: usize = 16;
/// The characters of a chat file's epoch (`ChatSettings.epoch`).
pub const EPOCH_LEN: usize = 16;

/// Runs a statement from `conn`'s cache of prepared statements: prepared
/// the first time, kept for the next ([`HOME_STATEMENTS`],
/// [`CHAT_STATEMENTS`]). For the statements run for every message or
/// change, which `Connection::execute` would prepare anew each time.
pub fn exec_cached<P: rusqlite::Params>(conn: &Connection, sql: &str, p: P) -> rusqlite::Result<usize> {
    conn.prepare_cached(sql)?.execute(p)
}

/// [`exec_cached`] for a statement that reads one row.
pub fn row_cached<T, P, F>(conn: &Connection, sql: &str, p: P, f: F) -> rusqlite::Result<T>
where
    P: rusqlite::Params,
    F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    conn.prepare_cached(sql)?.query_row(p, f)
}
/// The marker a restore leaves beside a chat file it brought back
/// (`chat/<home>/restored`, backup.rs): the next open gives the file a new
/// epoch and removes it.
pub const CHAT_RESTORED: &str = "restored";

pub struct Dbs {
    pub dir: PathBuf,
    pub home: Connection,
    pub secrets: Connection,
    pub state: Connection,
    pub stats: Connection,
    /// Open history files by week name, at most two (this week and last).
    history: HashMap<String, Connection>,
    /// Open chat files by home, at most [`MAX_CHAT_OPEN`]; reached only
    /// through [`Dbs::chat`].
    chat: HashMap<String, ChatFile>,
    /// How many chat files are open, for [`Db::chat_files_open`].
    chat_open: Arc<AtomicUsize>,
    /// The weeks whose files the hourly purge could not delete yet (one a
    /// reader holds open, which Windows does not delete), said once each
    /// ([`Dbs::purge_history`]).
    pub(crate) unremoved: HashSet<String>,
}

/// What a purge of history files did ([`Dbs::purge_history`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Purged {
    /// The weeks whose files went.
    pub removed: Vec<String>,
    /// The weeks whose files could not be deleted, each with why, not said
    /// before: each is tried again at the next purge.
    pub failed: Vec<(String, String)>,
}

/// A home's chat file, open on the writer.
pub struct ChatFile {
    pub conn: Connection,
    /// The file's own id (`meta.epoch`), read when it was opened.
    pub epoch: String,
    /// When chat last read or wrote it, ms: an idle file is closed.
    used: i64,
    /// What chat holds with the open file: its conversations' counters,
    /// dropped when it closes (chat/held.rs).
    pub held: crate::chat::held::Held,
    /// A restore brought the file back and this open gave it its new
    /// epoch: chat tells the home's pages to load again
    /// (`chat::members::on_file`), which takes it back to false.
    pub restored: bool,
}

impl ChatFile {
    /// Before the file closes: what it holds to write is written.
    fn before_close(&mut self, now: i64) {
        if let Err(e) = self.held.flush(&self.conn, now) {
            tracing::warn!("chat: what a file held was not written before it closed: {e}");
        }
    }
}

/// Makes `state.db`'s table of the newest times values have had
/// (`crate::model::Model::ahead`) where it is not there, filled in the same
/// transaction from the last known values, at `now`: a file that had no
/// such table was written by a program that kept none, and the history it
/// wrote may hold a value's rows after its last known time (the empty
/// readings stored while a value kept its last one, a reading that came
/// late, which takes a state's last change back as well). Each value's
/// newest report time and newest change are then taken as `now`, which no
/// stored row is after, so that the walk for its newest stored reading or
/// change starts no earlier than that row; each entry goes at the first
/// start after its value has reported again, for a state after it has
/// changed. Until then a state's walk goes down from the moment asked for.
fn add_ahead(state: &Connection, now: i64) -> rusqlite::Result<()> {
    let tx = state.unchecked_transaction()?;
    if upgrade::table_names(&tx, "main")?.contains("ahead") {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE ahead (
            value_id INTEGER PRIMARY KEY, at INTEGER NOT NULL, since INTEGER NOT NULL
         ) WITHOUT ROWID;",
    )?;
    tx.execute(
        "INSERT INTO ahead (value_id, at, since) SELECT value_id, max(at, ?1), max(since, ?1) FROM last",
        [now],
    )?;
    tx.commit()
}

/// Whether [`Dbs::chat`] makes a home's chat file that is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatOpen {
    /// Only one that is there: none otherwise.
    Existing,
    /// Made with its folder, its `pictures/` and a new epoch when missing.
    Make,
}

/// The handle to the writer thread. Cheap to clone.
#[derive(Clone)]
pub struct Db {
    line: Arc<line::Line>,
    chat_open: Arc<AtomicUsize>,
}

impl Db {
    /// Opens (or creates) every file and starts the writer thread. A
    /// `stats.db` of a newer format stops it before anything is touched;
    /// `stats.db` and the history files of older formats are upgraded
    /// before the writer opens them ([`upgrade::run`]).
    pub fn open(dir: &Path) -> Result<Db, String> {
        std::fs::create_dir_all(dir.join("history")).map_err(|e| format!("{}: {e}", dir.display()))?;
        let stats_path = dir.join("stats.db");
        let layout = upgrade::stats_layout(&stats_path)?;
        // home.db's tables are made, upgraded or checked on this thread while
        // state.db and secrets.db are opened on another: in a new folder those
        // two mostly wait for the disk while making home.db's tables keeps the
        // processor busy.
        let (home, others) = std::thread::scope(|s| {
            let others = std::thread::Builder::new()
                .name("homesm-db-open".into())
                .spawn_scoped(s, || open_state_and_secrets(dir));
            let home = open_file(&dir.join("home.db"), true).and_then(|home| {
                home.set_prepared_statement_cache_capacity(HOME_STATEMENTS);
                home_schema(&home).map(|()| home)
            });
            let others = match others {
                Ok(t) => t
                    .join()
                    .unwrap_or_else(|_| Err("state.db and secrets.db could not be opened".into())),
                Err(_) => open_state_and_secrets(dir),
            };
            (home, others)
        });
        let home = home?;
        let (state, secrets) = others?;
        // The electricity price kept in `meta` becomes the first home's
        // tariff, in the currency of a home's price device in state.db.
        crate::energy::tariffs::fold_meta(&home, Some(&state)).map_err(|e| format!("home.db: {e}"))?;
        add_ahead(&state, homesm_base::time::now_ms()).map_err(|e| format!("state.db: {e}"))?;
        // On connections of its own, each closed before its file is
        // replaced: the writer's are opened after it.
        upgrade::run(dir, layout, homesm_base::time::now_ms())?;
        let stats = open_file(&stats_path, false)?;
        if layout == upgrade::Layout::Fresh {
            stats
                .execute_batch(&format!(
                    "BEGIN; {STATS_TABLES}
                     INSERT INTO meta (key, value) VALUES ('format', '{STATS_FORMAT}'); COMMIT;"
                ))
                .map_err(|e| format!("stats.db: {e}"))?;
        }
        stats
            .execute_batch(ADDED_STATS)
            .map_err(|e| format!("stats.db: {e}"))?;
        let chat_open = Arc::new(AtomicUsize::new(0));
        let mut dbs = Dbs {
            dir: dir.to_owned(),
            home,
            secrets,
            state,
            stats,
            history: HashMap::new(),
            chat: HashMap::new(),
            chat_open: chat_open.clone(),
            unremoved: HashSet::new(),
        };
        let (line, mut jobs) = line::Line::new();
        std::thread::Builder::new()
            .name("homesm-db".into())
            .spawn(move || {
                while let Some(job) = jobs.blocking_recv() {
                    job.run(&mut dbs);
                }
            })
            .map_err(|e| format!("cannot start the database thread: {e}"))?;
        Ok(Db {
            line: Arc::new(line),
            chat_open,
        })
    }

    /// How many chat files the writer holds open now: work for open files
    /// costs nothing while there are none.
    pub fn chat_files_open(&self) -> usize {
        self.chat_open.load(Ordering::Relaxed)
    }

    /// Runs `f` on the writer thread and returns its answer.
    pub async fn call<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Dbs) -> Result<T, String> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        // Changes recorded by this call belong to the request that makes it.
        let ctx = crate::changes::task_ctx();
        let job: line::Run = Box::new(move |dbs| {
            crate::changes::set_current(ctx);
            let r = f(dbs);
            crate::changes::set_current(None);
            let _ = tx.send(r);
        });
        if !self.line.wait(job).await {
            return Err("the database thread has stopped".to_string());
        }
        rx.await
            .map_err(|_| "the database thread dropped a call".to_string())?
    }

    /// Jobs that reached the writer and wait for it, as tests make an order
    /// of steps behind a hold.
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.line.waiting()
    }

    /// Runs `f` on the writer thread without waiting for it. It is kept
    /// behind a full line too, and lost only when the writer is
    /// [`line::BEHIND`] such writes behind.
    pub fn post<F>(&self, f: F)
    where
        F: FnOnce(&mut Dbs) + Send + 'static,
    {
        let ctx = crate::changes::task_ctx();
        let job: line::Run = Box::new(move |dbs| {
            crate::changes::set_current(ctx);
            f(dbs);
            crate::changes::set_current(None);
        });
        if !self.line.now(job) {
            tracing::error!("the database is too far behind, or has stopped: a write was lost");
        }
    }

    /// Saves devices, new or changed, and the numbers of new values in
    /// `home.db`, without waiting for it: what comes one after the other
    /// while the writer is busy is written together, and none is lost.
    pub fn save_found(&self, devices: Vec<DeviceRec>, values: Vec<(i64, ValueKey)>) {
        if !devices.is_empty() || !values.is_empty() {
            self.line.save(devices, values);
        }
    }
}

/// The tables of `state.db`, made in one transaction: a new file is written once.
const STATE_TABLES: &str = "BEGIN;
     CREATE TABLE IF NOT EXISTS last (
        value_id INTEGER PRIMARY KEY,
        data TEXT, quality TEXT NOT NULL, at INTEGER NOT NULL, since INTEGER NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS presence (
        person TEXT PRIMARY KEY, home INTEGER NOT NULL, at INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS presence_state (
        home TEXT NOT NULL, person TEXT NOT NULL, doc TEXT NOT NULL,
        PRIMARY KEY (home, person)) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS household_state (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS mode_change (
        home TEXT NOT NULL, at INTEGER NOT NULL, mode TEXT NOT NULL,
        PRIMARY KEY (home, at)) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS hunches (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS energy_digest_sent (
        home TEXT NOT NULL, kind TEXT NOT NULL, start INTEGER NOT NULL,
        PRIMARY KEY (home, kind)) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS automation_state (
        key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS lighting_state (
        key TEXT PRIMARY KEY, doc TEXT NOT NULL);
     CREATE TABLE IF NOT EXISTS energy_alert_state (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL); COMMIT;";

/// `state.db` with its tables, and `secrets.db`.
fn open_state_and_secrets(dir: &Path) -> Result<(Connection, Connection), String> {
    let state = open_file(&dir.join("state.db"), false)?;
    state
        .execute_batch(STATE_TABLES)
        .map_err(|e| format!("state.db: {e}"))?;
    Ok((state, open_secrets(&dir.join("secrets.db"))?))
}

fn open_file(path: &Path, full_sync: bool) -> Result<Connection, String> {
    open_file_as(path, full_sync, false)
}

/// [`open_file`], for a chat file with SQLite's lookaside off
/// ([`lookaside_off`]) before any statement runs.
fn open_file_as(path: &Path, full_sync: bool, chat: bool) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    if chat {
        lookaside_off(&conn, path);
    }
    conn.set_prepared_statement_cache_capacity(if chat { CHAT_STATEMENTS } else { FILE_STATEMENTS });
    // A database is HomeSM's user's alone, where the system has owners and
    // modes; SQLite gives the files it makes beside it the same rights.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let sync = if full_sync { "FULL" } else { "NORMAL" };
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = {sync}; PRAGMA cache_size = -{CACHE_KIB};
         PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 2000;
         PRAGMA wal_autocheckpoint = 256; PRAGMA journal_size_limit = 1048576;"
    ))
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(conn)
}

/// `secrets.db`, readable only by its owner as every database is
/// ([`open_file`]). What is erased from it is overwritten in the file
/// (`secure_delete`): a key the home gave up is not left in a free page.
/// The table `remote_link` holds Remote Link's two documents (remote_link.rs);
/// `link_key` and `phone` the app's link's key and its phones' secrets
/// (app_link.rs);
/// `calendar_password` the calendar app passwords and `calendar_feed` the
/// calendars' feeds, each secret as its SHA-256 (calendars/dav.rs,
/// calendars/feeds.rs).
fn open_secrets(path: &Path) -> Result<Connection, String> {
    let conn = open_file(path, true)?;
    conn.execute_batch(&format!(
        "PRAGMA cache_size = -{SECRETS_CACHE_KIB};
         PRAGMA secure_delete = ON;
         BEGIN;
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT OR IGNORE INTO meta (key, value) VALUES ('format', '{SECRETS_FORMAT}');
         CREATE TABLE IF NOT EXISTS second_step (
            person TEXT PRIMARY KEY, set_at INTEGER NOT NULL, secret BLOB NOT NULL,
            recovery TEXT NOT NULL, last_step INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS home_link (id TEXT PRIMARY KEY, token TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS remote_link (part TEXT PRIMARY KEY, document TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS link_key (
            id INTEGER PRIMARY KEY CHECK (id = 1), certificate BLOB NOT NULL, key BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS phone (
            id TEXT PRIMARY KEY, person TEXT NOT NULL, name TEXT NOT NULL, model TEXT NOT NULL,
            paired INTEGER NOT NULL, last_seen INTEGER, generation INTEGER NOT NULL,
            secret BLOB NOT NULL, previous BLOB);
         CREATE TABLE IF NOT EXISTS calendar_password (
            id TEXT PRIMARY KEY, person TEXT NOT NULL, login TEXT NOT NULL UNIQUE,
            device TEXT NOT NULL, hash TEXT NOT NULL, made INTEGER NOT NULL, used INTEGER);
         CREATE TABLE IF NOT EXISTS calendar_feed (
            calendar TEXT PRIMARY KEY, hash TEXT NOT NULL, level TEXT NOT NULL,
            made INTEGER NOT NULL, made_by TEXT NOT NULL, read INTEGER);
         COMMIT;"
    ))
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(conn)
}

/// Tables added within format 1: they only add, so an older program reads
/// the file as before. A picture stands last in its row, so that what is asked
/// without it is not read through it.
const ADDED_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS marketplace_item (
        id TEXT NOT NULL, home TEXT NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY (id, home));
    CREATE TABLE IF NOT EXISTS person_picture (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
        type TEXT NOT NULL, bytes BLOB NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS screen_picture (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE, id TEXT NOT NULL,
        type TEXT NOT NULL, added INTEGER NOT NULL, bytes BLOB NOT NULL,
        PRIMARY KEY (home, id));
    CREATE TABLE IF NOT EXISTS panel_photo (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE, id TEXT NOT NULL,
        type TEXT NOT NULL, added INTEGER NOT NULL, bytes BLOB NOT NULL,
        PRIMARY KEY (home, id));
    CREATE TABLE IF NOT EXISTS page_draft (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, id TEXT NOT NULL,
        connection TEXT NOT NULL, assistant TEXT NOT NULL, why TEXT NOT NULL,
        made INTEGER NOT NULL, changed INTEGER NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY (home, person, id));
    CREATE TABLE IF NOT EXISTS card (
        id TEXT PRIMARY KEY, document TEXT NOT NULL, html TEXT NOT NULL,
        sha256 TEXT NOT NULL, own INTEGER NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS shared_page (
        item TEXT PRIMARY KEY, document TEXT NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS floor_plan (
        place TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        document TEXT NOT NULL, changed INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS helper (
        device TEXT PRIMARY KEY, settings TEXT NOT NULL, state TEXT);
    CREATE TABLE IF NOT EXISTS screen (
        owner TEXT PRIMARY KEY, document TEXT NOT NULL, changed INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS list_item (
        id TEXT PRIMARY KEY, list TEXT NOT NULL, text TEXT NOT NULL, done INTEGER NOT NULL,
        due TEXT, added INTEGER NOT NULL, done_at INTEGER);
    CREATE TABLE IF NOT EXISTS calendar_event (
        id TEXT NOT NULL, calendar TEXT NOT NULL, title TEXT NOT NULL, starts TEXT NOT NULL,
        ends TEXT NOT NULL, repeat TEXT, skipped TEXT, notes TEXT, added INTEGER NOT NULL,
        PRIMARY KEY (calendar, id));
    CREATE TABLE IF NOT EXISTS calendar (
        device TEXT PRIMARY KEY, soon INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS calendar_settings (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS channel_command (
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE, command TEXT NOT NULL,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, routine TEXT NOT NULL,
        PRIMARY KEY (device, command));
    CREATE TABLE IF NOT EXISTS automation_draft (
        type TEXT NOT NULL, id TEXT NOT NULL, connection TEXT NOT NULL, assistant TEXT NOT NULL,
        person TEXT NOT NULL, why TEXT NOT NULL, made INTEGER NOT NULL, changed INTEGER NOT NULL,
        PRIMARY KEY (type, id));
    CREATE TABLE IF NOT EXISTS oauth_client (
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, redirects TEXT NOT NULL,
        made INTEGER NOT NULL, used INTEGER NOT NULL, fresh INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS oauth_grant (
        token TEXT PRIMARY KEY REFERENCES token(id) ON DELETE CASCADE,
        client TEXT NOT NULL, client_host TEXT NOT NULL, resource TEXT NOT NULL,
        refresh TEXT NOT NULL, family TEXT NOT NULL, access_until INTEGER NOT NULL,
        made INTEGER NOT NULL, used INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS change_version (
        change INTEGER PRIMARY KEY, format INTEGER, bytes INTEGER NOT NULL,
        undoable INTEGER NOT NULL, undoes INTEGER);
    CREATE INDEX IF NOT EXISTS change_version_undoes ON change_version (undoes)
        WHERE undoes IS NOT NULL;
    CREATE TABLE IF NOT EXISTS person_channel (
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE,
        part TEXT NOT NULL, ord INTEGER NOT NULL, PRIMARY KEY (person, device, part));
    CREATE TABLE IF NOT EXISTS second_step (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
        set_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS device_icon (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, icon TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS radio_place (
        module TEXT NOT NULL, network TEXT NOT NULL, radio TEXT NOT NULL,
        place TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        PRIMARY KEY (module, network, radio));
    CREATE TABLE IF NOT EXISTS network_home (
        module TEXT NOT NULL, network TEXT NOT NULL, home TEXT NOT NULL,
        PRIMARY KEY (module, network, home));
    CREATE TABLE IF NOT EXISTS device_part_map (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, parts TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS device_replacement (
        change INTEGER PRIMARY KEY,
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE,
        at INTEGER NOT NULL, undone INTEGER NOT NULL DEFAULT 0, doc TEXT NOT NULL);
    CREATE INDEX IF NOT EXISTS device_replacement_by_device ON device_replacement (device, change);
    CREATE TABLE IF NOT EXISTS multihome (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, since INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS home_link (
        id TEXT PRIMARY KEY, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        address TEXT NOT NULL, name TEXT NOT NULL, home TEXT NOT NULL, remote TEXT NOT NULL,
        added INTEGER NOT NULL, last_reached INTEGER);
    CREATE TABLE IF NOT EXISTS person_presence (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        role TEXT NOT NULL, tracking INTEGER NOT NULL, tracking_off_by TEXT, share TEXT NOT NULL,
        leave_delay_ms INTEGER NOT NULL, sources TEXT NOT NULL, PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS household (
        home TEXT PRIMARY KEY, activity TEXT NOT NULL, holiday TEXT);
    CREATE TABLE IF NOT EXISTS home_grant (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, flat TEXT NOT NULL, place TEXT, device TEXT,
        parts TEXT, level TEXT NOT NULL, protected INTEGER NOT NULL, history INTEGER NOT NULL,
        added INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS invitation (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL,
        made_by TEXT NOT NULL, made INTEGER NOT NULL, expires INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS device_fixture (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, since INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS set_aside (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, enabled INTEGER NOT NULL,
        since INTEGER NOT NULL, PRIMARY KEY (home, type, id));
    CREATE TABLE IF NOT EXISTS home_limit (
        home TEXT PRIMARY KEY, devices INTEGER NOT NULL, value_count INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS move_out (
        home TEXT PRIMARY KEY, at INTEGER NOT NULL, by TEXT NOT NULL, keep TEXT NOT NULL,
        made INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS device_waiting (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE,
        since INTEGER NOT NULL, why TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS home_time (
        home TEXT PRIMARY KEY, time_zone TEXT, location TEXT);
    CREATE TABLE IF NOT EXISTS holiday_area (
        home TEXT NOT NULL, person TEXT NOT NULL, areas TEXT NOT NULL, kinds TEXT,
        PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS holiday_question (
        home TEXT NOT NULL, calendar TEXT NOT NULL, event TEXT NOT NULL, ask TEXT NOT NULL,
        first_day INTEGER NOT NULL, last_day INTEGER NOT NULL, cut INTEGER NOT NULL,
        notes TEXT NOT NULL, again INTEGER, no INTEGER NOT NULL, asked INTEGER NOT NULL,
        PRIMARY KEY (home, calendar, event));
    CREATE TABLE IF NOT EXISTS quiet_hours (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS person_menu (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS menu_preset (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, made INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS menu_given (
        preset TEXT NOT NULL REFERENCES menu_preset(id) ON DELETE CASCADE,
        person TEXT REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT REFERENCES person_group(id) ON DELETE CASCADE);
    CREATE INDEX IF NOT EXISTS menu_given_by_preset ON menu_given (preset);
    CREATE TABLE IF NOT EXISTS menu_everyone (
        home TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS menu_person (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS adaptive_lighting (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS room_lighting (
        place TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        home TEXT NOT NULL, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS home_mode (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS panel (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, pin TEXT, made INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS screen_group (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT NOT NULL, PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS hunch_answer (
        home TEXT NOT NULL, key TEXT NOT NULL, answer TEXT NOT NULL, until INTEGER,
        at INTEGER NOT NULL, PRIMARY KEY (home, key)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_alert (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS calendar_href (
        calendar TEXT NOT NULL, name TEXT NOT NULL, event TEXT NOT NULL,
        PRIMARY KEY (calendar, name)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS chat_home (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS chat_person (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS tariff (
        home TEXT NOT NULL, medium TEXT NOT NULL, valid_from TEXT NOT NULL, doc TEXT NOT NULL,
        PRIMARY KEY (home, medium, valid_from));
    CREATE TABLE IF NOT EXISTS tariff_home (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS energy_forecast (
        home TEXT NOT NULL, day INTEGER NOT NULL, doc TEXT NOT NULL,
        PRIMARY KEY (home, day)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_hunt (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS energy_budget (home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS energy_fix (
        home TEXT NOT NULL, id TEXT NOT NULL, doc TEXT NOT NULL, PRIMARY KEY (home, id)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_bill (
        home TEXT NOT NULL, id TEXT NOT NULL, doc TEXT NOT NULL, PRIMARY KEY (home, id)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS energy_budget_alert (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        state TEXT, active INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS energy_digest (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        weekly INTEGER NOT NULL, monthly INTEGER NOT NULL, PRIMARY KEY (home, person));
    CREATE TABLE IF NOT EXISTS energy_power_down (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, ends INTEGER NOT NULL, doc TEXT NOT NULL);";

/// The tables of a chat file, format [`CHAT_FORMAT`]: the whole stored
/// format of chat's first release, so that what later steps add are values
/// of the open sets, never a table altered. Times are ms since 1970 UTC;
/// numbers (`place`, `rev`, starts, read marks) are a conversation's `seq`.
/// JSON is written where a field is a set of values that grows.
///
/// - `meta`: `format`, and `epoch`, the file's own id of [`EPOCH_LEN`]
///   random characters, made new when the file is made and when it is
///   restored; `night`, when the night last ran on the file (ms), against
///   which the next night judges the clock (chat/night.rs);
///   `pictures_from`, the last name of the pictures folder the night looked
///   at, after which the next night goes on (left out when it begins from
///   the first); and
///   `erase_mine:<person>` while that person's messages are being erased,
///   with the operation's id and how far it came, so that a restart goes on
///   where it stopped (chat/erase.rs); `gone:<person>`, the name and colour
///   of a person removed from the home, under which their messages stay
///   (chat/gone.rs). A restore that brought the file back leaves a marker
///   beside it ([`CHAT_RESTORED`]).
/// - `conversation`: one row each. `kind` (`home` for Family, `direct`,
///   `group`) and `scope` (`home`) are open sets; `name` (none for
///   Family until renamed, for a direct one, and for a group without one);
///   `home_hears` (`mentions` or `everything`, where the home is a member);
///   `pass_on` (0 or 1); `made_by`, the person who made it, and `made_key`,
///   the `client_id` of its making, with a lookup of its own; `pair`, for a
///   direct conversation, its two people's ids in order joined by a space,
///   one conversation for each pair; `expired_before`, the places the
///   keeping time and the limits took away; `seq`, the number the night's
///   last taking away took, so that the conversation's counter never goes
///   back when its newest messages or changes go.
/// - `member`: a conversation's members and each person's own state, by
///   conversation, kind and id. `kind` is an open set: `person`, `group`
///   (`g_` id), `residents` and `home` (their kind as their id); `role` is
///   an open set: `member`, `admin`. `since` is when it became a member;
///   `own` whether a person is a member in their own name, `through` the
///   group, or `residents`, they are in through otherwise. A person's
///   `start` is the first number they read; `read` their read mark;
///   `alerts` (`all`, `mentions`, `none`) and `muted` (until when; -1 until
///   turned back on). A person out of it keeps their row with `left` (when)
///   and `left_how` (an open set: `left`, `taken_out`, `left_out`, `gone`;
///   `through` when their way in went, `no_chat` when their chat is
///   `none`) and `left_note` (JSON: with whom, by whom). Who left or was
///   taken out comes back only when added by name (chat/store.rs).
/// - `message`: every message, `WITHOUT ROWID` in the order of
///   conversation and place, so that a page is one read along the key.
///   `id` (`m_`, carrying its place, `chat::ids`); `rev`, the number of its
///   last change; `wording`, the number at which its words were last set;
///   `at` when the core stored it, `written` when it was written (`at` less
///   how long it waited), `edited` its last edit; `kind` (`text`, `system`)
///   and `author_kind` (`person`, `home`) open sets, `author_id` the
///   person; JSON for `via` (the wall panel, its name, who was chosen),
///   `origin` (reserved), `cause` (the run and step that wrote it),
///   `source` (the person and message whose words it holds) with
///   `source_place`, that message's place when it is in the same
///   conversation, `parts` (the
///   body), `system` (a line of the conversation: the event and who),
///   `attachment`, `reactions`, `buttons` (with their answers, until when,
///   and the run and step that wait for them) and `handled` (the mark of
///   what the home did); `thread` (reserved) and `reply_to` are places;
///   `key` the writer's `client_id`; `todo` what is still to do for it
///   (automations, alerts), in its own row; `removed` (JSON: by whom,
///   when, erased).
/// - `message_changed`: the lookup by `rev`, holding only the messages
///   changed after they were written (`rev > place`), for catching up.
/// - `message_key`: the lookup of a writer's `client_id` in a
///   conversation; the night takes keys older than 8 days out of it by
///   setting `key` to null.
/// - `message_source`: the home's messages that hold a person's words, by
///   the place of the message they came from, so that they go with it
///   without a scan (A32).
/// - `message_todo`: the messages that still have something to do.
/// - `mention`: who a message's mentions alert, worked out when it is
///   stored, by person and conversation, so that a person's mentions are
///   counted without reading messages.
/// - `pin`: a conversation's pins: by whom, when, until when.
/// - `hidden`: a message of the home a person removed for themselves.
/// - `picture`: every picture in `pictures/` (`<cp>`, its small form
///   `<cp>.small`; chat/pictures.rs): its kind (`person`, `camera`), type
///   (`jpeg`, `png`, `webp`), whose upload it is, when it came, its bytes,
///   width and height, the bytes and type of its small form, the camera
///   (device and part) of a still, the conversation and place of the
///   message it belongs to (none while it is an upload not yet used, with
///   a lookup of its own for the person's count and the minute), `state`
///   (`coming` while a still follows its message, with a lookup of its own
///   for the next start) and `gone` once the keeping time took it; the
///   lookup `picture_age`, by kind and time, holds the pictures of messages
///   not yet gone, for the night.
pub const CHAT_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS conversation (
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, scope TEXT NOT NULL DEFAULT 'home',
        name TEXT, home_hears TEXT NOT NULL DEFAULT 'mentions',
        pass_on INTEGER NOT NULL DEFAULT 0, made_by TEXT, made_key TEXT,
        made INTEGER NOT NULL, pair TEXT, expired_before INTEGER NOT NULL DEFAULT 0,
        seq INTEGER NOT NULL DEFAULT 0);
    CREATE UNIQUE INDEX IF NOT EXISTS conversation_pair ON conversation (pair)
        WHERE pair IS NOT NULL;
    CREATE UNIQUE INDEX IF NOT EXISTS conversation_key ON conversation (made_by, made_key)
        WHERE made_key IS NOT NULL;
    CREATE TABLE IF NOT EXISTS member (
        conversation TEXT NOT NULL REFERENCES conversation(id) ON DELETE CASCADE,
        kind TEXT NOT NULL, id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member',
        since INTEGER NOT NULL, own INTEGER NOT NULL DEFAULT 1, through TEXT,
        start INTEGER, read INTEGER, alerts TEXT, muted INTEGER,
        left INTEGER, left_how TEXT, left_note TEXT,
        PRIMARY KEY (conversation, kind, id)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS message (
        conversation TEXT NOT NULL, place INTEGER NOT NULL, id TEXT NOT NULL,
        rev INTEGER NOT NULL, wording INTEGER NOT NULL,
        at INTEGER NOT NULL, written INTEGER, edited INTEGER,
        kind TEXT NOT NULL, author_kind TEXT NOT NULL, author_id TEXT,
        via TEXT, origin TEXT, cause TEXT, source TEXT, source_place INTEGER,
        thread INTEGER, reply_to INTEGER,
        parts TEXT, system TEXT, attachment TEXT, reactions TEXT, buttons TEXT, handled TEXT,
        key TEXT, todo TEXT, removed TEXT,
        PRIMARY KEY (conversation, place)) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS message_changed ON message (conversation, rev)
        WHERE rev > place;
    CREATE INDEX IF NOT EXISTS message_source ON message (conversation, source_place)
        WHERE source_place IS NOT NULL;
    CREATE INDEX IF NOT EXISTS message_key ON message (conversation, author_id, key)
        WHERE key IS NOT NULL;
    CREATE INDEX IF NOT EXISTS message_todo ON message (at)
        WHERE todo IS NOT NULL;
    CREATE TABLE IF NOT EXISTS mention (
        person TEXT NOT NULL, conversation TEXT NOT NULL, place INTEGER NOT NULL,
        PRIMARY KEY (person, conversation, place)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS pin (
        conversation TEXT NOT NULL, place INTEGER NOT NULL, by TEXT NOT NULL,
        at INTEGER NOT NULL, until INTEGER,
        PRIMARY KEY (conversation, place)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS hidden (
        person TEXT NOT NULL, conversation TEXT NOT NULL, place INTEGER NOT NULL,
        PRIMARY KEY (person, conversation, place)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS picture (
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, type TEXT NOT NULL, by TEXT,
        at INTEGER NOT NULL, bytes INTEGER NOT NULL, width INTEGER, height INTEGER,
        small INTEGER, small_type TEXT,
        camera TEXT, conversation TEXT, place INTEGER, state TEXT, gone INTEGER);
    CREATE INDEX IF NOT EXISTS picture_of_message ON picture (conversation, place)
        WHERE conversation IS NOT NULL;
    CREATE INDEX IF NOT EXISTS picture_unused ON picture (by, at)
        WHERE conversation IS NULL;
    CREATE INDEX IF NOT EXISTS picture_coming ON picture (state)
        WHERE state IS NOT NULL;
    CREATE INDEX IF NOT EXISTS picture_age ON picture (kind, at)
        WHERE conversation IS NOT NULL AND gone IS NULL;";

/// Format 1 to 2: `person` again, with `user` and `password_hash` that may
/// be empty and a `colour`. Foreign keys are off while the table is
/// replaced, so that nothing that names a person goes with the old table.
const FORMAT_1_TO_2: &str = "
    BEGIN;
    CREATE TABLE person_2 (
        id TEXT PRIMARY KEY, name TEXT NOT NULL, user TEXT UNIQUE,
        password_hash TEXT, rights TEXT NOT NULL, created INTEGER NOT NULL,
        language TEXT, colour TEXT);
    INSERT INTO person_2 (id, name, user, password_hash, rights, created, language)
        SELECT id, name, user, password_hash, rights, created, language FROM person;
    DROP TABLE person;
    ALTER TABLE person_2 RENAME TO person;
    UPDATE meta SET value = '2' WHERE key = 'format';
    COMMIT;";

/// Format 1, where the upgrades start: the tests make files of older
/// formats from it. A new `home.db` is made at [`HOME_FORMAT`] at once
/// ([`HOME_TABLES`]).
#[cfg(test)]
const FORMAT_1: &str = "BEGIN;
    CREATE TABLE place (
       id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
       parent TEXT REFERENCES place(id), ord INTEGER NOT NULL DEFAULT 0, icon TEXT);
    CREATE TABLE person (
       id TEXT PRIMARY KEY, name TEXT NOT NULL, user TEXT NOT NULL UNIQUE,
       password_hash TEXT NOT NULL, rights TEXT NOT NULL, created INTEGER NOT NULL,
       language TEXT);
    CREATE TABLE token (
       id TEXT PRIMARY KEY, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
       kind TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL UNIQUE,
       rights TEXT NOT NULL, read_all INTEGER NOT NULL DEFAULT 0,
       created INTEGER NOT NULL, last_used INTEGER, expires INTEGER);
    CREATE TABLE module (
       id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, program TEXT,
       memory_mib INTEGER, added INTEGER NOT NULL);
    CREATE TABLE device (
       id TEXT PRIMARY KEY, module TEXT NOT NULL, module_device TEXT NOT NULL,
       name TEXT NOT NULL, kind TEXT NOT NULL, kind_declared_by TEXT,
       place TEXT REFERENCES place(id) ON DELETE SET NULL,
       hidden INTEGER NOT NULL DEFAULT 0, added INTEGER NOT NULL,
       info TEXT NOT NULL, parts TEXT NOT NULL DEFAULT '{}',
       UNIQUE (module, module_device));
    CREATE TABLE value (
       id INTEGER PRIMARY KEY, device TEXT NOT NULL, part TEXT NOT NULL,
       capability TEXT NOT NULL, value TEXT NOT NULL,
       UNIQUE (device, part, capability, value));
    CREATE TABLE automation (
       type TEXT NOT NULL, id TEXT NOT NULL, document TEXT NOT NULL,
       changed INTEGER NOT NULL, changed_by TEXT, PRIMARY KEY (type, id));
    CREATE TABLE notification (
       id TEXT PRIMARY KEY, person TEXT NOT NULL, at INTEGER NOT NULL,
       body TEXT NOT NULL, answered TEXT);
    CREATE INDEX notification_by_person ON notification (person, at);
    CREATE TABLE change (
       id INTEGER PRIMARY KEY, at INTEGER NOT NULL, by TEXT, what TEXT NOT NULL,
       subject TEXT, before TEXT, after TEXT);
    INSERT INTO meta (key, value) VALUES ('format', '1');
    COMMIT;";

/// From format 2 to 3: every device, document, draft, screen, tool's token
/// and change is the first home's (`p_home`), the one home an older file
/// knows; the keys of documents, drafts and screens take their home.
const FORMAT_2_TO_3: &str = "
    BEGIN;
    ALTER TABLE device ADD COLUMN home TEXT NOT NULL DEFAULT 'p_home';
    ALTER TABLE token ADD COLUMN home TEXT;
    UPDATE token SET home = 'p_home' WHERE kind <> 'signed_in_device';
    ALTER TABLE change ADD COLUMN home TEXT;
    UPDATE change SET home = 'p_home';
    CREATE TABLE automation_2 (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, document TEXT NOT NULL,
        changed INTEGER NOT NULL, changed_by TEXT, PRIMARY KEY (home, type, id));
    INSERT INTO automation_2 (home, type, id, document, changed, changed_by)
        SELECT 'p_home', type, id, document, changed, changed_by FROM automation;
    DROP TABLE automation;
    ALTER TABLE automation_2 RENAME TO automation;
    CREATE TABLE automation_draft_2 (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, connection TEXT NOT NULL,
        assistant TEXT NOT NULL, person TEXT NOT NULL, why TEXT NOT NULL, made INTEGER NOT NULL,
        changed INTEGER NOT NULL, PRIMARY KEY (home, type, id));
    INSERT INTO automation_draft_2 (home, type, id, connection, assistant, person, why, made, changed)
        SELECT 'p_home', type, id, connection, assistant, person, why, made, changed FROM automation_draft;
    DROP TABLE automation_draft;
    ALTER TABLE automation_draft_2 RENAME TO automation_draft;
    CREATE TABLE screen_2 (
        home TEXT NOT NULL, owner TEXT NOT NULL, document TEXT NOT NULL, changed INTEGER NOT NULL,
        PRIMARY KEY (home, owner));
    INSERT INTO screen_2 (home, owner, document, changed)
        SELECT 'p_home', owner, document, changed FROM screen;
    DROP TABLE screen;
    ALTER TABLE screen_2 RENAME TO screen;
    UPDATE meta SET value = '3' WHERE key = 'format';
    COMMIT;";

/// From format 3 to 4: a building's homes, with their kind and who paused
/// their rules; each person's membership in a home; a person's
/// installation right. Empty in a household.
const FORMAT_3_TO_4: &str = "
    BEGIN;
    ALTER TABLE person ADD COLUMN installation TEXT;
    CREATE TABLE home (
        id TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        kind TEXT NOT NULL, paused_by TEXT, paused_at INTEGER);
    CREATE TABLE membership (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        rights TEXT NOT NULL, since INTEGER NOT NULL, PRIMARY KEY (home, person));
    CREATE INDEX membership_by_person ON membership (person);
    UPDATE meta SET value = '4' WHERE key = 'format';
    COMMIT;";

/// From format 4 to 5: groups of people, each with its home (the first
/// home for a household's), and who is in which; nobody is in one, so
/// everyone keeps exactly their rights. An older program, which would give
/// a person in a group only their own rights, does not open the file.
const FORMAT_4_TO_5: &str = "
    BEGIN;
    CREATE TABLE person_group (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        preset TEXT, name TEXT, rights TEXT NOT NULL, role TEXT NOT NULL, made INTEGER NOT NULL);
    CREATE TABLE group_member (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT NOT NULL REFERENCES person_group(id) ON DELETE CASCADE,
        PRIMARY KEY (home, person));
    CREATE INDEX group_member_by_group ON group_member (grp);
    UPDATE meta SET value = '5' WHERE key = 'format';
    COMMIT;";

/// Format 6: several groups per person in a home.
const FORMAT_5_TO_6: &str = "
    BEGIN;
    CREATE TABLE group_member_6 (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT NOT NULL REFERENCES person_group(id) ON DELETE CASCADE,
        PRIMARY KEY (home, person, grp));
    INSERT INTO group_member_6 (home, person, grp) SELECT home, person, grp FROM group_member;
    DROP TABLE group_member;
    ALTER TABLE group_member_6 RENAME TO group_member;
    CREATE INDEX group_member_by_group ON group_member (grp);
    UPDATE meta SET value = '6' WHERE key = 'format';
    COMMIT;";

/// Format 7: a group may sit inside another of its home; every group
/// starts at the top. An older program, which would give the people of an
/// inner group only its own rights, does not open the file.
const FORMAT_6_TO_7: &str = "
    BEGIN;
    ALTER TABLE person_group ADD COLUMN parent TEXT;
    UPDATE meta SET value = '7' WHERE key = 'format';
    COMMIT;";

/// Format 8: a list's items get who added and ticked off each, a position
/// (in the order they were added, with gaps) and when each last changed,
/// and a document for their other fields (`more`); lists get their kind
/// (`list`, filled by lists.rs when the core starts, by each list's name)
/// and what they remember (`list_remembered`). An older program, which
/// would add items with no position, does not open the file.
const FORMAT_7_TO_8: &str = "
    BEGIN;
    ALTER TABLE list_item ADD COLUMN added_by TEXT;
    ALTER TABLE list_item ADD COLUMN done_by TEXT;
    ALTER TABLE list_item ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE list_item ADD COLUMN changed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE list_item ADD COLUMN more TEXT;
    UPDATE list_item SET position = 1024 * r.n, changed = coalesce(list_item.done_at, list_item.added)
        FROM (SELECT id, row_number() OVER (PARTITION BY list ORDER BY added, id) AS n FROM list_item) AS r
        WHERE r.id = list_item.id;
    CREATE TABLE list (
        device TEXT PRIMARY KEY, kind TEXT NOT NULL, is_default INTEGER NOT NULL DEFAULT 0, more TEXT);
    CREATE TABLE list_remembered (
        list TEXT NOT NULL, key TEXT NOT NULL, text TEXT NOT NULL, section TEXT, quantity TEXT,
        uses INTEGER NOT NULL, last INTEGER NOT NULL, PRIMARY KEY (list, key));
    UPDATE meta SET value = '8' WHERE key = 'format';
    COMMIT;";

/// Format 8 to 9: a person's own phone's place and being on the map
/// (`person_presence.position`, empty for the defaults: off, and on the map),
/// and each home's zones for people (`zones`, none until set).
const FORMAT_8_TO_9: &str = "
    BEGIN;
    ALTER TABLE person_presence ADD COLUMN position TEXT;
    CREATE TABLE zones (home TEXT PRIMARY KEY, doc TEXT NOT NULL);
    UPDATE meta SET value = '9' WHERE key = 'format';
    COMMIT;";

/// Format 9 to 10: what calendars need to be kept whole, shared with levels
/// and synced both ways (architecture.md, A90 to A94), and what the Kids
/// view needs of people: what the children call a person (`kids_name`,
/// empty: their name) and a child's four wishes (`person_wish`, none: the
/// usual four). Every calendar that
/// was before is a home calendar at `full` (`owner`, `people`, `levels` and
/// `grants` empty), not trusted, marked for nothing and read at the default
/// interval (`every` empty); every event is in the home's
/// time zone, confirmed, busy, not private, made and changed when it was
/// added, by nobody known, at sequence 0 and change 0, with no copies. A
/// counter starts at 0, and no sync token from before exists. An older
/// program, which would show private events and every level to everyone,
/// does not open the file.
const FORMAT_9_TO_10: &str = "
    BEGIN;
    ALTER TABLE calendar ADD COLUMN owner TEXT;
    ALTER TABLE calendar ADD COLUMN people TEXT;
    ALTER TABLE calendar ADD COLUMN every INTEGER;
    ALTER TABLE calendar ADD COLUMN colour TEXT;
    ALTER TABLE calendar ADD COLUMN levels TEXT;
    ALTER TABLE calendar ADD COLUMN grants TEXT;
    ALTER TABLE calendar ADD COLUMN mark TEXT;
    ALTER TABLE calendar ADD COLUMN trusted INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar ADD COLUMN edit INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar ADD COLUMN shares TEXT;
    ALTER TABLE calendar ADD COLUMN hidden_since INTEGER;
    ALTER TABLE calendar ADD COLUMN changes INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar ADD COLUMN tombstones_from INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN zone TEXT;
    ALTER TABLE calendar_event ADD COLUMN place TEXT;
    ALTER TABLE calendar_event ADD COLUMN place_zone TEXT;
    ALTER TABLE calendar_event ADD COLUMN place_point TEXT;
    ALTER TABLE calendar_event ADD COLUMN end_zone TEXT;
    CREATE TABLE calendar_place (
        home TEXT NOT NULL, calendar TEXT NOT NULL, key TEXT NOT NULL, text TEXT NOT NULL,
        point TEXT, zone TEXT, used INTEGER NOT NULL,
        PRIMARY KEY (home, calendar, key)) WITHOUT ROWID;
    ALTER TABLE calendar_event ADD COLUMN people TEXT;
    ALTER TABLE calendar_event ADD COLUMN tags TEXT;
    ALTER TABLE calendar_event ADD COLUMN colour TEXT;
    ALTER TABLE calendar_event ADD COLUMN status TEXT;
    ALTER TABLE calendar_event ADD COLUMN busy INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE calendar_event ADD COLUMN private INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN reminders TEXT;
    ALTER TABLE calendar_event ADD COLUMN repeat_skip TEXT;
    ALTER TABLE calendar_event ADD COLUMN overrides TEXT;
    ALTER TABLE calendar_event ADD COLUMN attendees TEXT;
    ALTER TABLE calendar_event ADD COLUMN created INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN changed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN created_by TEXT;
    ALTER TABLE calendar_event ADD COLUMN sequence INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN origin TEXT;
    ALTER TABLE calendar_event ADD COLUMN copies TEXT;
    ALTER TABLE calendar_event ADD COLUMN change INTEGER NOT NULL DEFAULT 0;
    UPDATE calendar_event SET created = added, changed = added;
    CREATE INDEX calendar_event_by_change ON calendar_event (calendar, change);
    CREATE TABLE calendar_tombstone (
        calendar TEXT NOT NULL, id TEXT NOT NULL, change INTEGER NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (calendar, id)) WITHOUT ROWID;
    CREATE INDEX calendar_tombstone_by_change ON calendar_tombstone (calendar, change);
    CREATE TABLE calendar_view (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, changed INTEGER NOT NULL, PRIMARY KEY (home, person));
    CREATE TABLE calendar_synced (
        calendar TEXT NOT NULL, event TEXT NOT NULL, people TEXT, colour TEXT,
        changed INTEGER NOT NULL, changed_by TEXT,
        PRIMARY KEY (calendar, event)) WITHOUT ROWID;
    ALTER TABLE calendar_synced ADD COLUMN place_point TEXT;
    ALTER TABLE calendar_synced ADD COLUMN place_zone TEXT;
    ALTER TABLE household ADD COLUMN holiday_from_calendars TEXT;
    ALTER TABLE calendar_event ADD COLUMN icon TEXT;
    ALTER TABLE calendar_event ADD COLUMN star INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_event ADD COLUMN lists TEXT;
    ALTER TABLE calendar_synced ADD COLUMN icon TEXT;
    ALTER TABLE calendar_synced ADD COLUMN star INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendar_synced ADD COLUMN lists TEXT;
    ALTER TABLE person ADD COLUMN kids_name TEXT;
    CREATE TABLE person_wish (
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, slot INTEGER NOT NULL,
        icon TEXT NOT NULL, text TEXT NOT NULL,
        PRIMARY KEY (person, slot)) WITHOUT ROWID;
    UPDATE meta SET value = '10' WHERE key = 'format';
    COMMIT;";

/// Format 11: `token.pq`, null for every token until it is used from outside.
const FORMAT_10_TO_11: &str = "
    BEGIN;
    ALTER TABLE token ADD COLUMN pq INTEGER;
    UPDATE meta SET value = '11' WHERE key = 'format';
    COMMIT;";

/// Format 12: `energy_home`, empty, and the mark by which the next load
/// turns energy on for each home that had it in use (energy/switch.rs,
/// `load`).
const FORMAT_11_TO_12: &str = "
    BEGIN;
    CREATE TABLE energy_home (home TEXT PRIMARY KEY, since INTEGER NOT NULL) WITHOUT ROWID;
    INSERT OR REPLACE INTO meta (key, value) VALUES ('energy_decide', '1');
    UPDATE meta SET value = '12' WHERE key = 'format';
    COMMIT;";

/// Format 13: `person.region`, how HomeSM shows things to a person
/// (region.rs), in the place of `person.language`; with it the first day of
/// the week they had chosen in the calendar, in whichever home they chose it
/// last. A home whose first run did not keep its language takes the one of
/// its first person who has one; who reads the home's language has chosen
/// none of their own by that, so that what they chose in their browser since
/// becomes theirs.
const FORMAT_12_TO_13: &str = "
    BEGIN;
    INSERT OR IGNORE INTO meta (key, value)
        SELECT 'language', language FROM person WHERE language IS NOT NULL ORDER BY created, id LIMIT 1;
    ALTER TABLE person ADD COLUMN region TEXT;
    UPDATE person SET region = json_patch('{\"format\":1}', json_object('language',
        nullif(language, (SELECT value FROM meta WHERE key = 'language')), 'first_day',
        (SELECT json_extract(iif(json_valid(v.doc), v.doc, '{}'), '$.settings.first_day') AS day
         FROM calendar_view v WHERE v.person = person.id AND day IS NOT NULL ORDER BY v.changed DESC LIMIT 1)));
    UPDATE person SET region = NULL WHERE region = '{\"format\":1}';
    UPDATE calendar_view SET doc = json_remove(doc, '$.settings.first_day') WHERE json_valid(doc);
    ALTER TABLE person DROP COLUMN language;
    UPDATE meta SET value = '13' WHERE key = 'format';
    COMMIT;";

/// Format 14: `holiday_area.school`, off for every setting.
const FORMAT_13_TO_14: &str = "
    BEGIN;
    ALTER TABLE holiday_area ADD COLUMN school INTEGER NOT NULL DEFAULT 0;
    UPDATE meta SET value = '14' WHERE key = 'format';
    COMMIT;";

/// Every table and index of a `home.db` at [`HOME_FORMAT`] but `meta`, each
/// as SQLite keeps it in a file that went through every format from 1, the
/// tables of [`ADDED_TABLES`] among them: a new `home.db` is made of these in
/// one transaction ([`create_home`]), not as format 1 upgraded ten times,
/// which took 3 s on an SMHUB (each `ALTER TABLE` makes SQLite read the whole
/// schema again). The test `a_new_home_db_is_an_upgraded_one` finds the two
/// files' schemas equal, and gives this file's new text when a format or
/// [`ADDED_TABLES`] changes.
const HOME_TABLES: &str = include_str!("db/home.sql");

/// Makes a new `home.db` at [`HOME_FORMAT`]: [`HOME_TABLES`], which hold
/// [`ADDED_TABLES`] as well, with the format, in one transaction.
fn create_home(conn: &Connection) -> Result<(), String> {
    let r = conn.execute_batch(&format!(
        "BEGIN; {HOME_TABLES}
         INSERT INTO meta (key, value) VALUES ('format', '{HOME_FORMAT}'); COMMIT;"
    ));
    if r.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    r.map_err(|e| format!("cannot create home.db: {e}"))
}

/// Upgrades a copy of `home.db` taken from a backup to [`HOME_FORMAT`], in
/// place, so that it is read with this program's tables (moving.rs).
pub fn upgrade_copy(path: &Path) -> Result<(), String> {
    let conn = open_file(path, false)?;
    migrate_home(&conn)?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Creates `home.db` or upgrades it to [`HOME_FORMAT`], and folds the
/// electricity price kept in `meta` into tariffs.
fn migrate_home(conn: &Connection) -> Result<(), String> {
    home_schema(conn)?;
    crate::energy::tariffs::fold_meta(conn, None).map_err(|e| format!("home.db: {e}"))
}

/// Makes `home.db`'s tables, upgrades them to [`HOME_FORMAT`] or checks
/// that they are there.
fn home_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .map_err(|e| e.to_string())?;
    let format: Option<i64> = conn
        .query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|v| v.parse().ok());
    match format {
        Some(f) if f == HOME_FORMAT => conn
            .execute_batch(ADDED_TABLES)
            .map_err(|e| format!("home.db: {e}")),
        Some(f) if f > HOME_FORMAT => Err(format!(
            "home.db has format {f}, newer than this program's {HOME_FORMAT}: install a newer HomeSM"
        )),
        Some(f) if (1..HOME_FORMAT).contains(&f) => upgrade(conn, f),
        Some(f) => Err(format!(
            "home.db has format {f}, and no upgrade step exists for it"
        )),
        None => create_home(conn),
    }
}

/// Upgrades `home.db` from format `from` to [`HOME_FORMAT`], one step after
/// another. Tables added within format 1 come first, as steps change some;
/// foreign keys are off while a step replaces a table, so that nothing that
/// names a row goes with the old table.
fn upgrade(conn: &Connection, from: i64) -> Result<(), String> {
    conn.execute_batch(ADDED_TABLES)
        .map_err(|e| format!("home.db: {e}"))?;
    let step = |sql: &str, to: i64| -> Result<(), String> {
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .map_err(|e| format!("home.db: {e}"))?;
        let r = conn.execute_batch(sql);
        if r.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|e| format!("home.db: {e}"))?;
        r.map_err(|e| format!("home.db: the upgrade to format {to} failed: {e}"))
    };
    if from < 2 {
        step(FORMAT_1_TO_2, 2)?;
        tracing::info!("home.db: upgraded to format 2 (people without a sign-in)");
    }
    if from < 3 {
        step(FORMAT_2_TO_3, 3)?;
        tracing::info!("home.db: upgraded to format 3 (homes)");
    }
    if from < 4 {
        step(FORMAT_3_TO_4, 4)?;
        tracing::info!("home.db: upgraded to format 4 (buildings)");
    }
    if from < 5 {
        step(FORMAT_4_TO_5, 5)?;
        tracing::info!("home.db: upgraded to format 5 (groups of people)");
    }
    if from < 6 {
        step(FORMAT_5_TO_6, 6)?;
        tracing::info!("home.db: upgraded to format 6 (several groups per person)");
    }
    if from < 7 {
        step(FORMAT_6_TO_7, 7)?;
        tracing::info!("home.db: upgraded to format 7 (groups inside groups)");
    }
    if from < 8 {
        step(FORMAT_7_TO_8, 8)?;
        tracing::info!("home.db: upgraded to format 8 (kinds of list, who did it, remembered items)");
    }
    if from < 9 {
        step(FORMAT_8_TO_9, 9)?;
        tracing::info!("home.db: upgraded to format 9 (zones for people, own places)");
    }
    if from < 10 {
        step(FORMAT_9_TO_10, 10)?;
        tracing::info!(
            "home.db: upgraded to format 10 (calendars with owners, levels, sync and whole events)"
        );
    }
    if from < 11 {
        step(FORMAT_10_TO_11, 11)?;
        tracing::info!("home.db: upgraded to format 11 (whether a token was used post-quantum)");
    }
    if from < 12 {
        step(FORMAT_11_TO_12, 12)?;
        tracing::info!("home.db: upgraded to format 12 (energy a switch of each home)");
    }
    if from < 13 {
        step(FORMAT_12_TO_13, 13)?;
        tracing::info!("home.db: upgraded to format 13 (each person's language and region)");
    }
    if from < 14 {
        step(FORMAT_13_TO_14, 14)?;
        tracing::info!("home.db: upgraded to format 14 (school holidays a switch)");
    }
    conn.execute_batch(ADDED_TABLES)
        .map_err(|e| format!("home.db: {e}"))
}

impl Dbs {
    /// The history file of the ISO week that contains `t`, opened on demand.
    pub fn history(&mut self, t: i64) -> Result<&Connection, String> {
        self.history_named(&week_name(t))
    }

    /// The names of every week's history file there is, oldest first.
    pub fn week_names(&self) -> Vec<String> {
        week_names_in(&self.dir)
    }

    /// The history file of a week by its name (`2026-W45`), opened to be
    /// written; at most two stay open. A new week's file is made at
    /// [`HISTORY_FORMAT`]; one there is is opened only at it: any other
    /// format answers [`NOT_CURRENT`], read before anything is made, so
    /// that no file is given a format it does not have.
    pub fn history_named(&mut self, name: &str) -> Result<&Connection, String> {
        let name = name.to_owned();
        if !self.history.contains_key(&name) {
            if self.history.len() >= 2 {
                // Keep at most two open: drop the oldest name.
                if let Some(oldest) = self.history.keys().min().cloned() {
                    self.history.remove(&oldest);
                }
            }
            let path = self.dir.join("history").join(format!("{name}.db"));
            let conn = open_file(&path, false)?;
            let e = |e: rusqlite::Error| format!("{}: {e}", path.display());
            match upgrade::week_format(&conn).map_err(e)? {
                None => conn
                    .execute_batch(&format!(
                        "BEGIN; {HISTORY_TABLES}
                         INSERT INTO meta (key, value) VALUES ('format', '{HISTORY_FORMAT}'); COMMIT;"
                    ))
                    .map_err(e)?,
                Some(f) if f == HISTORY_FORMAT => {}
                Some(f) => {
                    return Err(format!(
                        "{}: {NOT_CURRENT} ({f}, not {HISTORY_FORMAT})",
                        path.display()
                    ));
                }
            }
            self.history.insert(name.clone(), conn);
        }
        self.history.get(&name).ok_or_else(|| "history file".to_string())
    }

    /// History files that cover `from..to`, oldest first, opened read-only.
    pub fn history_files(&self, from: i64, to: i64) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut t = from - 7 * homesm_base::time::DAY;
        let mut last = String::new();
        while t <= to + 7 * homesm_base::time::DAY {
            let name = week_name(t);
            if name != last {
                let path = self.dir.join("history").join(format!("{name}.db"));
                if path.exists() {
                    out.push(path);
                }
                last = name;
            }
            t += homesm_base::time::DAY;
        }
        out.dedup();
        out
    }

    /// Deletes history files whose week ended more than `keep_ms` ago, and
    /// what is left of one a purge before could not delete whole. A file
    /// that cannot be deleted now (on Windows, one a reader holds open: the
    /// CSV's) stays whole with its log and is tried again at the next
    /// purge; it is in `failed` the first time only. On Linux a file a
    /// reader holds open is deleted at once, and the reader goes on reading
    /// it to its end.
    pub fn purge_history(&mut self, now: i64, keep_ms: i64) -> Purged {
        let mut out = Purged::default();
        let weeks = week_files_in(&self.dir);
        // A week another hand deleted since is not waited for.
        self.unremoved.retain(|w| weeks.contains(w));
        for week in weeks {
            if week_is_past(&week, now, keep_ms) {
                self.history.remove(&week);
                match remove_week(&self.dir, &week) {
                    Ok(()) => {
                        self.unremoved.remove(&week);
                        out.removed.push(week);
                    }
                    Err(e) => {
                        if self.unremoved.insert(week.clone()) {
                            out.failed.push((week, e));
                        }
                    }
                }
            }
        }
        out
    }

    /// One batch of the hourly purge of 5-minute rows: deletes the oldest
    /// 15-minute bucket of every value ([`FIVE_BUCKET`]) when it is older
    /// than the bucket of `before`; a bucket partly before it goes at the
    /// next purge. Answers how many rows went, none when no bucket is old
    /// enough.
    pub fn purge_stat_5min(&mut self, before: i64) -> Result<Option<usize>, String> {
        let e = |e: rusqlite::Error| format!("stats.db: {e}");
        let [oldest, delete] = PURGE_SQL;
        let q: Option<i64> = self
            .stats
            .prepare_cached(oldest)
            .and_then(|mut st| st.query_row([], |r| r.get(0)))
            .map_err(e)?;
        match q {
            Some(q) if q < before / FIVE_BUCKET => self
                .stats
                .prepare_cached(delete)
                .and_then(|mut st| st.execute([q]))
                .map(Some)
                .map_err(e),
            _ => Ok(None),
        }
    }

    /// A home's chat file, the one accessor of chat's files on the writer:
    /// opened when it is not open, the one used longest ago closed when
    /// [`MAX_CHAT_OPEN`] are; made, with its folder and `pictures/`, when
    /// `open` says so. `None` for a file that is not there. `now` is its
    /// use, for [`Dbs::chat_close_idle`].
    pub fn chat(&mut self, home: &str, open: ChatOpen, now: i64) -> Result<Option<&mut ChatFile>, String> {
        if !self.chat.contains_key(home) {
            let path = chat_path(&self.dir, home)?;
            if !path.exists() {
                if open == ChatOpen::Existing {
                    return Ok(None);
                }
                let folder = chat_dir(&self.dir, home)?;
                std::fs::create_dir_all(folder.join("pictures"))
                    .map_err(|e| format!("{}: {e}", folder.display()))?;
            }
            if self.chat.len() >= MAX_CHAT_OPEN
                && let Some(oldest) = self
                    .chat
                    .iter()
                    .min_by_key(|(_, f)| f.used)
                    .map(|(h, _)| h.clone())
                && let Some(mut f) = self.chat.remove(&oldest)
            {
                f.before_close(now);
            }
            let file = open_chat(&path)?;
            self.chat.insert(home.to_owned(), file);
            self.chat_open.store(self.chat.len(), Ordering::Relaxed);
        }
        match self.chat.get_mut(home) {
            Some(f) => {
                f.used = f.used.max(now);
                Ok(Some(f))
            }
            None => Ok(None),
        }
    }

    /// Whether a home's chat file is open on the writer now.
    pub fn chat_is_open(&self, home: &str) -> bool {
        self.chat.contains_key(home)
    }

    /// Whether a home keeps a chat file, open or not.
    pub fn chat_exists(&self, home: &str) -> bool {
        self.chat.contains_key(home) || chat_path(&self.dir, home).is_ok_and(|p| p.exists())
    }

    /// Marks an open chat file used at `now` (a read off the writer); a
    /// file that is not open stays closed.
    pub fn chat_touch(&mut self, home: &str, now: i64) {
        if let Some(f) = self.chat.get_mut(home) {
            f.used = f.used.max(now);
        }
    }

    /// Closes a home's chat file; it stays on the disk.
    pub fn chat_close(&mut self, home: &str) {
        if let Some(mut f) = self.chat.remove(home) {
            f.before_close(homesm_base::time::now_ms());
        }
        self.chat_open.store(self.chat.len(), Ordering::Relaxed);
    }

    /// Writes what every open chat file holds to write (read marks, work
    /// handed over), at the core's minute and at an orderly stop.
    pub fn chat_flush(&mut self, now: i64) {
        for (home, f) in &mut self.chat {
            if let Err(e) = f.held.flush(&f.conn, now) {
                tracing::warn!("chat: what {home}'s file held was not written: {e}");
            }
        }
    }

    /// The chat files open now, by home, without counting as a use: for
    /// the core's minute.
    pub fn chat_files(&mut self) -> impl Iterator<Item = (&String, &mut ChatFile)> {
        self.chat.iter_mut()
    }

    /// A consistent copy of a home's chat folder for a backup, in one call
    /// of the writer: `to/chat.db` copied by SQLite itself (`VACUUM INTO`),
    /// on the open connection after what it holds was written, else on a
    /// reader of its own, never as a file being written; and `to/pictures/`
    /// as they are at that moment, each a link to the same file where the
    /// disk has links (a picture never changes once written), else a copy.
    /// A file being written (`.<cp>.up`) is left out. Whether the home keeps
    /// a chat file.
    pub fn chat_copy(&mut self, home: &str, to: &Path, now: i64) -> Result<bool, String> {
        let path = chat_path(&self.dir, home)?;
        if !self.chat.contains_key(home) && !path.exists() {
            return Ok(false);
        }
        let pictures = to.join("pictures");
        std::fs::create_dir_all(&pictures).map_err(|e| format!("{}: {e}", pictures.display()))?;
        let into = format!(
            "VACUUM INTO '{}'",
            to.join("chat.db").to_string_lossy().replace('\'', "''")
        );
        let e = |x: rusqlite::Error| format!("{}: {x}", path.display());
        match self.chat.get_mut(home) {
            Some(f) => {
                f.held.flush(&f.conn, now)?;
                f.conn.execute_batch(&into).map_err(e)?;
            }
            None => open_chat_read(&path)?.execute_batch(&into).map_err(e)?,
        }
        let from = chat_dir(&self.dir, home)?.join("pictures");
        let Ok(rd) = std::fs::read_dir(&from) else {
            return Ok(true);
        };
        for x in rd.flatten() {
            let name = x.file_name();
            let Some(n) = name.to_str() else { continue };
            if n.starts_with('.') || !x.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let dst = pictures.join(n);
            if std::fs::hard_link(x.path(), &dst).is_err() {
                match std::fs::copy(x.path(), &dst) {
                    Ok(_) => {}
                    // Gone meanwhile with its message: not in the copy.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("{}: {e}", x.path().display())),
                }
            }
        }
        Ok(true)
    }

    /// Closes the chat files nothing read or wrote for `idle_ms` before
    /// `now`, but those of the homes in `keep` (a file that still holds
    /// unused uploads, chat/pictures.rs); the homes whose file it closed.
    pub fn chat_close_idle(&mut self, now: i64, idle_ms: i64, keep: &BTreeSet<String>) -> Vec<String> {
        let idle: Vec<String> = self
            .chat
            .iter()
            .filter(|(h, f)| f.used <= now - idle_ms && !keep.contains(*h))
            .map(|(h, _)| h.clone())
            .collect();
        for h in &idle {
            if let Some(mut f) = self.chat.remove(h) {
                f.before_close(now);
            }
        }
        self.chat_open.store(self.chat.len(), Ordering::Relaxed);
        idle
    }
}

/// The folder of a home's chat: `chat/<home>/`. Refused for anything that
/// is not a home's id, which is safe as a name of a folder.
pub fn chat_dir(dir: &Path, home: &str) -> Result<PathBuf, String> {
    if !crate::installation::home_id_ok(home) {
        return Err(format!("{home} is not a home's id"));
    }
    Ok(dir.join("chat").join(home))
}

/// A home's chat file: `chat/<home>/chat.db`.
pub fn chat_path(dir: &Path, home: &str) -> Result<PathBuf, String> {
    Ok(chat_dir(dir, home)?.join("chat.db"))
}

/// Opens (or creates) a chat file: full durability, a cache of
/// [`CHAT_CACHE_KIB`], its tables, its format and its epoch. A file of a
/// newer format is not opened.
fn open_chat(path: &Path) -> Result<ChatFile, String> {
    let conn = open_file_as(path, true, true)?;
    let e = |e: rusqlite::Error| format!("{}: {e}", path.display());
    conn.execute_batch(&format!("PRAGMA cache_size = -{CHAT_CACHE_KIB};"))
        .map_err(e)?;
    // The format is read before any table is made: a file of a newer
    // format is left as it is.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .map_err(e)?;
    let meta = |key: &str| -> Result<Option<String>, String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .map(Some)
            .or_else(|x| match x {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                x => Err(e(x)),
            })
    };
    match meta("format")?.map(|f| f.parse::<i64>()) {
        None => {
            conn.execute_batch(CHAT_TABLES).map_err(e)?;
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('format', ?1)",
                [CHAT_FORMAT.to_string()],
            )
            .map_err(e)?;
        }
        Some(Ok(f)) if f == CHAT_FORMAT => conn.execute_batch(CHAT_TABLES).map_err(e)?,
        Some(Ok(f)) if f > CHAT_FORMAT => {
            return Err(format!(
                "{} has format {f}, newer than this program's {CHAT_FORMAT}: install a newer HomeSM",
                path.display()
            ));
        }
        Some(_) => return Err(format!("{}: a chat file of an unknown format", path.display())),
    }
    // A file a restore brought back takes a new epoch, so that every page
    // that holds its numbers loads again; the marker goes once the new
    // epoch is on the disk, and a stop in between only makes another.
    let marker = path.with_file_name(CHAT_RESTORED);
    let restored = marker.exists();
    let epoch = match meta("epoch")? {
        Some(x) if !restored => x,
        _ => {
            let x = homesm_base::ids::random(EPOCH_LEN);
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('epoch', ?1)",
                [&x],
            )
            .map_err(e)?;
            x
        }
    };
    if restored {
        std::fs::remove_file(&marker).map_err(|x| format!("{}: {x}", marker.display()))?;
    }
    Ok(ChatFile {
        conn,
        epoch,
        used: 0,
        held: Default::default(),
        restored,
    })
}

/// A history file opened read-only for queries, when it is at
/// [`HISTORY_FORMAT`]: none for a file of another format (newer, or one
/// whose upgrade failed), which readers skip.
pub fn open_week_read(path: &Path) -> Result<Option<Connection>, String> {
    let c = open_read(path)?;
    Ok(at_history_format(&c).then_some(c))
}

/// [`open_week_read`] with a page cache of [`CSV_CACHE_KIB`] and SQLite's
/// lookaside off ([`lookaside_off`]), as a chat file's reader: the
/// connection a CSV being sent keeps to a week's file from one call of the
/// writer to the next, holding little while it waits for its reader.
pub fn open_week_read_lean(path: &Path) -> Result<Option<Connection>, String> {
    let c = open_read_lean(path, CSV_CACHE_KIB)?;
    Ok(at_history_format(&c).then_some(c))
}

/// Whether a history file's connection finds it at [`HISTORY_FORMAT`].
fn at_history_format(c: &Connection) -> bool {
    c.query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .and_then(|f| f.parse::<i64>().ok())
        == Some(HISTORY_FORMAT)
}

/// The first and the last moment of the week a history file holds, ms,
/// from its name (`<dir>/2026-W45.db`): a file holds only its own week's
/// rows.
pub fn week_of_file(path: &Path) -> Option<(i64, i64)> {
    let end = week_end(path.file_stem()?.to_str()?)?;
    Some((end - 7 * homesm_base::time::DAY, end - 1))
}

/// The buckets of `len` that hold `from` to `to` within a history file's
/// week ([`week_of_file`]): none when the range misses the week.
pub fn week_buckets(path: &Path, from: i64, to: i64, len: i64) -> Option<(i64, i64)> {
    let (start, end) = week_of_file(path)?;
    let (lo, hi) = (from.max(start), to.min(end));
    (lo <= hi).then_some((lo / len, hi / len))
}

/// The statements of the hourly purge of 5-minute rows: the oldest bucket
/// (one seek), and every row of a bucket.
pub(crate) const PURGE_SQL: [&str; 2] = [
    "SELECT min(q) FROM stat_5min",
    "DELETE FROM stat_5min WHERE q = ?1",
];

/// Opens a history file read-only, for queries.
pub fn open_read(path: &Path) -> Result<Connection, String> {
    open_read_with(path, CACHE_KIB)
}

/// Opens a file read-only with a page cache of `cache_kib` KiB.
pub fn open_read_with(path: &Path, cache_kib: i64) -> Result<Connection, String> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = c.execute_batch(&format!("PRAGMA cache_size = -{cache_kib};"));
    Ok(c)
}

/// Opens a chat file read-only, off the writer: a page cache of
/// [`CHAT_CACHE_KIB`] and SQLite's lookaside off ([`lookaside_off`]).
pub fn open_chat_read(path: &Path) -> Result<Connection, String> {
    open_read_lean(path, CHAT_CACHE_KIB)
}

/// Opens a file read-only with SQLite's lookaside off ([`lookaside_off`])
/// and a page cache of `cache_kib` KiB.
fn open_read_lean(path: &Path, cache_kib: i64) -> Result<Connection, String> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    lookaside_off(&c, path);
    let _ = c.execute_batch(&format!("PRAGMA cache_size = -{cache_kib};"));
    Ok(c)
}

/// Turns SQLite's lookaside off for a chat file's connection and the one a
/// CSV being sent keeps to a week's file, before any statement runs.
/// Lookaside is SQLite's own pool of small blocks for each connection,
/// 48,000 B by default (40 slots of 1,200 B, which SQLite cuts into larger
/// and smaller ones), taken at open and held while the connection lives; a
/// chat file's connection holds its cache, schema and prepared statements
/// within the 96 KiB a file of chat's budget, and takes its small blocks
/// from the program's allocator instead. home.db and the core's
/// other files keep SQLite's default. Should SQLite refuse, the connection
/// keeps its lookaside, which costs memory and nothing else, and the log
/// says so.
fn lookaside_off(conn: &Connection, path: &Path) {
    // The one unsafe call of the program (the workspace denies unsafe code
    // everywhere else): rusqlite has no safe call for this setting.
    // SAFETY: the handle is that of `conn`, open and used by nothing else
    // during the call; SQLITE_DBCONFIG_LOOKASIDE takes a buffer, a slot's
    // size and a count of slots, here no buffer and a size and count of 0,
    // which turn lookaside off; SQLite keeps no pointer of ours.
    #[allow(unsafe_code)]
    let rc = unsafe {
        rusqlite::ffi::sqlite3_db_config(
            conn.handle(),
            rusqlite::ffi::SQLITE_DBCONFIG_LOOKASIDE,
            std::ptr::null_mut::<std::ffi::c_void>(),
            0_i32,
            0_i32,
        )
    };
    if rc != rusqlite::ffi::SQLITE_OK {
        tracing::warn!("{}: SQLite kept its lookaside ({rc})", path.display());
    }
}

/// The ISO week name of the UTC day of `t`: `2026-W45`.
pub fn week_name(t: i64) -> String {
    let (y, w) = iso_week(t.div_euclid(homesm_base::time::DAY));
    format!("{y:04}-W{w:02}")
}

/// ISO year and week of a day number (days since 1970).
fn iso_week(days: i64) -> (i64, u32) {
    let wd = (homesm_base::time::weekday(days) + 6) % 7; // Monday = 0
    let thursday = days - wd as i64 + 3;
    let (y, _, _) = homesm_base::time::civil_from_days(thursday);
    let jan1 = homesm_base::time::days_from_civil(y, 1, 1);
    let week = ((thursday - jan1) / 7 + 1) as u32;
    (y, week)
}

/// The names of the week's history files in a data folder, oldest first.
pub(crate) fn week_names_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir.join("history"))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    name.strip_suffix(".db")
                        .filter(|w| week_end(w).is_some())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// The weeks of every history file in a data folder, its log or its index
/// (`-wal`, `-shm`) without the file included, oldest first.
fn week_files_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir.join("history"))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    [".db", ".db-wal", ".db-shm"]
                        .iter()
                        .find_map(|x| name.strip_suffix(x))
                        .filter(|w| week_end(w).is_some())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

/// Deletes a week's history file, then its log and its index. One that
/// cannot be deleted (on Windows, a file a reader holds open) is an error,
/// and the log and index stay with it, so that the file stays whole for its
/// reader and for the next try; one that is not there is gone already.
fn remove_week(dir: &Path, week: &str) -> Result<(), String> {
    let path = dir.join("history").join(format!("{week}.db"));
    for p in [
        path.clone(),
        path.with_extension("db-wal"),
        path.with_extension("db-shm"),
    ] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Ok(())
}

/// Whether the week named `name` ended more than `keep_ms` before `now`:
/// its file is deleted, at start before it would be upgraded and by the
/// hourly purge.
pub(crate) fn week_is_past(name: &str, now: i64, keep_ms: i64) -> bool {
    week_end(name).is_some_and(|end| end < now - keep_ms)
}

/// The end of an ISO week named `2026-W45`, ms since 1970 UTC.
fn week_end(name: &str) -> Option<i64> {
    let (y, w) = name.split_once("-W")?;
    let y: i64 = y.parse().ok()?;
    let w: i64 = w.parse().ok()?;
    // The Monday of week 1 is the Monday on or before January 4.
    let jan4 = homesm_base::time::days_from_civil(y, 1, 4);
    let wd = (homesm_base::time::weekday(jan4) + 6) % 7;
    let monday1 = jan4 - wd as i64;
    Some((monday1 + w * 7) * homesm_base::time::DAY)
}

/// Writes a record of a change to `home.db` that keeps no versions, only
/// short labels; changes that can be undone are recorded by
/// [`crate::changes::record`].
pub fn record_change(
    home: &Connection,
    by: Option<&str>,
    what: &str,
    subject: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<(), String> {
    let by = by.map(str::to_owned).or_else(crate::changes::current_by);
    home.execute(
        "INSERT INTO change (at, by, what, subject, before, after, home) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            homesm_base::time::now_ms(),
            by,
            what,
            subject,
            before,
            after,
            crate::changes::current_home()
        ],
    )
    .map_err(|e| e.to_string())?;
    crate::changes::recorded_without_versions(home)
}

/// A `home.db` in memory at [`HOME_FORMAT`], for tests.
#[cfg(test)]
pub fn home_in_memory() -> Result<Connection, String> {
    let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    migrate_home(&conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::parse_rfc3339;
    use std::collections::BTreeMap;

    #[test]
    fn weeks() {
        assert_eq!(
            week_name(parse_rfc3339("2026-11-07T12:00:00Z").unwrap()),
            "2026-W45"
        );
        assert_eq!(
            week_name(parse_rfc3339("2026-01-01T00:00:00Z").unwrap()),
            "2026-W01"
        );
        assert_eq!(
            week_name(parse_rfc3339("2027-01-01T00:00:00Z").unwrap()),
            "2026-W53"
        );
        let end = week_end("2026-W45").unwrap();
        assert_eq!(homesm_base::time::format_rfc3339(end), "2026-11-09T00:00:00.000Z");
    }

    #[test]
    fn format_1_becomes_5_and_the_first_homes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        conn.execute_batch(FORMAT_1).unwrap();
        conn.execute_batch(ADDED_TABLES).unwrap();
        conn.execute_batch(
            "INSERT INTO place (id, name, type) VALUES ('p_home', 'Home', 'home');
             INSERT INTO person (id, name, user, password_hash, rights, created) VALUES ('u_amy', 'Amy', 'amy', 'x', '{}', 0);
             INSERT INTO token (id, person, kind, name, hash, rights, created) VALUES ('t_a', 'u_amy', 'signed_in_device', 'b', 'h1', '{}', 0);
             INSERT INTO token (id, person, kind, name, hash, rights, created) VALUES ('t_b', 'u_amy', 'tool', 't', 'h2', '{}', 0);
             INSERT INTO device (id, module, module_device, name, kind, added, info) VALUES ('d_1', 'm', '1', 'Lamp', 'lamp', 0, '{}');
             INSERT INTO automation (type, id, document, changed) VALUES ('rule', 'hall', '{}', 0);
             INSERT INTO automation_draft (type, id, connection, assistant, person, why, made, changed) VALUES ('rule', 'hall', 't_c', 'a', 'u_amy', 'w', 0, 0);
             INSERT INTO screen (owner, document, changed) VALUES ('home', '{}', 0);
             INSERT INTO change (at, what, subject) VALUES (0, 'place.added', 'p_home');",
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let one = |sql: &str| -> Option<String> { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            one("SELECT value FROM meta WHERE key = 'format'").as_deref(),
            Some("14")
        );
        assert_eq!(one("SELECT home FROM device").as_deref(), Some("p_home"));
        assert_eq!(one("SELECT home FROM token WHERE id = 't_a'"), None);
        assert_eq!(
            one("SELECT home FROM token WHERE id = 't_b'").as_deref(),
            Some("p_home")
        );
        assert_eq!(
            one("SELECT home FROM automation WHERE type = 'rule' AND id = 'hall'").as_deref(),
            Some("p_home")
        );
        assert_eq!(
            one("SELECT home FROM automation_draft").as_deref(),
            Some("p_home")
        );
        assert_eq!(
            one("SELECT home FROM screen WHERE owner = 'home'").as_deref(),
            Some("p_home")
        );
        assert_eq!(one("SELECT home FROM change").as_deref(), Some("p_home"));
        // Format 2 on the way: a person without a sign-in, with a colour.
        conn.execute("INSERT INTO person (id, name, rights, created, colour) VALUES ('u_mia', 'Mia', '{}', 1, 'amber')", [])
            .unwrap();
        // Two homes can each have a document with the same id now.
        conn.execute(
            "INSERT INTO automation (home, type, id, document, changed) VALUES ('p_flat', 'rule', 'hall', '{}', 0)",
            [],
        )
        .unwrap();
        // Opening it again changes nothing.
        migrate_home(&conn).unwrap();
        assert_eq!(
            one("SELECT value FROM meta WHERE key = 'format'").as_deref(),
            Some("14")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn format_1_becomes_5_and_keeps_people_and_what_names_them() {
        let dir = std::env::temp_dir().join(format!("homesm-db-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let c = Connection::open(dir.join("home.db")).unwrap();
            c.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
                .unwrap();
            c.execute_batch(FORMAT_1).unwrap();
            c.execute_batch(
                "INSERT INTO person VALUES ('u_amy', 'Amy', 'amy', 'hash', '{\"home\":\"administer\"}', 1, NULL);
                 INSERT INTO token (id, person, kind, name, hash, rights, created)
                    VALUES ('t_1', 'u_amy', 'signed_in_device', 'Firefox', 'h', '{}', 1);",
            )
            .unwrap();
        }
        let db = Db::open(&dir).unwrap();
        let (format, tokens, user) = db
            .call(|d| {
                let e = |e: rusqlite::Error| e.to_string();
                let f: String = d.home.query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| r.get(0)).map_err(e)?;
                let t: i64 = d.home.query_row("SELECT count(*) FROM token", [], |r| r.get(0)).map_err(e)?;
                let u: String = d.home.query_row("SELECT user FROM person WHERE id = 'u_amy'", [], |r| r.get(0)).map_err(e)?;
                // A person without a sign-in, and a colour.
                d.home
                    .execute("INSERT INTO person (id, name, rights, created, colour) VALUES ('u_mia', 'Mia', '{}', 2, 'amber')", [])
                    .map_err(e)?;
                d.home.execute("DELETE FROM person WHERE id = 'u_amy'", []).map_err(e)?;
                let left: i64 = d.home.query_row("SELECT count(*) FROM token", [], |r| r.get(0)).map_err(e)?;
                assert_eq!(left, 0, "a person's tokens still go with the person");
                Ok((f, t, u))
            })
            .await
            .unwrap();
        assert_eq!((format.as_str(), tokens, user.as_str()), ("14", 1, "amy"));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A new `home.db` of format 2, as a program of format 2 creates it.
    const NEW_FORMAT_2: &str = "BEGIN;
        CREATE TABLE place (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
           parent TEXT REFERENCES place(id), ord INTEGER NOT NULL DEFAULT 0, icon TEXT);
        CREATE TABLE person (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, user TEXT UNIQUE,
           password_hash TEXT, rights TEXT NOT NULL, created INTEGER NOT NULL,
           language TEXT, colour TEXT);
        CREATE TABLE token (
           id TEXT PRIMARY KEY, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
           kind TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL UNIQUE,
           rights TEXT NOT NULL, read_all INTEGER NOT NULL DEFAULT 0,
           created INTEGER NOT NULL, last_used INTEGER, expires INTEGER);
        CREATE TABLE module (
           id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, program TEXT,
           memory_mib INTEGER, added INTEGER NOT NULL);
        CREATE TABLE device (
           id TEXT PRIMARY KEY, module TEXT NOT NULL, module_device TEXT NOT NULL,
           name TEXT NOT NULL, kind TEXT NOT NULL, kind_declared_by TEXT,
           place TEXT REFERENCES place(id) ON DELETE SET NULL,
           hidden INTEGER NOT NULL DEFAULT 0, added INTEGER NOT NULL,
           info TEXT NOT NULL, parts TEXT NOT NULL DEFAULT '{}',
           UNIQUE (module, module_device));
        CREATE TABLE value (
           id INTEGER PRIMARY KEY, device TEXT NOT NULL, part TEXT NOT NULL,
           capability TEXT NOT NULL, value TEXT NOT NULL,
           UNIQUE (device, part, capability, value));
        CREATE TABLE automation (
           type TEXT NOT NULL, id TEXT NOT NULL, document TEXT NOT NULL,
           changed INTEGER NOT NULL, changed_by TEXT, PRIMARY KEY (type, id));
        CREATE TABLE notification (
           id TEXT PRIMARY KEY, person TEXT NOT NULL, at INTEGER NOT NULL,
           body TEXT NOT NULL, answered TEXT);
        CREATE INDEX notification_by_person ON notification (person, at);
        CREATE TABLE change (
           id INTEGER PRIMARY KEY, at INTEGER NOT NULL, by TEXT, what TEXT NOT NULL,
           subject TEXT, before TEXT, after TEXT);
        INSERT INTO meta (key, value) VALUES ('format', '2');
        COMMIT;";

    /// A home of format 2 in use: people with and without a sign-in,
    /// presence, devices, documents, screens and the record of changes.
    const HOME_IN_USE: &str = r#"
        INSERT INTO meta (key, value) VALUES ('name', 'Our home'), ('time_zone', 'Europe/London'), ('setup_done', '1');
        INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'Our home', 'home', NULL, 0), ('p_hall', 'Hall', 'room', 'p_home', 1);
        INSERT INTO person (id, name, user, password_hash, rights, created, language, colour) VALUES
            ('u_amy', 'Amy', 'amy', 'hash', '{"home":"administer"}', 1, 'pl', 'teal'),
            ('u_mia', 'Mia', NULL, NULL, '{"home":"none"}', 2, NULL, 'amber');
        INSERT INTO token (id, person, kind, name, hash, rights, read_all, created, last_used, expires) VALUES
            ('t_b', 'u_amy', 'signed_in_device', 'Firefox', 'h1', '{}', 0, 1, 5, NULL),
            ('t_t', 'u_amy', 'tool', 'Display', 'h2', '{"home":"see"}', 1, 1, NULL, 99);
        INSERT INTO module (id, enabled, program, memory_mib, added) VALUES ('zigbee', 1, NULL, 48, 1);
        INSERT INTO device (id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts) VALUES
            ('d_phone', 'phones', 'ph1', 'Amy''s phone', 'phone', NULL, NULL, 0, 1, '{"device":"ph1"}', '{}'),
            ('d_tag', 'zigbee', '0x01', 'School bag', 'tag', NULL, 'p_hall', 0, 2, '{"device":"0x01"}', '{}'),
            ('d_motion', 'zigbee', '0x02', 'Hall motion', 'motion_sensor', 'person', 'p_hall', 1, 3, '{"device":"0x02"}', '{"main":"Hall"}');
        INSERT INTO value (id, device, part, capability, value) VALUES (1, 'd_motion', 'main', 'occupancy', 'occupied');
        INSERT INTO automation (type, id, document, changed, changed_by) VALUES
            ('rule', 'hall', '{"format":1,"type":"rule"}', 3, 'u_amy'), ('scene', 'night', '{"format":1,"type":"scene"}', 4, NULL);
        INSERT INTO automation_draft (type, id, connection, assistant, person, why, made, changed) VALUES
            ('rule', 'draft', 't_t', 'Claude', 'u_amy', 'asked for it', 5, 6);
        INSERT INTO notification (id, person, at, body, answered) VALUES ('n_1', 'u_amy', 7, '{"message":"Leak"}', 'ok');
        INSERT INTO change (id, at, by, what, subject, before, after) VALUES
            (1, 8, 'u_amy', 'setup', NULL, NULL, 'Our home'), (2, 9, 'u_amy', 'rule.saved', 'hall', NULL, '{}');
        INSERT INTO change_version (change, format, bytes, undoable, undoes) VALUES (2, 1, 2, 1, NULL);
        INSERT INTO helper (device, settings, state) VALUES ('d_helper', '{"format":1}', NULL);
        INSERT INTO screen (owner, document, changed) VALUES ('home', '{"format":1}', 10), ('u_amy', '{"format":1}', 11);
        INSERT INTO list_item (id, list, text, done, due, added, done_at) VALUES ('i_1', 'd_list', 'Milk', 0, NULL, 12, NULL);
        INSERT INTO person_channel (person, device, part, ord) VALUES ('u_amy', 'd_phone', 'main', 0);
        INSERT INTO second_step (person, set_at) VALUES ('u_amy', 13);
        INSERT INTO device_icon (device, icon) VALUES ('d_tag', 'bag');
        INSERT INTO radio_place (module, network, radio, place) VALUES ('zigbee', 'n1', 'r1', 'p_hall');
        INSERT INTO device_part_map (device, parts) VALUES ('d_motion', '{"main":"1"}');
        INSERT INTO device_replacement (change, device, at, undone, doc) VALUES (2, 'd_motion', 14, 0, '{}');
        INSERT INTO multihome (person, since) VALUES ('u_amy', 15);
        INSERT INTO home_link (id, person, address, name, home, remote, added, last_reached) VALUES
            ('l_1', 'u_amy', 'https://cottage', 'Cottage', 'h_1', 'r', 16, NULL);
        INSERT INTO person_presence (home, person, role, tracking, tracking_off_by, share, leave_delay_ms, sources) VALUES
            ('p_home', 'u_amy', 'resident', 1, NULL, 'household', 120000, '[{"device":"d_phone","part":"main"}]'),
            ('p_home', 'u_mia', 'resident', 1, NULL, 'household', 300000, '[{"device":"d_tag","part":"main"}]');
        INSERT INTO household (home, activity, holiday) VALUES ('p_home', '{"parts":[{"device":"d_motion","part":"main"}]}', NULL);
    "#;

    /// Every table's columns and rows, each row as text, sorted.
    fn contents(conn: &Connection) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
        let mut st = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        let tables: Vec<String> = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        tables
            .into_iter()
            .map(|t| {
                let cols = columns(conn, &t);
                let rows = rows(conn, &t, &cols);
                (t, (cols, rows))
            })
            .collect()
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut st = conn.prepare(&format!("PRAGMA table_info(\"{table}\")")).unwrap();
        st.query_map([], |r| r.get(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn rows(conn: &Connection, table: &str, cols: &[String]) -> Vec<String> {
        let list: Vec<String> = cols.iter().map(|c| format!("\"{c}\"")).collect();
        let mut st = conn
            .prepare(&format!("SELECT {} FROM \"{table}\"", list.join(", ")))
            .unwrap();
        let mut out: Vec<String> = st
            .query_map([], |r| {
                (0..cols.len())
                    .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| v.join(" | "))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        out.sort();
        out
    }

    fn schema(conn: &Connection) -> Vec<(String, String, Option<String>)> {
        let mut st = conn
            .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// `person.language` as formats before 13 had it.
    const LANGUAGE_AGAIN: &str = "
        ALTER TABLE person ADD COLUMN language TEXT;
        UPDATE person SET language = json_extract(region, '$.language');";

    #[test]
    fn format_12_becomes_13_with_the_language_and_the_first_day_in_the_region() {
        let conn = home_in_memory().unwrap();
        conn.execute_batch(LANGUAGE_AGAIN).unwrap();
        conn.execute_batch(
            r#"ALTER TABLE person DROP COLUMN region;
        ALTER TABLE holiday_area DROP COLUMN school;
               UPDATE meta SET value = '12' WHERE key = 'format';
               INSERT INTO person (id, name, rights, created, language) VALUES
                   ('u_mark', 'Mark', '{}', 1, NULL), ('u_amy', 'Amy', '{}', 2, 'fr'),
                   ('u_ted', 'Ted', '{}', 3, NULL), ('u_mia', 'Mia', '{}', 4, 'de');
               INSERT INTO calendar_view (home, person, doc, changed) VALUES
                   ('p_home', 'u_amy', '{"format":1,"sets":[],"settings":{"first_day":"sun","kids":true}}', 5),
                   ('p_cottage', 'u_amy', '{"format":1,"sets":[],"settings":{"first_day":"mon"}}', 7),
                   ('p_flat', 'u_amy', '{"format":1,"sets":[]}', 9),
                   ('p_home', 'u_ted', '{"format":1,"sets":[],"settings":{"first_day":"sat"}}', 5),
                   ('p_home', 'u_mark', '{"format":1,"sets":[]}', 5);"#,
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let mut st = conn
            .prepare("SELECT id, region FROM person ORDER BY created")
            .unwrap();
        let regions: Vec<(String, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let at = |i: usize| regions[i].1.as_deref();
        assert_eq!(at(0), None, "who chose nothing has nothing");
        assert_eq!(
            at(1),
            Some(r#"{"format":1,"first_day":"mon"}"#),
            "the first day they chose last, in whichever home"
        );
        assert_eq!(at(2), Some(r#"{"format":1,"first_day":"sat"}"#));
        assert_eq!(at(3), Some(r#"{"format":1,"language":"de"}"#));
        let one = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(one("SELECT value FROM meta WHERE key = 'language'"), "fr");
        assert_eq!(
            one("SELECT doc FROM calendar_view WHERE home = 'p_home' AND person = 'u_amy'"),
            r#"{"format":1,"sets":[],"settings":{"kids":true}}"#
        );
        assert!(!columns(&conn, "person").contains(&"language".to_owned()));
    }

    #[test]
    fn format_2_with_people_and_presence_becomes_5_and_loses_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute_batch(NEW_FORMAT_2).unwrap();
        conn.execute_batch(ADDED_TABLES).unwrap();
        conn.execute_batch(HOME_IN_USE).unwrap();
        let before = contents(&conn);

        migrate_home(&conn).unwrap();

        let one = |sql: &str| -> Option<String> { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            one("SELECT value FROM meta WHERE key = 'format'").as_deref(),
            Some("14")
        );
        assert_eq!(one("SELECT max(region) FROM person"), None);
        assert_eq!(
            one("SELECT value FROM meta WHERE key = 'language'").as_deref(),
            Some("pl"),
            "the first person's, for a home that did not keep its own"
        );
        conn.execute_batch(LANGUAGE_AGAIN).unwrap();
        conn.execute("UPDATE person SET language = 'pl' WHERE id = 'u_amy'", [])
            .unwrap();
        // Every row of every table is there, with what each column held.
        for (table, (cols, rows_before)) in &before {
            let now = columns(&conn, table);
            for c in cols {
                assert!(now.contains(c), "{table}.{c} is gone");
            }
            let mut rows_after = rows(&conn, table, cols);
            let mut rows_before = rows_before.clone();
            if table == "meta" {
                // The format, the mark the upgrade to format 12 leaves and
                // the home's language, which that to 13 adds.
                let format = |r: &String| {
                    ["format", "energy_decide", "language"]
                        .iter()
                        .any(|k| r.starts_with(&format!("Text(\"{k}\")")))
                };
                rows_before.retain(|r| !format(r));
                rows_after.retain(|r| !format(r));
            }
            assert_eq!(rows_after, rows_before, "{table}");
        }
        // Everything is the first home's; a signed-in browser has no home.
        assert_eq!(
            one("SELECT group_concat(DISTINCT home) FROM device").as_deref(),
            Some("p_home")
        );
        assert_eq!(one("SELECT home FROM token WHERE id = 't_b'"), None);
        assert_eq!(
            one("SELECT home FROM token WHERE id = 't_t'").as_deref(),
            Some("p_home")
        );
        for table in ["automation", "automation_draft", "screen", "change"] {
            assert_eq!(
                one(&format!("SELECT group_concat(DISTINCT home) FROM {table}")).as_deref(),
                Some("p_home"),
                "{table}"
            );
        }
        let broken: i64 = conn
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(broken, 0);
        assert_eq!(one("PRAGMA integrity_check").as_deref(), Some("ok"));
        // What names a person or a device still goes with it.
        conn.execute("DELETE FROM person WHERE id = 'u_mia'", []).unwrap();
        assert_eq!(
            one("SELECT group_concat(person) FROM person_presence").as_deref(),
            Some("u_amy")
        );
        conn.execute("DELETE FROM device WHERE id = 'd_tag'", []).unwrap();
        let icons: i64 = conn
            .query_row("SELECT count(*) FROM device_icon", [], |r| r.get(0))
            .unwrap();
        assert_eq!(icons, 0);
    }

    /// Two homes of one household: what a file of format 3 holds.
    const TWO_HOMES: &str = "
        INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'Our home', 'home', NULL, 0), ('p_flat', 'Flat', 'home', NULL, 1);
        INSERT INTO person (id, name, user, password_hash, rights, created) VALUES ('u_amy', 'Amy', 'amy', 'h', '{\"home\":\"administer\"}', 0);
        INSERT INTO person (id, name, rights, created, colour) VALUES ('u_mia', 'Mia', '{}', 1, 'amber');
        INSERT INTO device (id, module, module_device, name, kind, added, info, home) VALUES ('d_1', 'm', '1', 'Lamp', 'lamp', 0, '{}', 'p_flat');
        INSERT INTO automation (home, type, id, document, changed) VALUES ('p_home', 'rule', 'hall', '{}', 0), ('p_flat', 'rule', 'hall', '{}', 0);
        INSERT INTO screen (home, owner, document, changed) VALUES ('p_flat', 'home', '{}', 0);
        INSERT INTO change (at, what, home) VALUES (0, 'home.added', 'p_flat');
        INSERT INTO person_presence (home, person, role, tracking, share, leave_delay_ms, sources) VALUES ('p_home', 'u_mia', 'resident', 1, 'household', 0, '[]');";

    #[test]
    fn format_3_becomes_5_and_loses_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .unwrap();
        // A new file, as a program of format 3 makes it.
        conn.execute_batch(FORMAT_1).unwrap();
        conn.execute_batch(ADDED_TABLES).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute_batch(FORMAT_1_TO_2).unwrap();
        conn.execute_batch(FORMAT_2_TO_3).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(TWO_HOMES).unwrap();
        let before = contents(&conn);

        migrate_home(&conn).unwrap();

        let one = |sql: &str| -> Option<String> { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            one("SELECT value FROM meta WHERE key = 'format'").as_deref(),
            Some("14")
        );
        conn.execute_batch(LANGUAGE_AGAIN).unwrap();
        for (table, (cols, rows_before)) in &before {
            let mut after = rows(&conn, table, cols);
            let mut rows_before = rows_before.clone();
            if table == "meta" {
                // The format, the mark the upgrade to format 12 leaves and
                // the home's language, which that to 13 adds.
                let format = |r: &String| {
                    ["format", "energy_decide", "language"]
                        .iter()
                        .any(|k| r.starts_with(&format!("Text(\"{k}\")")))
                };
                rows_before.retain(|r| !format(r));
                after.retain(|r| !format(r));
            }
            assert_eq!(after, rows_before, "{table}");
        }
        // A household: no homes' rows, no memberships, no installation rights.
        let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(n("SELECT count(*) FROM home"), 0);
        assert_eq!(n("SELECT count(*) FROM membership"), 0);
        assert_eq!(n("SELECT count(*) FROM person WHERE installation IS NOT NULL"), 0);
        // Format 5: nobody is in a group, so everyone keeps their rights.
        assert_eq!(n("SELECT count(*) FROM person_group"), 0);
        assert_eq!(n("SELECT count(*) FROM group_member"), 0);
        // A group goes with its home, and who is in it with the group and with the person.
        conn.execute_batch(
            "INSERT INTO place (id, name, type) VALUES ('p_cottage', 'Cottage', 'home');
             INSERT INTO person_group (id, home, rights, role, made) VALUES ('g_a', 'p_cottage', '{\"home\":\"see\"}', 'visitor', 1), ('g_b', 'p_home', '{\"home\":\"see\"}', 'visitor', 1);
             INSERT INTO group_member (home, person, grp) VALUES ('p_cottage', 'u_amy', 'g_a'), ('p_home', 'u_amy', 'g_b');
             DELETE FROM place WHERE id = 'p_cottage';",
        )
        .unwrap();
        assert_eq!(n("SELECT count(*) FROM person_group"), 1);
        assert_eq!(n("SELECT count(*) FROM group_member"), 1);
        conn.execute_batch("DELETE FROM group_member; DELETE FROM person_group;")
            .unwrap();
        // A membership goes with its person and with its home.
        conn.execute_batch(
            "INSERT INTO home (id, kind) VALUES ('p_flat', 'residence');
             INSERT INTO membership (home, person, rights, since) VALUES ('p_flat', 'u_amy', '{\"home\":\"administer\"}', 2), ('p_home', 'u_mia', '{\"home\":\"none\"}', 2);
             DELETE FROM person WHERE id = 'u_mia';
             DELETE FROM place WHERE id = 'p_flat';",
        )
        .unwrap();
        assert_eq!(n("SELECT count(*) FROM membership"), 0);
        assert_eq!(n("SELECT count(*) FROM home"), 0);
    }

    #[test]
    fn format_5_opens_unchanged() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migrate_home(&conn).unwrap();
        conn.execute_batch(TWO_HOMES).unwrap();
        conn.execute_batch(
            "INSERT INTO home (id, kind, paused_by, paused_at) VALUES ('p_home', 'common', NULL, NULL), ('p_flat', 'residence', 'u_amy', 5);
             INSERT INTO membership (home, person, rights, since) VALUES ('p_flat', 'u_amy', '{\"home\":\"administer\"}', 2);
             UPDATE person SET installation = 'administer' WHERE id = 'u_amy';
             INSERT OR REPLACE INTO meta (key, value) VALUES ('use', 'building');
             INSERT INTO person_group (id, home, preset, name, rights, role, made) VALUES ('g_hosts_flat', 'p_flat', 'hosts', NULL, '{\"home\":\"administer\"}', 'resident', 3);
             INSERT INTO group_member (home, person, grp) VALUES ('p_flat', 'u_amy', 'g_hosts_flat');",
        )
        .unwrap();
        let (shape, data) = (schema(&conn), contents(&conn));
        migrate_home(&conn).unwrap();
        assert_eq!(schema(&conn), shape);
        assert_eq!(contents(&conn), data);
    }

    /// Every table, index and trigger of a file as SQLite keeps it: its kind,
    /// name, table and SQL, SQLite's own indexes of keys too.
    fn master(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        let mut st = conn
            .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_picture_stands_last_in_its_row() {
        // SQLite reaches a column behind a large value by reading through that
        // value: the list of 50 photos by when they came would read them all.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migrate_home(&conn).unwrap();
        for table in ["screen_picture", "panel_photo"] {
            let last: String = conn
                .query_row(
                    "SELECT name FROM pragma_table_info(?1) ORDER BY cid DESC LIMIT 1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(last, "bytes", "{table}");
        }
    }

    #[test]
    fn a_new_home_db_is_an_upgraded_one() {
        // A file of format 1, as the first programs made it, taken through
        // every upgrade.
        let upgraded = Connection::open_in_memory().unwrap();
        upgraded
            .execute_batch(
                "PRAGMA foreign_keys = ON; CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )
            .unwrap();
        upgraded.execute_batch(FORMAT_1).unwrap();
        migrate_home(&upgraded).unwrap();
        // HOME_TABLES is its every table and index but meta, as SQLite keeps
        // them, in SQLite's order.
        let mut st = upgraded
            .prepare("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name <> 'meta' ORDER BY rowid")
            .unwrap();
        let text: String = st
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|sql| format!("{};\n", sql.unwrap()))
            .collect();
        assert!(
            HOME_TABLES == text,
            "crates/homesm-core/src/db/home.sql is to be, to the byte:\n{text}"
        );
        // A new file made in one go has the same tables, indexes and
        // triggers, SQLite's own indexes of keys too, the same format, and
        // nothing else.
        let new = Connection::open_in_memory().unwrap();
        new.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migrate_home(&new).unwrap();
        let shape = master(&upgraded);
        assert!(shape.len() > 100, "{}", shape.len());
        assert_eq!(master(&new), shape);
        // The mark the upgrade to format 12 leaves is the first load's to
        // take (energy/switch.rs): a new file has none.
        let mark = |c: &Connection| -> i64 {
            c.query_row("SELECT count(*) FROM meta WHERE key = 'energy_decide'", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!((mark(&upgraded), mark(&new)), (1, 0));
        upgraded
            .execute_batch("DELETE FROM meta WHERE key = 'energy_decide'")
            .unwrap();
        assert_eq!(contents(&new), contents(&upgraded));
        let one = |c: &Connection, sql: &str| -> String { c.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(one(&new, "SELECT value FROM meta WHERE key = 'format'"), "14");
        assert_eq!(one(&new, "PRAGMA integrity_check"), "ok");
        // Opened again, it is as it was.
        migrate_home(&new).unwrap();
        assert_eq!(master(&new), shape);
        // home_in_memory is such a file.
        assert_eq!(master(&home_in_memory().unwrap()), shape);
    }

    #[test]
    fn a_new_home_db_that_fails_is_left_without_tables() {
        // A file whose making stops half-way keeps nothing of it: the next
        // start makes it whole.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); CREATE TABLE helper (x);",
        )
        .unwrap();
        let e = migrate_home(&conn).unwrap_err();
        assert!(e.contains("cannot create home.db"), "{e}");
        assert!(conn.is_autocommit(), "no transaction is left open");
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 2, "meta and the table in the way");
        conn.execute_batch("DROP TABLE helper;").unwrap();
        migrate_home(&conn).unwrap();
        assert_eq!(master(&conn), master(&home_in_memory().unwrap()));
    }

    /// A file of format 14 made one of format 10 again.
    const BACK_TO_10: &str = "
        ALTER TABLE person ADD COLUMN language TEXT;
        ALTER TABLE person DROP COLUMN region;
        ALTER TABLE holiday_area DROP COLUMN school;
        DROP TABLE energy_home;
        ALTER TABLE token DROP COLUMN pq;
        UPDATE meta SET value = '10' WHERE key = 'format';";

    #[test]
    fn format_10_becomes_11_with_no_token_used_from_outside() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_home(&conn).unwrap();
        conn.execute_batch(BACK_TO_10).unwrap();
        conn.execute_batch(
            "INSERT INTO person (id, name, rights, created) VALUES ('u_amy', 'Amy', '{}', 1);
             INSERT INTO token (id, person, kind, name, hash, rights, created, last_used)
                VALUES ('t_a', 'u_amy', 'signed_in_device', 'Firefox', 'h', '{}', 1, 2);",
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let format: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(format, "14");
        let pq: Option<i64> = conn
            .query_row("SELECT pq FROM token WHERE id = 't_a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(pq, None, "never used from outside, as far as anyone knows");
    }

    /// A file of format 14 made one of format 9 again, for the steps before.
    const BACK_TO_9: &str = "
        ALTER TABLE person ADD COLUMN language TEXT;
        ALTER TABLE person DROP COLUMN region;
        ALTER TABLE holiday_area DROP COLUMN school;
        DROP TABLE energy_home;
        ALTER TABLE token DROP COLUMN pq;
        DROP INDEX calendar_event_by_change;
        DROP TABLE calendar_tombstone;
        DROP TABLE calendar_view;
        DROP TABLE calendar_synced;
        DROP TABLE person_wish;
        ALTER TABLE person DROP COLUMN kids_name;
        ALTER TABLE household DROP COLUMN holiday_from_calendars;
        ALTER TABLE calendar DROP COLUMN owner;
        ALTER TABLE calendar DROP COLUMN people;
        ALTER TABLE calendar DROP COLUMN every;
        ALTER TABLE calendar DROP COLUMN colour;
        ALTER TABLE calendar DROP COLUMN levels;
        ALTER TABLE calendar DROP COLUMN grants;
        ALTER TABLE calendar DROP COLUMN mark;
        ALTER TABLE calendar DROP COLUMN trusted;
        ALTER TABLE calendar DROP COLUMN edit;
        ALTER TABLE calendar DROP COLUMN shares;
        ALTER TABLE calendar DROP COLUMN hidden_since;
        ALTER TABLE calendar DROP COLUMN changes;
        ALTER TABLE calendar DROP COLUMN tombstones_from;
        ALTER TABLE calendar_event DROP COLUMN zone;
        ALTER TABLE calendar_event DROP COLUMN place;
        ALTER TABLE calendar_event DROP COLUMN place_zone;
        ALTER TABLE calendar_event DROP COLUMN place_point;
        ALTER TABLE calendar_event DROP COLUMN end_zone;
        DROP TABLE calendar_place;
        ALTER TABLE calendar_event DROP COLUMN people;
        ALTER TABLE calendar_event DROP COLUMN tags;
        ALTER TABLE calendar_event DROP COLUMN colour;
        ALTER TABLE calendar_event DROP COLUMN status;
        ALTER TABLE calendar_event DROP COLUMN busy;
        ALTER TABLE calendar_event DROP COLUMN private;
        ALTER TABLE calendar_event DROP COLUMN reminders;
        ALTER TABLE calendar_event DROP COLUMN repeat_skip;
        ALTER TABLE calendar_event DROP COLUMN overrides;
        ALTER TABLE calendar_event DROP COLUMN attendees;
        ALTER TABLE calendar_event DROP COLUMN created;
        ALTER TABLE calendar_event DROP COLUMN changed;
        ALTER TABLE calendar_event DROP COLUMN created_by;
        ALTER TABLE calendar_event DROP COLUMN sequence;
        ALTER TABLE calendar_event DROP COLUMN origin;
        ALTER TABLE calendar_event DROP COLUMN copies;
        ALTER TABLE calendar_event DROP COLUMN change;
        ALTER TABLE calendar_event DROP COLUMN icon;
        ALTER TABLE calendar_event DROP COLUMN star;
        ALTER TABLE calendar_event DROP COLUMN lists;
        UPDATE meta SET value = '9' WHERE key = 'format';";

    #[test]
    fn format_9_becomes_10_with_every_calendar_the_homes_at_full() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_home(&conn).unwrap();
        conn.execute_batch(BACK_TO_9).unwrap();
        conn.execute_batch(
            r#"INSERT INTO calendar (device, soon) VALUES ('d_family', 30);
               INSERT INTO calendar_event (id, calendar, title, starts, ends, repeat, skipped, notes, added)
                  VALUES ('a1@homesm', 'd_family', 'Dentist', '2026-11-24T09:00:00.000Z',
                          '2026-11-24T10:00:00.000Z', NULL, NULL, 'Bring the card', 1795392000000),
                         ('b2@homesm', 'd_family', 'Bins out', '2026-11-26', '2026-11-26', 'FREQ=WEEKLY',
                          '["2026-12-03"]', NULL, 1795392000001);
               INSERT INTO household (home, activity, holiday)
                  VALUES ('p_home', '{}', '{"from":"2026-12-20","until":"2026-12-27"}');
               INSERT INTO person (id, name, rights, created) VALUES ('u_mia', 'Mia', '{}', 1);"#,
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let text = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(
            n("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'format'"),
            14
        );
        // The calendar is the home's, at full for whoever sees its device.
        assert_eq!(
            n(
                "SELECT count(*) FROM calendar WHERE device = 'd_family' AND soon = 30 AND owner IS NULL
               AND people IS NULL AND every IS NULL
               AND levels IS NULL AND grants IS NULL AND mark IS NULL AND trusted = 0 AND edit = 0
               AND shares IS NULL AND hidden_since IS NULL AND changes = 0 AND tombstones_from = 0"
            ),
            1
        );
        // Every event keeps what it had, and is confirmed, busy, not private
        // and in the home's time zone.
        assert_eq!(
            n(
                "SELECT count(*) FROM calendar_event WHERE zone IS NULL AND status IS NULL AND busy = 1
               AND private = 0 AND people IS NULL AND tags IS NULL AND reminders IS NULL
               AND overrides IS NULL AND copies IS NULL AND origin IS NULL AND created_by IS NULL
               AND sequence = 0 AND change = 0 AND created = added AND changed = added"
            ),
            2
        );
        assert_eq!(
            text("SELECT title || '|' || notes || '|' || starts FROM calendar_event WHERE id = 'a1@homesm'"),
            "Dentist|Bring the card|2026-11-24T09:00:00.000Z"
        );
        assert_eq!(
            text("SELECT repeat || skipped FROM calendar_event WHERE id = 'b2@homesm'"),
            r#"FREQ=WEEKLY["2026-12-03"]"#
        );
        assert_eq!(n("SELECT count(*) FROM calendar_tombstone"), 0);
        assert_eq!(n("SELECT count(*) FROM calendar_view"), 0);
        // Everyone is called by their name in the Kids view, and a child
        // has the usual four wishes.
        assert_eq!(
            n("SELECT count(*) FROM person WHERE id = 'u_mia' AND kids_name IS NULL"),
            1
        );
        assert_eq!(n("SELECT count(*) FROM person_wish"), 0);
        // A synced event's people and colour are kept by the core, by its
        // calendar and its id at the module.
        conn.execute(
            "INSERT INTO calendar_synced (calendar, event, people, colour, changed, changed_by)
             VALUES ('d_gcal_amy', 'e2z6r4', '[\"u_mia\"]', 'teal', 1, 'u_amy')",
            [],
        )
        .unwrap();
        assert_eq!(
            text("SELECT people || colour FROM calendar_synced WHERE calendar = 'd_gcal_amy'"),
            r#"["u_mia"]teal"#
        );
        // The household's holiday stays, and calendars only suggest one.
        assert_eq!(
            n("SELECT count(*) FROM household WHERE holiday_from_calendars IS NULL AND holiday IS NOT NULL"),
            1
        );
        // A removal leaves a tombstone that a sync from before it finds.
        conn.execute_batch(
            "INSERT INTO calendar_tombstone (calendar, id, change, at) VALUES ('d_family', 'c3@homesm', 1, 1);
             UPDATE calendar SET changes = 1 WHERE device = 'd_family';",
        )
        .unwrap();
        assert_eq!(
            n(
                "SELECT count(*) FROM calendar_tombstone t JOIN calendar c ON c.device = t.calendar
               WHERE t.change > c.tombstones_from AND t.change <= c.changes"
            ),
            1
        );
    }

    const BACK_TO_8: &str = "
        ALTER TABLE person_presence DROP COLUMN position;
        DROP TABLE zones;
        UPDATE meta SET value = '8' WHERE key = 'format';";

    #[test]
    fn format_8_becomes_9_with_everyone_off_and_on_the_map() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_home(&conn).unwrap();
        conn.execute_batch(BACK_TO_9).unwrap();
        conn.execute_batch(BACK_TO_8).unwrap();
        conn.execute_batch(
            "INSERT INTO person (id, name, rights, created) VALUES ('u_amy', 'Amy', '{\"home\":\"administer\"}', 1);
             INSERT INTO person_presence (home, person, role, tracking, share, leave_delay_ms, sources)
                VALUES ('p_home', 'u_amy', 'resident', 1, 'household', 120000, '[]');",
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            n("SELECT count(*) FROM person_presence WHERE position IS NULL"),
            1
        );
        assert_eq!(n("SELECT count(*) FROM zones"), 0);
        assert_eq!(
            n("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'format'"),
            HOME_FORMAT
        );
        let p = crate::presence::Settings::default();
        assert!(!p.own_location && p.on_map, "the defaults: off, and on the map");
    }

    /// A file of format 8 made one of format 7 again, for the steps before.
    const BACK_TO_7: &str = "
        ALTER TABLE person_presence DROP COLUMN position;
        DROP TABLE zones;
        ALTER TABLE list_item DROP COLUMN added_by;
        ALTER TABLE list_item DROP COLUMN done_by;
        ALTER TABLE list_item DROP COLUMN position;
        ALTER TABLE list_item DROP COLUMN changed;
        ALTER TABLE list_item DROP COLUMN more;
        DROP TABLE list;
        DROP TABLE list_remembered;
        UPDATE meta SET value = '7' WHERE key = 'format';";

    #[test]
    fn format_7_becomes_8_with_items_in_the_order_they_were_added() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_home(&conn).unwrap();
        conn.execute_batch(BACK_TO_9).unwrap();
        conn.execute_batch(BACK_TO_7).unwrap();
        conn.execute_batch(
            "INSERT INTO list_item (id, list, text, done, due, added, done_at) VALUES
                ('i_b', 'd_shop', 'Bread', 0, NULL, 20, NULL),
                ('i_a', 'd_shop', 'Milk', 1, NULL, 10, 30),
                ('i_c', 'd_shop', 'Eggs', 0, NULL, 20, NULL),
                ('i_x', 'd_jobs', 'Bins', 0, '2026-11-12', 5, NULL);",
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let rows: Vec<(String, i64, i64)> = conn
            .prepare("SELECT id, position, changed FROM list_item ORDER BY list, position")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .flatten()
            .collect();
        let row = |id: &str, p: i64, c: i64| (id.to_owned(), p, c);
        assert_eq!(
            rows,
            vec![
                row("i_x", 1024, 5),
                row("i_a", 1024, 30),
                row("i_b", 2048, 20),
                row("i_c", 3072, 20)
            ]
        );
        let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            n("SELECT count(*) FROM list") + n("SELECT count(*) FROM list_remembered"),
            0
        );
        assert_eq!(
            n("SELECT count(*) FROM list_item WHERE added_by IS NULL AND more IS NULL"),
            4
        );
        assert_eq!(
            n("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'format'"),
            HOME_FORMAT
        );
    }

    #[test]
    fn format_6_becomes_7_with_every_group_at_the_top() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        migrate_home(&conn).unwrap();
        // A file of format 6: groups without a parent, people in several.
        conn.execute_batch(BACK_TO_9).unwrap();
        conn.execute_batch(BACK_TO_7).unwrap();
        conn.execute_batch(
            "ALTER TABLE person_group DROP COLUMN parent;
             UPDATE meta SET value = '6' WHERE key = 'format';
             INSERT INTO place (id, name, type) VALUES ('p_home', 'Home', 'home');
             INSERT INTO person (id, name, rights, created) VALUES ('u_bob', 'Bob', '{\"home\":\"none\"}', 1);
             INSERT INTO person_group (id, home, preset, name, rights, role, made) VALUES
                ('g_guests', 'p_home', 'guests', NULL, '{\"home\":\"none\"}', 'visitor', 1),
                ('g_garage', 'p_home', NULL, 'Garage', '{\"home\":\"none\"}', 'visitor', 2);
             INSERT INTO group_member (home, person, grp) VALUES ('p_home', 'u_bob', 'g_guests'), ('p_home', 'u_bob', 'g_garage');",
        )
        .unwrap();
        migrate_home(&conn).unwrap();
        let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            conn.query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            HOME_FORMAT.to_string()
        );
        assert_eq!(n("SELECT count(*) FROM person_group WHERE parent IS NULL"), 2);
        assert_eq!(n("SELECT count(*) FROM group_member WHERE person = 'u_bob'"), 2);
        let g = crate::groups::load(&conn).unwrap();
        assert!(g.by_id.values().all(|x| x.parent.is_none()));
        assert_eq!(g.ids_of("p_home", "u_bob").len(), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn opens_and_calls() {
        let dir = std::env::temp_dir().join(format!("homesm-db-{}", homesm_base::ids::random(6)));
        let db = Db::open(&dir).unwrap();
        let n: i64 = db
            .call(|d| {
                d.home
                    .query_row("SELECT count(*) FROM place", [], |r| r.get(0))
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        assert_eq!(n, 0);
        // Opening again finds the same format.
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A connection's lookaside in use now and at its most so far
    /// (`SQLITE_DBSTATUS_LOOKASIDE_USED`), in slots.
    #[allow(unsafe_code)]
    fn lookaside_used(c: &Connection) -> (i32, i32) {
        let (mut now, mut most) = (0, 0);
        // SAFETY: `c` is open and used by nothing else meanwhile; SQLite
        // writes the two counts it is given and keeps neither pointer.
        let rc = unsafe {
            rusqlite::ffi::sqlite3_db_status(
                c.handle(),
                rusqlite::ffi::SQLITE_DBSTATUS_LOOKASIDE_USED,
                &mut now,
                &mut most,
                0,
            )
        };
        assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
        (now, most)
    }

    #[test]
    fn a_chat_files_connections_have_no_lookaside_and_home_dbs_keeps_sqlites() {
        let dir = std::env::temp_dir().join(format!("homesm-db-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let home = open_file(&dir.join("home.db"), true).unwrap();
        migrate_home(&home).unwrap();
        let n: i64 = home
            .query_row("SELECT count(*) FROM person", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        // The writer's connection of a chat file: its tables made, a row
        // written and the messages counted, cached statements among them.
        let path = dir.join("chat.db");
        let f = open_chat(&path).unwrap();
        f.conn
            .execute("INSERT INTO meta (key, value) VALUES ('probe', 'x')", [])
            .unwrap();
        for _ in 0..3 {
            let n: i64 = f
                .conn
                .prepare_cached("SELECT count(*) FROM message WHERE conversation = ?1")
                .unwrap()
                .query_row(["cv_a"], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0);
        }
        assert_eq!(lookaside_used(&f.conn), (0, 0), "the writer's");
        // A read of it off the writer.
        let r = open_chat_read(&path).unwrap();
        let n: i64 = r
            .query_row("SELECT count(*) FROM message", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0);
        assert_eq!(lookaside_used(&r), (0, 0), "a reader's");
        // home.db's connection kept SQLite's lookaside and used it.
        assert!(lookaside_used(&home).1 > 0, "{:?}", lookaside_used(&home));
        drop((f, r, home));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The places of a source's text that allow unsafe code outside its
    /// tests: a module `#[cfg(test)]` (to its closing brace at its own
    /// indentation) and a file of tests (`#![cfg(test)]`) are left out.
    /// Each place is its line's number, counted from 1.
    fn unsafe_allowed(text: &str) -> Vec<usize> {
        let allows = |l: &str| {
            let code = l.split("//").next().unwrap_or_default();
            ["allow", "expect"].iter().any(|w| {
                code.match_indices(w).any(|(i, _)| {
                    let rest = code[i + w.len()..].trim_start();
                    rest.starts_with('(')
                        && rest[1..]
                            .split(')')
                            .next()
                            .is_some_and(|inside| inside.split(',').any(|x| x.trim() == "unsafe_code"))
                })
            })
        };
        if text.lines().any(|l| l.trim() == "#![cfg(test)]") {
            return Vec::new();
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut found = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let l = lines[i].trim();
            let test_mod = l == "#[cfg(test)]"
                && lines
                    .get(i + 1)
                    .is_some_and(|n| n.trim_start().starts_with("mod ") && n.trim_end().ends_with('{'));
            if test_mod {
                // Past its closing brace, which rustfmt (cargo fmt --check,
                // in every check) sets alone at the module's own indentation,
                // whatever braces and quotes stand in its strings and characters.
                let open = lines[i + 1];
                let close = format!("{}}}", &open[..open.len() - open.trim_start().len()]);
                let mut j = i + 2;
                while j < lines.len() && lines[j].trim_end() != close {
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            if allows(lines[i]) {
                found.push(i + 1);
            }
            i += 1;
        }
        found
    }

    /// The workspace denies unsafe code (Cargo.toml's lints, which every
    /// crate takes), and the places that allow it outside tests are the
    /// call that turns SQLite's lookaside off for chat's files and a CSV's
    /// kept connection, in [`lookaside_off`], and the two functions that let
    /// go of the start's code, which the system calls behind them need
    /// (`homesm-modkit/src/pages.rs`: `let_go` and `read_only_segments`;
    /// CLAUDE.md): an `allow(unsafe_code)` anywhere else
    /// outside tests, or a crate that does not take the workspace's lints,
    /// fails here, in every check. The Android app's library
    /// (`homesm-link-android`) is no part of the program and is called
    /// through JNI, which has no safe form: its two named files may allow
    /// unsafe code, and nothing else of it.
    #[test]
    fn the_one_unsafe_call_is_lookaside_off() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let workspace = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(
            workspace.contains("unsafe_code = \"deny\""),
            "the workspace denies unsafe code"
        );
        fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    // A crate's own tests, and its build's output.
                    if name != "tests" && name != "target" {
                        sources(&p, out);
                    }
                } else if name.ends_with(".rs") && name != "tests.rs" && !name.starts_with("tests_") {
                    out.push(p);
                }
            }
        }
        let mut crates = 0;
        let mut files = Vec::new();
        for e in std::fs::read_dir(root.join("crates")).unwrap().flatten() {
            let toml = e.path().join("Cargo.toml");
            let Ok(t) = std::fs::read_to_string(&toml) else {
                continue;
            };
            crates += 1;
            let lints = t.split("[lints]").nth(1).and_then(|s| s.split("\n[").next());
            assert!(
                lints.is_some_and(|l| l.lines().any(|x| x.trim().replace(' ', "") == "workspace=true")),
                "{} takes the workspace's lints",
                toml.display()
            );
            sources(&e.path(), &mut files);
        }
        assert!(
            crates > 10 && files.len() > 100,
            "{crates} crates, {} files",
            files.len()
        );
        let mut found = Vec::new();
        for f in &files {
            let text = std::fs::read_to_string(f).unwrap();
            for line in unsafe_allowed(&text) {
                found.push((
                    f.strip_prefix(&root)
                        .unwrap_or(f)
                        .to_string_lossy()
                        .replace('\\', "/"),
                    line,
                ));
            }
        }
        // The one: inside lookaside_off.
        let db = std::fs::read_to_string(root.join("crates/homesm-core/src/db.rs")).unwrap();
        let start = db
            .lines()
            .position(|l| l.starts_with("fn lookaside_off("))
            .unwrap()
            + 1;
        let end = start + db.lines().skip(start).position(|l| l.starts_with('}')).unwrap() + 1;
        // The Android app's library: its JNI door and its socket's route.
        const ANDROID: [&str; 2] = [
            "crates/homesm-link-android/src/jni.rs",
            "crates/homesm-link-android/src/route.rs",
        ];
        let (android, found): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|(f, _)| ANDROID.contains(&f.as_str()));
        assert_eq!(
            android.len(),
            2,
            "one allowance in each of the library's two files: {android:?}"
        );
        // The start's code let go of: one allowance on each of the two
        // functions, each the line before it.
        const PAGES: &str = "crates/homesm-modkit/src/pages.rs";
        let (pages, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(f, _)| f == PAGES);
        let text = std::fs::read_to_string(root.join(PAGES)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let allowed: Vec<&str> = pages.iter().map(|(_, n)| lines[*n]).collect();
        assert_eq!(
            allowed,
            [
                "pub fn let_go() -> usize {",
                "fn read_only_segments() -> Vec<(usize, usize)> {"
            ],
            "{pages:?}"
        );
        // The system asked whether its clock is set: one allowance, on the
        // line before the function that only reads.
        const CLOCK: &str = "crates/homesm-core/src/clock.rs";
        let (clock, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(f, _)| f == CLOCK);
        let text = std::fs::read_to_string(root.join(CLOCK)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let allowed: Vec<&str> = clock.iter().map(|(_, n)| lines[*n]).collect();
        assert_eq!(allowed, ["fn says_set() -> Option<bool> {"], "{clock:?}");
        let others: Vec<_> = found
            .iter()
            .filter(|(f, n)| !(f == "crates/homesm-core/src/db.rs" && *n > start && *n < end))
            .collect();
        assert!(others.is_empty(), "unsafe code allowed outside tests: {others:?}");
        assert_eq!(found.len(), 1, "the one call, in lookaside_off: {found:?}");
        // What the reading finds and leaves out: sources, whose lines are
        // indented as rustfmt sets them.
        // text-spaces: meant
        let probe = "fn a() {}\n#[allow(unsafe_code)]\nfn b() {}\n#[cfg(test)]\nmod tests {\n    #[allow(unsafe_code)]\n    fn c() { let s = \"}\"; }\n}\n#![allow(dead_code, unsafe_code)] // after\n#[expect( unsafe_code )]\n";
        assert_eq!(unsafe_allowed(probe), vec![2, 9, 10]);
        assert!(unsafe_allowed("#![cfg(test)]\n#[allow(unsafe_code)]\n").is_empty());
        // A test module with braces and quotes in characters, then code that is no test's.
        // text-spaces: meant
        let chars = "#[cfg(test)]\nmod tests {\n    fn q() { let (a, b) = ('{', b'\"'); }\n}\n#[allow(unsafe_code)]\nfn d() {}\n";
        assert_eq!(unsafe_allowed(chars), vec![5]);
    }
}
