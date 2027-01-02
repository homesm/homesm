//! The night and chat's one timer (docs/contracts/api.md, "Chat kept in
//! HomeSM", "Keeping"; architecture.md, "Inside a chat file").
//!
//! Chat has no task of its own: it is one more of the core's deadlines
//! ([`next_due`], [`due`], on `commands::deadlines`), set to the earliest of
//! each home's night, a pin's end and an erase falling due, and none at all
//! for a home that keeps no chat file. What it knows of a home's file
//! ([`Due`]) is read once after the start, or after the file changed, with
//! chat on or off ([`look`]): a night missed while the core was stopped then
//! runs at once.
//!
//! **The night**, once at [`AT`] in the home's time zone, in steps of at most
//! [`STEP`] messages, each a call of the writer of its own so that the writer
//! is free in between:
//! - messages past the keeping time that holds (365 days, or the home's
//!   shorter one once its 7 days passed), people's pictures past theirs (90)
//!   and automations' past theirs (30), and keys against a retry older than
//!   8 days; none of this on a night when the clock was never set or moved
//!   by more than a day against the last night, which writes an
//!   activity entry instead;
//! - the limits of a home (100,000 messages and 64 MiB of them, 200 MiB of
//!   pictures; a flat's 10,000, 6 MiB and 3 MiB), the oldest first, never a
//!   conversation's newest 200 messages or its newest 64 KiB of them,
//!   whichever is less;
//! - uploads unused past their 10 minutes in a file the minute did not see
//!   open, and files in the pictures' folder that no row holds (a crash
//!   between writing and storing): at most [`MAX_FILES`] of its names a
//!   night, in the order of their names, going on the next night after the
//!   last one looked at and round again from the first at the end.
//!
//! What the keeping time and the limits take away is always a
//! conversation's oldest places up to one (`expired_before`), and moving it
//! is a change of the conversation with its own number, kept with the
//! conversation (`conversation.seq`) so that the number never goes back;
//! the change goes to the connections that hold the conversation.
//!
//! **A pin's end** takes it down at once, as a change of its message.
//! **All of an installation's chat** takes at most a tenth of the data disk
//! and [`CAP_BYTES`] ([`room`]): beyond it new pictures are refused first,
//! then messages (`storage_low`), and the home's administrators are told
//! once.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use homesm_base::time::{DAY, MINUTE, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::db::ChatFile;

use super::held::Held;
use super::members::{self, On, Want};
use super::pictures::UNUSED_MS;
use super::settings::Erase;
use super::todo::CLOCK_FLOOR_MS;
use super::write::KEY_MS;

/// When the night runs, home time: 03:00, before the hunches' 03:30.
pub const AT: u32 = 3 * 3600;
/// Messages (or pictures, or keys) one step of the night takes or changes
/// at most; the writer is free between steps.
pub const STEP: usize = 500;
/// The clock moved by more than this against the last night: the keeping
/// times do not run that night.
pub const MOVED_MS: i64 = DAY;
/// A home's limits.
pub const HOME_MESSAGES: u64 = 100_000;
pub const HOME_MESSAGE_BYTES: u64 = 64 << 20;
pub const HOME_PICTURE_BYTES: u64 = 200 << 20;
/// A flat's limits, so that 50 flats stay within the installation's cap.
pub const FLAT_MESSAGES: u64 = 10_000;
pub const FLAT_MESSAGE_BYTES: u64 = 6 << 20;
pub const FLAT_PICTURE_BYTES: u64 = 3 << 20;
/// A conversation's newest messages the limits never take: 200, or those of
/// its newest 64 KiB, whichever is less.
pub const KEEP_NEWEST: usize = 200;
pub const KEEP_NEWEST_BYTES: u64 = 64 * 1024;
/// All chat of an installation: at most this, and a tenth of the data disk.
pub const CAP_BYTES: u64 = 1 << 30;
/// The data disk's size, for the cap ([`room`]), is read at most once in
/// this long, not for every message. What chat has stored is
/// counted as it is stored ([`added`]), so the cap refuses at its limit as
/// before; only a change of the disk itself (another mounted on the data
/// folder, one made larger or smaller) is seen up to a second late. In that
/// second chat stores at most what its pace lets through: the
/// installation's 120 messages of a minute, should they all come in it,
/// of at most 16 KiB of words each (about 2 MiB with their rows), and the
/// uploads that end in it, 2 at a time of at most 536 KiB each.
pub const CAP_READ_MS: i64 = 1_000;
/// Messages counted in one call of the writer when a home's messages are
/// counted for its limit.
pub const COUNT_STEP: i64 = 5_000;
/// Names in a home's pictures folder looked at in one night for files no
/// row holds, in the order of their names from the one the last night
/// looked at last ([`PICTURES_FROM`]); the rest wait for the next night,
/// and the night after the last name goes round again from the first.
/// It bounds what a night holds of the folder's names too.
pub const MAX_FILES: usize = 20_000;
/// The `meta` key of the last name in the pictures folder the night looked
/// at, where a folder held more than [`MAX_FILES`] names after it; left
/// out when the next night begins from the first name.
pub const PICTURES_FROM: &str = "pictures_from";
/// A look, a night, a pin's end or an erase that failed is tried again
/// after this.
pub const RETRY_MS: i64 = MINUTE;
/// Steps of one part of one night: a home's 100,000 messages in steps of
/// 500 many times over, so that a fault can never keep the writer busy for
/// ever.
pub const MAX_STEPS: usize = 2_000;
/// Conversations a step reads of a file: a home's 200, with room for those
/// a restore brought.
const MAX_CONVERSATIONS: i64 = 1_024;
/// The `meta` key of the night's last run.
const NIGHT: &str = "night";

/// What chat's one timer knows of a home's file, with chat on or off; in
/// `state::Home` beside its settings.
#[derive(Debug, Clone, Default)]
pub struct Due {
    /// The file was looked at since the start, or since it was made anew.
    pub looked: bool,
    /// The home keeps a chat file.
    pub file: bool,
    /// When the night last ran on the file (its `meta`), and the core's own
    /// steady clock then, while the core has run since.
    pub last: Option<i64>,
    pub steady: Option<i64>,
    /// The earliest end of a pin in the file.
    pub pin: Option<i64>,
    /// The file holds no message and no picture: with chat off, no night is
    /// due for it.
    pub empty: bool,
    /// After a failure: everything waits until then.
    pub retry: Option<i64>,
    /// A look, a night, a pin's end or an erase is under way.
    pub running: bool,
    /// What the home's chat takes on the disk, in bytes: its file's used
    /// pages and its pictures, as last measured, with what was stored since.
    pub used: u64,
    /// The home's administrators were told that chat is full; again only
    /// once it had room in between.
    pub told_full: bool,
    /// Its people whose own messages are being erased, with the operation:
    /// at most the home's people.
    pub erasing: BTreeMap<String, String>,
    /// Tests hold a home to limits of their own: messages, their bytes,
    /// pictures' bytes.
    #[cfg(test)]
    pub limits: Option<(u64, u64, u64)>,
}

/// The core's own steady clock, ms since this program started: the night
/// tells by it whether the clock moved.
pub fn steady_ms() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    i64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(i64::MAX)
}

fn cause() -> Cause {
    Cause::new(CauseBy::System, "chat")
}

fn n(x: usize) -> i64 {
    i64::try_from(x).unwrap_or(i64::MAX)
}

// ------------------------------------------------------------------ when

/// The first night after `after`, at [`AT`] in the home's time zone.
pub fn night_after(tz: &TimeZone, after: i64) -> i64 {
    let day = tz.local_day(after);
    let t = tz.at_day_time(day, AT);
    if t > after { t } else { tz.at_day_time(day + 1, AT) }
}

/// When a home's chat next needs the timer at `now`: none while something
/// runs for it, or while it keeps no file and no erase is coming (one a
/// stop left half done still ends); with chat off (`on` false) only while
/// its kept file holds anything, or an erase is coming.
pub fn due_at(d: &Due, on: bool, erase: Option<&Erase>, tz: &TimeZone, now: i64) -> Option<i64> {
    if d.running {
        return None;
    }
    if let Some(r) = d.retry {
        return Some(r);
    }
    if !d.looked {
        return Some(now);
    }
    if !d.file || (!on && d.empty) {
        return erase.map(|e| e.at);
    }
    let last = d.last.unwrap_or(now);
    // A last night more than a day ahead: the clock went back, and the
    // night looks at it now, which says so.
    let night = if last > now + MOVED_MS {
        now
    } else {
        night_after(tz, last)
    };
    [Some(night), d.pin, erase.map(|e| e.at)]
        .into_iter()
        .flatten()
        .min()
}

/// Whether the keeping times run on a night at `now`: the clock was
/// set (not before the floor), and did not move by more than a day against
/// the last night: by the core's steady clock while the core ran since,
/// else it is not before the last night.
pub fn clock_ok(now: i64, steady: i64, last: Option<i64>, last_steady: Option<i64>) -> bool {
    if now < CLOCK_FLOOR_MS {
        return false;
    }
    let Some(last) = last else { return true };
    match last_steady {
        Some(s) => (now - (last + (steady - s))).abs() <= MOVED_MS,
        None => now >= last,
    }
}

/// The next of chat's deadlines in the installation: none in a home that
/// keeps no chat file, none at all where no home turned chat on.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.demo_without_chat() {
        return None;
    }
    let now = now_ms();
    let m = lock(&core.model);
    m.chat
        .homes
        .iter()
        .filter_map(|(h, c)| {
            due_at(
                &c.night,
                c.settings.on,
                c.settings.erase.as_ref(),
                m.tz_of(h),
                now,
            )
        })
        .min()
}

/// On every wake of the deadlines' task: the homes whose time came are
/// looked at, run their night, take their pins down or are erased, each in
/// a task of its own that the writer serves step by step.
pub fn due(core: &Arc<Core>) {
    if core.demo_without_chat() {
        return;
    }
    let now = now_ms();
    let ready: Vec<String> = {
        let mut m = lock(&core.model);
        if m.chat.homes.is_empty() {
            return;
        }
        let ready: Vec<String> = m
            .chat
            .homes
            .iter()
            .filter(|(h, c)| {
                due_at(
                    &c.night,
                    c.settings.on,
                    c.settings.erase.as_ref(),
                    m.tz_of(h),
                    now,
                )
                .is_some_and(|t| t <= now)
            })
            .map(|(h, _)| h.clone())
            .collect();
        for h in &ready {
            if let Some(c) = m.chat.homes.get_mut(h) {
                c.night.running = true;
                c.night.retry = None;
            }
        }
        ready
    };
    for h in ready {
        let core = core.clone();
        tokio::spawn(async move { run(core, h).await });
    }
}

/// Runs what is due for a home, then sets its timer again.
async fn run(core: Arc<Core>, home: String) {
    let r = run_due(&core, &home, now_ms(), steady_ms()).await;
    if let Some(c) = lock(&core.model).chat.homes.get_mut(&home) {
        c.night.running = false;
        c.night.retry = r.is_err().then(|| now_ms() + RETRY_MS);
    }
    if let Err(e) = &r {
        tracing::warn!("chat: the timer's work in {home} is tried again in a minute: {e}");
    }
    core.wake.notify_one();
}

/// What is due for a home at `now` (and the steady clock `steady`): a look
/// at its file when it was not looked at, then an erase whose day came, a
/// pin's end, the night.
pub async fn run_due(core: &Arc<Core>, home: &str, now: i64, steady: i64) -> Result<(), String> {
    let looked = lock(&core.model)
        .chat
        .homes
        .get(home)
        .is_some_and(|c| c.night.looked);
    if !looked {
        look(core, home, now).await?;
    }
    let (erase, pin, night) = {
        let m = lock(&core.model);
        let Some(c) = m.chat.homes.get(home) else {
            return Ok(());
        };
        let d = &c.night;
        let erase = c.settings.erase.as_ref().is_some_and(|e| e.at <= now);
        if !d.file && !erase {
            return Ok(());
        }
        let last = d.last.unwrap_or(now);
        (
            erase,
            d.pin.is_some_and(|p| p <= now),
            (c.settings.on || !d.empty) && (last > now + MOVED_MS || night_after(m.tz_of(home), last) <= now),
        )
    };
    // An erase whose day came, also one a stop left half done with no file.
    if erase {
        return super::erase::run_home(core, home, now).await;
    }
    if pin {
        pins(core, home, now).await?;
    }
    if night {
        self::night(core, home, now, steady).await?;
    }
    close_if_off(core, home).await;
    Ok(())
}

/// A file was made, or chat was turned on: it is looked at again.
pub fn changed(core: &Core, home: &str) {
    if let Some(c) = lock(&core.model).chat.homes.get_mut(home) {
        c.night.looked = false;
    }
    core.wake.notify_one();
}

/// A pin with an end was put: the timer takes it down then.
pub fn pinned(core: &Core, home: &str, until: i64) {
    if let Some(c) = lock(&core.model).chat.homes.get_mut(home) {
        c.night.pin = Some(c.night.pin.map_or(until, |p| p.min(until)));
    }
    core.wake.notify_one();
}

/// With chat off, a file opened for the timer's work, an erase or a notice
/// is closed again when nothing else of it runs: off costs no open file.
pub async fn close_if_off(core: &Arc<Core>, home: &str) {
    let off = {
        let m = lock(&core.model);
        !m.chat.on(home) && m.chat.homes.get(home).is_none_or(|c| c.night.erasing.is_empty())
    };
    if !off {
        return;
    }
    let h = home.to_owned();
    if let Err(e) = core
        .db
        .call(move |dbs| {
            dbs.chat_close(&h);
            Ok(())
        })
        .await
    {
        tracing::warn!("chat: the file of {home} was not closed: {e}");
    }
}

// ------------------------------------------------------------------ steps

/// One step on a home's file, a call of the writer of its own; none when
/// the home keeps no file.
async fn step<T, F>(core: &Arc<Core>, home: &str, f: F) -> Result<Option<T>, String>
where
    T: Send + 'static,
    F: FnOnce(&mut On<'_>) -> Result<T, String> + Send + 'static,
{
    members::on_file(core, home, Want::Existing, move |mut on| Ok(Ok(f(&mut on)?)))
        .await
        .map_err(|e| e.message)
}

/// Steps until one says that nothing is left, at most [`MAX_STEPS`].
async fn repeat<F>(core: &Arc<Core>, home: &str, f: F) -> Result<(), String>
where
    F: Fn(&mut On<'_>) -> Result<bool, String> + Send + Sync + Clone + 'static,
{
    for _ in 0..MAX_STEPS {
        let g = f.clone();
        if step(core, home, move |on| g(on)).await? != Some(true) {
            return Ok(());
        }
    }
    Ok(())
}

/// Runs `f` as one step of the file touching several conversations: written
/// whole or not at all; the counters are worked out again when it is not.
fn in_step<T>(
    file: &mut ChatFile,
    f: impl FnOnce(&Connection, &mut Held) -> Result<T, String>,
) -> Result<T, String> {
    let ChatFile { conn, held, .. } = file;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let r = f(&tx, held);
    let r = match r {
        Ok(v) => tx.commit().map(|()| v).map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    if r.is_err() {
        held.forget_all();
    }
    r
}

fn meta(conn: &Connection, key: &str) -> Result<Option<i64>, String> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(v.and_then(|s| s.parse().ok()))
}

fn set_meta(conn: &Connection, key: &str, v: i64) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, v.to_string()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn text_meta(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())
}

/// Writes a `meta` value, or takes it out for `None`.
fn set_text_meta(conn: &Connection, key: &str, v: Option<&str>) -> Result<(), String> {
    match v {
        Some(v) => conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, v],
        ),
        None => conn.execute("DELETE FROM meta WHERE key = ?1", [key]),
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Whether a file holds any message or picture: a kept file that holds
/// none needs no night while chat is off.
fn holds(conn: &Connection) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM message) OR EXISTS (SELECT 1 FROM picture)",
        [],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// The earliest end of a pin in a file.
fn next_pin(conn: &Connection) -> Result<Option<i64>, String> {
    conn.query_row("SELECT min(until) FROM pin WHERE until IS NOT NULL", [], |r| {
        r.get(0)
    })
    .map_err(|e| e.to_string())
}

/// The used pages of a file, in bytes.
pub fn file_used(conn: &Connection) -> Result<u64, String> {
    let one = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, [], |r| r.get(0)).map_err(|e| e.to_string())
    };
    let pages = one("PRAGMA page_count")?;
    let free = one("PRAGMA freelist_count")?;
    let size = one("PRAGMA page_size")?;
    Ok(u64::try_from((pages - free).max(0).saturating_mul(size)).unwrap_or(0))
}

/// The bytes of a file's pictures and their small forms, unused uploads
/// among them; a picture the keeping time took counts nothing.
pub fn picture_bytes(conn: &Connection) -> Result<u64, String> {
    let b: i64 = conn
        .query_row(
            "SELECT coalesce(sum(bytes), 0) + coalesce(sum(small), 0) FROM picture",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(u64::try_from(b).unwrap_or(0))
}

/// What a home's chat takes on the disk: its file's used pages and its
/// pictures' bytes.
pub fn measure(conn: &Connection) -> Result<u64, String> {
    Ok(file_used(conn)?.saturating_add(picture_bytes(conn)?))
}

fn conversations(conn: &Connection) -> Result<Vec<String>, String> {
    let mut st = conn
        .prepare_cached("SELECT id FROM conversation ORDER BY made, id LIMIT ?1")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([MAX_CONVERSATIONS], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}

/// Takes a conversation's oldest places up to `upto` away in the step being
/// written: its messages with their mentions, pins, removals for oneself
/// and pictures' rows. Moving `expired_before` takes the conversation's
/// next number, kept with the conversation: the number and the
/// pictures whose files go once the step is on the disk.
pub fn take_in(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    upto: i64,
) -> Result<(i64, Vec<String>), String> {
    let e = |x: rusqlite::Error| x.to_string();
    // The number first, while the file still holds all it counts.
    let n = held.next(conn, cv)?;
    let ids: Vec<String> = {
        let mut st = conn
            .prepare_cached("SELECT id FROM picture WHERE conversation = ?1 AND place <= ?2")
            .map_err(e)?;
        let rows = st.query_map(params![cv, upto], |r| r.get(0)).map_err(e)?;
        rows.collect::<rusqlite::Result<_>>().map_err(e)?
    };
    // Mentions and removals for oneself by each of its people, along their
    // tables' key (person first).
    for sql in [
        "DELETE FROM picture WHERE conversation = ?1 AND place <= ?2",
        "DELETE FROM mention WHERE conversation = ?1 AND place <= ?2
           AND person IN (SELECT id FROM member WHERE conversation = ?1 AND kind = 'person')",
        "DELETE FROM hidden WHERE conversation = ?1 AND place <= ?2
           AND person IN (SELECT id FROM member WHERE conversation = ?1 AND kind = 'person')",
        "DELETE FROM pin WHERE conversation = ?1 AND place <= ?2",
        "DELETE FROM message WHERE conversation = ?1 AND place <= ?2",
    ] {
        conn.execute(sql, params![cv, upto]).map_err(e)?;
    }
    conn.execute(
        "UPDATE conversation SET expired_before = max(expired_before, ?2 + 1), seq = ?3 WHERE id = ?1",
        params![cv, upto, n],
    )
    .map_err(e)?;
    Ok((n, ids))
}

// ------------------------------------------------------------------ the look

/// Looks at a home's file at `now`: whether it keeps one, when the night
/// last ran on it (a file the night never saw counts from now), its next
/// pin's end and what it takes on the disk; an erase of a person's own that
/// a stop left under way goes on.
pub async fn look(core: &Arc<Core>, home: &str, now: i64) -> Result<(), String> {
    let h = home.to_owned();
    let exists = core.db.call(move |dbs| Ok(dbs.chat_exists(&h))).await?;
    let got = if exists {
        step(core, home, move |on| {
            let conn = &on.file.conn;
            let last = meta(conn, NIGHT)?;
            if last.is_none() {
                set_meta(conn, NIGHT, now)?;
            }
            Ok((
                last.unwrap_or(now),
                next_pin(conn)?,
                measure(conn)?,
                super::erase::kept(conn)?,
                holds(conn)?,
            ))
        })
        .await?
    } else {
        None
    };
    let kept = {
        let mut m = lock(&core.model);
        let Some(c) = m.chat.homes.get_mut(home) else {
            return Ok(());
        };
        let d = &mut c.night;
        d.looked = true;
        match got {
            None => {
                d.file = false;
                Vec::new()
            }
            Some((last, pin, used, kept, holds)) => {
                d.file = true;
                d.empty = !holds;
                if d.last != Some(last) {
                    d.last = Some(last);
                    d.steady = None;
                }
                d.pin = pin;
                d.used = used;
                kept
            }
        }
    };
    super::erase::resume(core, home, kept);
    Ok(())
}

// ------------------------------------------------------------------ pins

/// Takes down every pin whose end came by `now`, each a change of its
/// message with its own number; the next end is kept for the timer.
pub async fn pins(core: &Arc<Core>, home: &str, now: i64) -> Result<(), String> {
    repeat(core, home, move |on| {
        let due: Vec<(String, i64)> = {
            let mut st = on
                .file
                .conn
                .prepare_cached(
                    "SELECT conversation, place FROM pin WHERE until IS NOT NULL AND until <= ?1 LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![now, n(STEP)], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
        };
        // All of them in one step: one write to the disk, not one each.
        let taken = in_step(on.file, |conn, held| {
            let mut out = Vec::new();
            for (cv, place) in &due {
                if super::pins::take_down(conn, held, cv, *place)? {
                    out.push((cv.clone(), *place, held.seq(conn, cv)?));
                }
            }
            Ok(out)
        })?;
        for (cv, place, seq) in taken {
            on.notes.messages.push(super::sync::Changed {
                conversation: cv.clone(),
                seq,
                place,
                only: None,
            });
            on.notes.changed.insert(cv, seq);
        }
        Ok(due.len() == STEP)
    })
    .await?;
    let pin = step(core, home, |on| next_pin(&on.file.conn)).await?.flatten();
    if let Some(c) = lock(&core.model).chat.homes.get_mut(home) {
        c.night.pin = pin;
    }
    Ok(())
}

// ------------------------------------------------------------------ the night

/// The night of a home at `now` (and the steady clock `steady`): the
/// keeping times when the clock may be trusted, the limits, unused uploads
/// and files no row holds; then its time kept in the file and what chat
/// takes measured again.
pub async fn night(core: &Arc<Core>, home: &str, now: i64, steady: i64) -> Result<(), String> {
    let (keep, last, last_steady) = {
        let m = lock(&core.model);
        let Some(c) = m.chat.homes.get(home) else {
            return Ok(());
        };
        (c.settings.keep_at(now), c.night.last, c.night.steady)
    };
    let folder = super::pictures::folder(&core.cfg.data_dir, home)?;
    if clock_ok(now, steady, last, last_steady) {
        let cutoff = now - i64::from(keep.messages) * DAY;
        let f = folder.clone();
        repeat(core, home, move |on| expire_messages(on, cutoff, &f)).await?;
        for (kind, days) in [("person", keep.people_pictures), ("camera", keep.home_pictures)] {
            let cutoff = now - i64::from(days) * DAY;
            let f = folder.clone();
            repeat(core, home, move |on| expire_pictures(on, kind, cutoff, &f)).await?;
        }
        repeat(core, home, move |on| trim_keys(on, now - KEY_MS)).await?;
    } else {
        core.activity_in(
            home,
            "chat",
            None,
            None,
            None,
            None,
            Some(&json!({ "event": "expiry_skipped" })),
            None,
            Some(&cause()),
            None,
        );
        tracing::info!("chat: the clock moved or was never set: {home}'s keeping times did not run tonight");
    }
    limits(core, home, &folder).await?;
    let f = folder.clone();
    repeat(core, home, move |on| unused(on, now - UNUSED_MS, &f)).await?;
    let from = orphans(core, home, &folder, now).await?;
    let done = step(core, home, move |on| {
        let conn = &on.file.conn;
        set_meta(conn, NIGHT, now)?;
        set_text_meta(conn, PICTURES_FROM, from.as_deref())?;
        Ok((measure(conn)?, next_pin(conn)?, holds(conn)?))
    })
    .await?;
    let cap = cap(&core.cfg.data_dir);
    let mut m = lock(&core.model);
    let total: u64 = m
        .chat
        .homes
        .values()
        .map(|c| c.night.used)
        .fold(0, u64::saturating_add);
    if let Some(c) = m.chat.homes.get_mut(home) {
        let d = &mut c.night;
        // This night is the one the next judges the clock against.
        d.last = Some(now);
        d.steady = Some(steady);
        if let Some((used, pin, holds)) = done {
            let others = total.saturating_sub(d.used);
            d.used = used;
            d.pin = pin;
            d.empty = !holds;
            if others.saturating_add(used) <= cap {
                d.told_full = false;
            }
        }
    }
    Ok(())
}

/// One step of the keeping time of messages: the oldest places older than
/// `cutoff` of the first conversation that has any, at most [`STEP`]; by
/// place, so always a conversation's oldest up to one place. Whether it
/// took any.
fn expire_messages(on: &mut On<'_>, cutoff: i64, folder: &Path) -> Result<bool, String> {
    for cv in conversations(&on.file.conn)? {
        let conn = &on.file.conn;
        let first: Option<i64> = conn
            .prepare_cached("SELECT at FROM message WHERE conversation = ?1 ORDER BY place LIMIT 1")
            .map_err(|e| e.to_string())?
            .query_row([&cv], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        if !first.is_some_and(|a| a < cutoff) {
            continue;
        }
        let rows: Vec<(i64, i64)> = {
            let mut st = conn
                .prepare_cached(
                    "SELECT place, at FROM message WHERE conversation = ?1 ORDER BY place LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![cv, n(STEP)], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
        };
        let Some(upto) = rows
            .iter()
            .take_while(|(_, at)| *at < cutoff)
            .map(|(p, _)| *p)
            .last()
        else {
            continue;
        };
        take_prefix(on, &[(cv, upto)], folder)?;
        return Ok(true);
    }
    Ok(false)
}

/// Takes the oldest places of conversations away up to a place each, in
/// one step; the changes for the event connection, and the pictures' files
/// once the step is on the disk.
fn take_prefix(on: &mut On<'_>, upto: &[(String, i64)], folder: &Path) -> Result<(), String> {
    let taken = in_step(on.file, |conn, held| {
        let mut out = Vec::new();
        for (cv, p) in upto {
            out.push((cv.clone(), take_in(conn, held, cv, *p)?));
        }
        Ok(out)
    })?;
    for (cv, (seq, pictures)) in taken {
        super::pictures::unlink(folder, &pictures);
        on.notes.expired.insert(cv, seq);
    }
    Ok(())
}

/// One step of a picture's keeping time: pictures of `kind` older than
/// `cutoff`, at most [`STEP`], taken away ([`super::pictures::take_away`]):
/// each message says "picture no longer kept" with its own number. Whether
/// more may be left.
fn expire_pictures(on: &mut On<'_>, kind: &str, cutoff: i64, folder: &Path) -> Result<bool, String> {
    let ids: Vec<String> = {
        let mut st = on
            .file
            .conn
            .prepare_cached(
                "SELECT id FROM picture WHERE kind = ?1 AND at < ?2 AND conversation IS NOT NULL AND gone IS NULL
                   AND state IS NULL LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![kind, cutoff, n(STEP)], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
    };
    if ids.is_empty() {
        return Ok(false);
    }
    take_pictures(on, &ids, folder)?;
    Ok(ids.len() == STEP)
}

/// Takes pictures away in one step, their files after it.
fn take_pictures(on: &mut On<'_>, ids: &[String], folder: &Path) -> Result<(), String> {
    let changes = in_step(on.file, |conn, held| {
        let mut out = Vec::new();
        for cp in ids {
            if let Some(c) = super::pictures::take_away(conn, held, cp)? {
                out.push(c);
            }
        }
        Ok(out)
    })?;
    super::pictures::unlink(folder, ids);
    on.notes.messages.extend(changes);
    Ok(())
}

/// One step of the keys against a retry: those of messages stored before
/// `cutoff` (8 days) are taken out of their lookup, at most [`STEP`], and
/// the keys of conversations made before it. Whether more may be left.
fn trim_keys(on: &mut On<'_>, cutoff: i64) -> Result<bool, String> {
    let conn = &on.file.conn;
    let n = conn
        .execute(
            "UPDATE message SET key = NULL WHERE (conversation, place) IN
                (SELECT conversation, place FROM message WHERE key IS NOT NULL AND at < ?1 LIMIT ?2)",
            params![cutoff, n(STEP)],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE conversation SET made_key = NULL WHERE made_key IS NOT NULL AND made < ?1",
        [cutoff],
    )
    .map_err(|e| e.to_string())?;
    Ok(n >= STEP)
}

/// One step of the uploads unused since before `before` in this file (one
/// the minute did not see open), at most [`STEP`], with their files.
fn unused(on: &mut On<'_>, before: i64, folder: &Path) -> Result<bool, String> {
    let ids: Vec<String> = {
        let mut st = on
            .file
            .conn
            .prepare_cached("SELECT id FROM picture WHERE conversation IS NULL AND at <= ?1 LIMIT ?2")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![before, n(STEP)], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
    };
    if ids.is_empty() {
        return Ok(false);
    }
    in_step(on.file, |conn, _| {
        for cp in &ids {
            conn.execute("DELETE FROM picture WHERE id = ?1", [cp])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })?;
    super::pictures::unlink(folder, &ids);
    Ok(ids.len() == STEP)
}

// ------------------------------------------------------------------ files no row holds

/// What a night looks at of a pictures folder ([`old_names`]).
pub(super) struct Names {
    /// Files being written (`.<cp>.up`), which a crash left.
    pub(super) temp: Vec<PathBuf>,
    /// The pictures' own files (`<cp>`, `<cp>.small`), with their id.
    pub(super) own: Vec<(String, PathBuf)>,
    /// The last name looked at, when names were left after it: the next
    /// night goes on after it. `None`: the next begins from the first.
    pub(super) next: Option<String>,
}

/// Of the names in a pictures folder after `from` (all of them without
/// it), the first `max` ([`MAX_FILES`]) in the order of their names, those
/// older than `before` (ms). The folder is read once as a stream; at most
/// `max` names are held, whatever it holds.
pub(super) fn old_names(folder: &Path, before: i64, from: Option<&str>, max: usize) -> Names {
    let mut out = Names {
        temp: Vec::new(),
        own: Vec::new(),
        next: None,
    };
    let Ok(dir) = std::fs::read_dir(folder) else {
        return out;
    };
    // The first `max` names after `from`: one more pushes the last out.
    let mut first = std::collections::BTreeSet::new();
    let mut more = false;
    for e in dir.flatten() {
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        if from.is_some_and(|f| name.as_str() <= f) {
            continue;
        }
        first.insert(name);
        if first.len() > max {
            first.pop_last();
            more = true;
        }
    }
    if more {
        out.next = first.last().cloned();
    }
    for name in first {
        let path = folder.join(&name);
        let old = std::fs::symlink_metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .is_some_and(|t| t < before);
        if !old {
            continue;
        }
        if name.starts_with('.') && name.ends_with(".up") {
            out.temp.push(path);
        } else {
            let id = name.strip_suffix(".small").unwrap_or(&name);
            if super::pictures::id_ok(id) {
                out.own.push((id.to_owned(), path));
            }
        }
    }
    out
}

/// Files in the home's pictures folder that a crash left: a picture being
/// written, and a picture's file no row holds (or one the keeping time
/// took), older than an upload's 10 minutes, so that nothing being written
/// now is touched. Read off the writer, checked against the rows in steps;
/// at most [`MAX_FILES`] names a night, from where the last night stopped
/// ([`PICTURES_FROM`]). Answers where the next night goes on from.
async fn orphans(core: &Arc<Core>, home: &str, folder: &Path, now: i64) -> Result<Option<String>, String> {
    let from = step(core, home, |on| text_meta(&on.file.conn, PICTURES_FROM))
        .await?
        .flatten();
    let f = folder.to_owned();
    let Names { temp, own, next } =
        tokio::task::spawn_blocking(move || old_names(&f, now - UNUSED_MS, from.as_deref(), MAX_FILES))
            .await
            .map_err(|e| e.to_string())?;
    for p in temp {
        let _ = std::fs::remove_file(p);
    }
    for chunk in own.chunks(STEP) {
        let ids: Vec<String> = chunk.iter().map(|(id, _)| id.clone()).collect();
        let held = step(core, home, move |on| {
            let mut st = on
                .file
                .conn
                .prepare_cached("SELECT 1 FROM picture WHERE id = ?1 AND gone IS NULL")
                .map_err(|e| e.to_string())?;
            let mut out = Vec::with_capacity(ids.len());
            for id in &ids {
                out.push(st.exists([id]).map_err(|e| e.to_string())?);
            }
            Ok(out)
        })
        .await?;
        let Some(held) = held else {
            return Ok(None);
        };
        for ((_, path), kept) in chunk.iter().zip(held) {
            if !kept {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    Ok(next)
}

// ------------------------------------------------------------------ the limits

/// A home's limits: messages, their bytes and pictures' bytes.
fn limits_of(flat: bool) -> (u64, u64, u64) {
    if flat {
        (FLAT_MESSAGES, FLAT_MESSAGE_BYTES, FLAT_PICTURE_BYTES)
    } else {
        (HOME_MESSAGES, HOME_MESSAGE_BYTES, HOME_PICTURE_BYTES)
    }
}

/// A home's limits as they hold for it: a flat's or a home's (in tests, a
/// home's own when a test set them).
fn limits_for(core: &Core, home: &str, flat: bool) -> (u64, u64, u64) {
    #[cfg(test)]
    if let Some(l) = lock(&core.model)
        .chat
        .homes
        .get(home)
        .and_then(|c| c.night.limits)
    {
        return l;
    }
    let _ = (core, home);
    limits_of(flat)
}

/// A home beyond its limits gives up its oldest first: pictures until their
/// bytes are within the limit, then messages until they are, by count and
/// by the file's bytes, never a conversation's newest 200 messages or its
/// newest 64 KiB of them, whichever is less.
async fn limits(core: &Arc<Core>, home: &str, folder: &Path) -> Result<(), String> {
    // What a home holds: its file's bytes, and an upper bound of its
    // messages from its places, which is counted only when it may pass.
    let Some((flat, bytes, places)) = step(core, home, |on| {
        let conn = &on.file.conn;
        let mut places = Vec::new();
        for cv in conversations(conn)? {
            let (from, newest): (i64, Option<i64>) = conn
                .query_row(
                    "SELECT expired_before, (SELECT max(place) FROM message WHERE conversation = ?1)
                     FROM conversation WHERE id = ?1",
                    [&cv],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            if let Some(newest) = newest {
                places.push((cv, from.max(1), newest));
            }
        }
        Ok((on.roster.flat, file_used(conn)?, places))
    })
    .await?
    else {
        return Ok(());
    };
    let (count_limit, byte_limit, picture_limit) = limits_for(core, home, flat);
    let f = folder.to_owned();
    repeat(core, home, move |on| pictures_over(on, picture_limit, &f)).await?;
    let bound: u64 = places
        .iter()
        .map(|(_, a, b)| u64::try_from(b - a + 1).unwrap_or(0))
        .fold(0, u64::saturating_add);
    let mut count = bound;
    if bound > count_limit {
        count = count_all(core, home, &places).await?;
    }
    if count <= count_limit && bytes <= byte_limit {
        return Ok(());
    }
    // What never goes: each conversation's lowest place kept.
    let mut keep: BTreeMap<String, i64> = BTreeMap::new();
    for (cv, _, _) in &places {
        let c = cv.clone();
        if let Some(low) = step(core, home, move |on| protected(&on.file.conn, &c)).await? {
            keep.insert(cv.clone(), low);
        }
    }
    let mut bytes = bytes;
    for _ in 0..MAX_STEPS {
        let over_count = count > count_limit;
        if !over_count && bytes <= byte_limit {
            break;
        }
        let want = if over_count {
            usize::try_from(count - count_limit).unwrap_or(STEP).min(STEP)
        } else {
            STEP
        };
        let (k, f) = (keep.clone(), folder.to_owned());
        let Some((taken, now_bytes)) = step(core, home, move |on| oldest(on, &k, want, &f)).await? else {
            break;
        };
        if taken == 0 {
            break;
        }
        count = count.saturating_sub(taken);
        bytes = now_bytes;
    }
    Ok(())
}

/// Counts a home's messages, [`COUNT_STEP`] places of a conversation in one
/// call of the writer.
async fn count_all(core: &Arc<Core>, home: &str, places: &[(String, i64, i64)]) -> Result<u64, String> {
    let mut count: u64 = 0;
    for (cv, from, newest) in places {
        let mut at = *from;
        while at <= *newest {
            let (c, a) = (cv.clone(), at);
            let n: i64 = step(core, home, move |on| {
                on.file
                    .conn
                    .prepare_cached(
                        "SELECT count(*) FROM message WHERE conversation = ?1 AND place >= ?2 AND place < ?3",
                    )
                    .map_err(|e| e.to_string())?
                    .query_row(params![c, a, a.saturating_add(COUNT_STEP)], |r| r.get(0))
                    .map_err(|e| e.to_string())
            })
            .await?
            .unwrap_or(0);
            count = count.saturating_add(u64::try_from(n).unwrap_or(0));
            at = at.saturating_add(COUNT_STEP);
        }
    }
    Ok(count)
}

/// A conversation's lowest place that the limits never take: of its newest
/// [`KEEP_NEWEST`] messages, those within its newest
/// [`KEEP_NEWEST_BYTES`], at least one. `i64::MAX` when it has none.
fn protected(conn: &Connection, cv: &str) -> Result<i64, String> {
    let sql = format!(
        "SELECT place, {} FROM message WHERE conversation = ?1 ORDER BY place DESC LIMIT ?2",
        super::sync::SIZE_SQL
    );
    let mut st = conn.prepare_cached(&sql).map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![cv, n(KEEP_NEWEST)], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let (mut bytes, mut low) = (0u64, i64::MAX);
    for x in rows {
        let (place, size) = x.map_err(|e| e.to_string())?;
        let size = u64::try_from(size).unwrap_or(0);
        if low != i64::MAX && bytes.saturating_add(size) > KEEP_NEWEST_BYTES {
            break;
        }
        bytes = bytes.saturating_add(size);
        low = place;
    }
    Ok(low)
}

/// One message of a conversation at or after a place, before the place it
/// keeps: its place and time.
fn head(conn: &Connection, cv: &str, after: i64, keep: i64) -> Result<Option<(i64, i64)>, String> {
    conn.prepare_cached(
        "SELECT place, at FROM message WHERE conversation = ?1 AND place > ?2 AND place < ?3 ORDER BY place LIMIT 1",
    )
    .map_err(|e| e.to_string())?
    .query_row(params![cv, after, keep], |r| Ok((r.get(0)?, r.get(1)?)))
    .optional()
    .map_err(|e| e.to_string())
}

/// One step of a limit: the home's `want` oldest messages that may go,
/// across its conversations by their time, each conversation's taken up to
/// its last; how many went, and the file's bytes after.
fn oldest(
    on: &mut On<'_>,
    keep: &BTreeMap<String, i64>,
    want: usize,
    folder: &Path,
) -> Result<(u64, u64), String> {
    let mut heads: BinaryHeap<Reverse<(i64, String, i64)>> = BinaryHeap::new();
    for (cv, low) in keep {
        if let Some((place, at)) = head(&on.file.conn, cv, 0, *low)? {
            heads.push(Reverse((at, cv.clone(), place)));
        }
    }
    let mut upto: BTreeMap<String, i64> = BTreeMap::new();
    let mut taken: u64 = 0;
    while taken < u64::try_from(want).unwrap_or(0) {
        let Some(Reverse((_, cv, place))) = heads.pop() else {
            break;
        };
        upto.insert(cv.clone(), place);
        taken += 1;
        let low = keep.get(&cv).copied().unwrap_or(i64::MAX);
        if let Some((p, at)) = head(&on.file.conn, &cv, place, low)? {
            heads.push(Reverse((at, cv, p)));
        }
    }
    if !upto.is_empty() {
        let list: Vec<(String, i64)> = upto.into_iter().collect();
        take_prefix(on, &list, folder)?;
    }
    Ok((taken, file_used(&on.file.conn)?))
}

/// One step of the pictures' limit: the oldest pictures of messages taken
/// away, at most [`STEP`], until the home's pictures are within `limit`.
/// Whether it took any.
fn pictures_over(on: &mut On<'_>, limit: u64, folder: &Path) -> Result<bool, String> {
    let total = picture_bytes(&on.file.conn)?;
    if total <= limit {
        return Ok(false);
    }
    let rows: Vec<(String, i64)> = {
        let mut st = on
            .file
            .conn
            .prepare_cached(
                "SELECT id, bytes + coalesce(small, 0) FROM picture
                 WHERE conversation IS NOT NULL AND gone IS NULL AND state IS NULL ORDER BY at, id LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([n(STEP)], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
    };
    let mut over = total - limit;
    let mut ids = Vec::new();
    for (id, b) in rows {
        if over == 0 {
            break;
        }
        ids.push(id);
        over = over.saturating_sub(u64::try_from(b).unwrap_or(0));
    }
    if ids.is_empty() {
        return Ok(false);
    }
    take_pictures(on, &ids, folder)?;
    Ok(true)
}

// ------------------------------------------------------------------ the installation's cap

/// The data disk's size, in bytes.
#[cfg(unix)]
#[allow(clippy::useless_conversion, clippy::unnecessary_cast)]
fn disk(dir: &Path) -> Option<u64> {
    let s = nix::sys::statvfs::statvfs(dir).ok()?;
    Some((s.blocks() as u64).saturating_mul(s.fragment_size() as u64))
}

#[cfg(not(unix))]
fn disk(_dir: &Path) -> Option<u64> {
    None
}

/// What all chat of the installation may take: a tenth of the data disk,
/// and at most [`CAP_BYTES`].
pub fn cap(dir: &Path) -> u64 {
    disk(dir).map_or(CAP_BYTES, |d| (d / 10).min(CAP_BYTES))
}

/// The cap as it was read last ([`cap`]), and when, ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapRead {
    pub at: i64,
    pub bytes: u64,
}

/// The cap at `now`: the reading `kept` while it is less than
/// [`CAP_READ_MS`] old, else `read` again and kept; read again too when
/// the clock went back past the reading.
pub fn cap_at(kept: &mut Option<CapRead>, now: i64, read: impl FnOnce() -> u64) -> u64 {
    if let Some(c) = *kept
        && now >= c.at
        && now - c.at < CAP_READ_MS
    {
        return c.bytes;
    }
    let bytes = read();
    *kept = Some(CapRead { at: now, bytes });
    bytes
}

/// Whether all chat of the installation has room for `bytes` more of a new
/// picture (`picture`), or for a message, at `now`: at the cap pictures are
/// refused first, a message only once it is passed (`507 storage_low`). The
/// home's administrators are told once, until it had room again. The disk's
/// size is read at most once a second ([`CAP_READ_MS`]).
pub fn room(core: &Arc<Core>, home: &str, bytes: u64, picture: bool, now: i64) -> Result<(), ApiError> {
    let tell = {
        let mut m = lock(&core.model);
        let cap = cap_at(&mut m.chat.cap, now, || cap(&core.cfg.data_dir));
        let total: u64 = m
            .chat
            .homes
            .values()
            .map(|c| c.night.used)
            .fold(0, u64::saturating_add);
        let over = if picture {
            total.saturating_add(bytes) > cap
        } else {
            total > cap
        };
        if !over {
            return Ok(());
        }
        match m.chat.homes.get_mut(home) {
            Some(c) if !c.night.told_full => {
                c.night.told_full = true;
                true
            }
            _ => false,
        }
    };
    if tell {
        tell_full(core, home);
    }
    Err(ApiError::storage_low())
}

/// What a home's chat stored, in bytes, until the night measures it again.
pub fn added(core: &Core, home: &str, bytes: u64) {
    if let Some(c) = lock(&core.model).chat.homes.get_mut(home) {
        c.night.used = c.night.used.saturating_add(bytes);
    }
}

/// The home's administrators are told that chat is full, each in their
/// language, by a notification of the core's own that names no
/// conversation.
fn tell_full(core: &Arc<Core>, home: &str) {
    let told: Vec<(String, String, String)> = {
        let mut m = lock(&core.model);
        let r = super::roster::get(&mut m, home);
        r.people
            .iter()
            .filter(|(_, s)| s.chat.admin)
            .map(|(p, _)| {
                let w = super::words::of(&m, p);
                (p.clone(), w.full_title.to_owned(), w.full.to_owned())
            })
            .collect()
    };
    let now = now_ms();
    for (p, title, message) in told {
        crate::automation::notify_one(
            core,
            home,
            &p,
            Some(&title),
            &message,
            "normal",
            &[],
            &cause(),
            now,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_is_trusted_only_when_set_and_not_moved_by_more_than_a_day() {
        let t = CLOCK_FLOOR_MS + 400 * DAY;
        assert!(!clock_ok(CLOCK_FLOOR_MS - 1, 0, None, None), "never set");
        assert!(clock_ok(t, 0, None, None), "the first night");
        // The core ran since the last night: by its steady clock.
        assert!(clock_ok(t + DAY, 10 * DAY, Some(t), Some(9 * DAY)));
        assert!(clock_ok(
            t + DAY + 23 * 3_600_000,
            10 * DAY,
            Some(t),
            Some(9 * DAY)
        ));
        assert!(
            !clock_ok(t + 730 * DAY, 10 * DAY, Some(t), Some(9 * DAY)),
            "two years ahead"
        );
        assert!(!clock_ok(t - DAY, 10 * DAY, Some(t), Some(9 * DAY)), "back");
        // After a restart only a clock before the last night shows.
        assert!(clock_ok(t + 5 * DAY, 0, Some(t), None));
        assert!(!clock_ok(t - 3_600_000, 0, Some(t), None));
    }

    #[test]
    fn the_timer_is_the_earliest_of_the_night_a_pin_and_an_erase() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let now = homesm_base::time::parse_rfc3339("2026-11-24T13:00:00Z").unwrap();
        let tonight = homesm_base::time::parse_rfc3339("2026-11-25T03:00:00Z").unwrap();
        assert_eq!(night_after(&tz, now), tonight, "03:00 in London");
        let mut d = Due::default();
        assert_eq!(
            due_at(&d, true, None, &tz, now),
            Some(now),
            "not looked at: at once"
        );
        d.looked = true;
        assert_eq!(due_at(&d, true, None, &tz, now), None, "no file: no timer");
        d.file = true;
        d.last = Some(now - 3_600_000);
        assert_eq!(due_at(&d, true, None, &tz, now), Some(tonight));
        d.pin = Some(now + 60_000);
        assert_eq!(due_at(&d, true, None, &tz, now), Some(now + 60_000));
        let e = Erase {
            at: now + 1_000,
            by: "u_amy".into(),
            asked: now,
        };
        assert_eq!(due_at(&d, true, Some(&e), &tz, now), Some(now + 1_000));
        let no_file = Due {
            looked: true,
            ..Default::default()
        };
        assert_eq!(
            due_at(&no_file, true, Some(&e), &tz, now),
            Some(now + 1_000),
            "an erase a stop left half done still ends"
        );
        // With chat off a kept file that holds nothing needs no night; a
        // coming erase still has its day.
        d.pin = None;
        d.empty = true;
        assert_eq!(due_at(&d, false, None, &tz, now), None);
        assert_eq!(due_at(&d, false, Some(&e), &tz, now), Some(now + 1_000));
        assert_eq!(
            due_at(&d, true, None, &tz, now),
            Some(tonight),
            "with chat on it runs"
        );
        d.empty = false;
        assert_eq!(due_at(&d, false, None, &tz, now), Some(tonight));
        // A night missed while the core was stopped is due at once.
        d.last = Some(now - 2 * DAY);
        assert!(due_at(&d, true, None, &tz, now).is_some_and(|t| t <= now));
        // A last night ahead by more than a day: looked at now.
        d.last = Some(now + 3 * DAY);
        assert_eq!(due_at(&d, true, None, &tz, now), Some(now));
        d.running = true;
        assert_eq!(due_at(&d, true, None, &tz, now), None, "nothing while it runs");
        d.running = false;
        d.retry = Some(now + RETRY_MS);
        assert_eq!(due_at(&d, true, None, &tz, now), Some(now + RETRY_MS));
    }

    fn file() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        c
    }

    fn insert(c: &Connection, cv: &str, place: i64, rev: i64, words: usize) {
        c.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, parts)
             VALUES (?1, ?2, ?3, ?4, ?2, ?2, 'text', 'person', ?5)",
            params![
                cv,
                place,
                format!("m_aaaaaaaa{place}"),
                rev,
                json!([{ "kind": "text", "text": "x".repeat(words) }]).to_string()
            ],
        )
        .unwrap();
    }

    #[test]
    fn a_conversations_newest_200_or_its_newest_64_kib_whichever_is_less_stay() {
        let c = file();
        for p in 1..=300 {
            insert(&c, "cv_small", p, p, 1);
        }
        assert_eq!(protected(&c, "cv_small").unwrap(), 101, "the newest 200");
        for p in 1..=10 {
            insert(&c, "cv_big", p, p, 16_000);
        }
        // Each about 32 KiB as answered: the newest 64 KiB hold two.
        assert_eq!(protected(&c, "cv_big").unwrap(), 9);
        assert_eq!(protected(&c, "cv_none").unwrap(), i64::MAX);
    }

    #[test]
    fn taking_away_keeps_the_number_with_the_conversation() {
        let c = file();
        c.execute(
            "INSERT INTO conversation (id, kind, made) VALUES ('cv_a', 'group', 0)",
            [],
        )
        .unwrap();
        for p in 1..=5 {
            insert(&c, "cv_a", p, p, 3);
        }
        // Its newest change is an edit of an old message, which goes.
        c.execute("UPDATE message SET rev = 9 WHERE place = 3", [])
            .unwrap();
        // A member's mention and removal for herself go with their places.
        c.execute_batch(
            "INSERT INTO member (conversation, kind, id, since) VALUES ('cv_a', 'person', 'u_a', 0);
             INSERT INTO mention VALUES ('u_a', 'cv_a', 2), ('u_a', 'cv_a', 7);
             INSERT INTO hidden VALUES ('u_a', 'cv_a', 3);",
        )
        .unwrap();
        // ... found along the tables' key, not by reading all of them.
        let plan: Vec<String> = {
            let mut st = c
                .prepare(
                    // text-spaces: meant
                    "EXPLAIN QUERY PLAN DELETE FROM mention WHERE conversation = 'cv_a' AND place <= 5
                       AND person IN (SELECT id FROM member WHERE conversation = 'cv_a' AND kind = 'person')",
                )
                .unwrap();
            st.query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert!(
            plan.iter().any(|p| p.starts_with("SEARCH mention"))
                && !plan.iter().any(|p| p.starts_with("SCAN mention")),
            "{plan:?}"
        );
        let mut h = Held::default();
        assert_eq!(h.seq(&c, "cv_a").unwrap(), 9);
        let (n, pictures) = take_in(&c, &mut h, "cv_a", 5).unwrap();
        assert_eq!((n, pictures.len()), (10, 0), "its own number");
        let (expired, seq): (i64, i64) = c
            .query_row(
                "SELECT expired_before, seq FROM conversation WHERE id = 'cv_a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((expired, seq), (6, 10));
        let left: (i64, i64) = c
            .query_row(
                "SELECT (SELECT group_concat(place) FROM mention), (SELECT count(*) FROM hidden)",
                [],
                |r| Ok((r.get::<_, String>(0)?.parse().unwrap(), r.get(1)?)),
            )
            .unwrap();
        assert_eq!(left, (7, 0));
        // Worked out from the file again, with nothing of it left: no lower.
        assert_eq!(super::super::held::counted(&c, "cv_a").unwrap(), 10);
        assert_eq!(Held::default().next(&c, "cv_a").unwrap(), 11);
    }

    #[test]
    fn the_cap_is_a_tenth_of_the_disk_and_one_gib() {
        assert!(cap(&std::env::temp_dir()) <= CAP_BYTES);
        assert!(cap(&std::env::temp_dir()) > 0);
        assert_eq!(limits_of(true), (10_000, 6 << 20, 3 << 20));
        assert_eq!(limits_of(false), (100_000, 64 << 20, 200 << 20));
    }

    #[test]
    fn the_cap_is_read_again_once_its_reading_is_a_second_old_or_the_clock_went_back() {
        let mut kept = None;
        let mut reads = 0;
        let mut at = |now: i64, bytes: u64| {
            cap_at(&mut kept, now, || {
                reads += 1;
                bytes
            })
        };
        assert_eq!(at(10_000, 100), 100);
        assert_eq!(at(10_999, 200), 100, "within the second: the reading kept");
        assert_eq!(at(11_000, 200), 200, "a second later: read again");
        assert_eq!(at(9_000, 300), 300, "the clock went back: read again");
        assert_eq!(at(9_500, 400), 300);
        assert_eq!(reads, 3);
    }
}
