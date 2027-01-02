//! Removing and erasing (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Erasing").
//!
//! - **One message removed** ([`remove`]): its mark in its place with its own
//!   number, its mentions, pin and picture gone, and the home's messages
//!   that hold its words with it in the same step, each with its own mark
//!   and number, found by the place of their source without a scan.
//!   Removing a message and erasing it are the same; an erased one's mark
//!   says so (`erased`).
//! - **A person's own messages** (`DELETE /chat/mine`): the operation
//!   `chat_erase_mine`, which walks the home's conversations in steps of at
//!   most [`STEP`] messages with the writer free in between, erasing the
//!   person's among them with the home's that hold their words, and says how
//!   far it came. How far it came is kept in the chat file's `meta`
//!   (`erase_mine:<person>`), in the same step as what it erased, so that a
//!   restart goes on where it stopped ([`resume`]). While chat is off too.
//! - **The home's chat** (`GET`, `POST`, `DELETE /chat/erase`): asked for by
//!   an administrator of the home, kept with the home's chat settings, it
//!   takes effect [`ERASE_AFTER_MS`] later on chat's one timer
//!   (`night::run_due`); every member is told at once, and again when it is
//!   taken back ([`notice`]). Then the folder goes whole, file and pictures;
//!   the switch stays as it is: with chat on a new file, a new epoch,
//!   Family and its first line, and every connection told to load again
//!   (`live::reset`); with chat off nothing is left.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use homesm_base::time::{DAY, now_ms};
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, R, St, accepted, ok};
use crate::core::{Core, lock};
use crate::events::Topic;

use super::held::Held;
use super::may::{self, Act, Asker};
use super::members::{self, Notes, Want};
use super::route::{Route, route};
use super::settings::{self, Erase, Keep};
use super::sync::Changed;

/// An erase of a home's chat takes effect this long after it was asked
/// for, so that every member can save theirs.
pub const ERASE_AFTER_MS: i64 = 7 * DAY;
/// Messages one step of erasing a person's own walks at most, with the
/// writer free in between (the night's step).
pub const STEP: usize = 500;
/// The home's messages that hold one message's words, read at once: they
/// are few (a rule's step writes a message once), and all go in the step.
const SOURCED: i64 = 64;
/// Steps of one person's erase: a home's 100,000 messages in steps of 500
/// and its conversations many times over.
const MAX_STEPS: usize = 10_000;
/// People told of a coming erase or a shorter keeping time: a building's
/// 500 people.
pub const MAX_TOLD: i64 = 500;
/// The operation's kind (`Operation.kind`).
pub const OP_KIND: &str = "chat_erase_mine";

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Delete, "/chat/mine", erase_mine),
    route!(Get, "/chat/erase", get_erase),
    route!(Post, "/chat/erase", ask_erase),
    route!(Delete, "/chat/erase", take_back),
];

// ------------------------------------------------------------------ one message

/// What removing messages in a step did, to be told once it is on the
/// disk: each message that went with the number its mark took, the
/// pictures whose files go, and whether a pin went with them.
#[derive(Debug, Default)]
pub struct Removed {
    pub changes: Vec<(i64, i64)>,
    pub pictures: Vec<String>,
    pub pins: bool,
}

impl Removed {
    /// What the event connection is told of a conversation's removals.
    pub fn note(&self, cv: &str, notes: &mut Notes) {
        for (place, seq) in &self.changes {
            notes.messages.push(Changed {
                conversation: cv.to_owned(),
                seq: *seq,
                place: *place,
                only: None,
            });
        }
        if self.pins
            && let Some((_, n)) = self.changes.last()
        {
            notes.changed.insert(cv.to_owned(), *n);
        }
    }
}

/// The mark a removed message leaves (`ChatMessage.removed`): by whom
/// (`ChatAuthor`), when, and whether it was erased with its writer's
/// messages.
fn mark(by: &Json, now: i64, erased: bool) -> Json {
    let mut v = json!({ "by": by, "at": now });
    if erased {
        v["erased"] = json!(true);
    }
    v
}

/// Removes the message at `place` in the step being written, by `by` (a
/// `ChatAuthor`), at `now`; `erased` with all of its writer's. The home's
/// messages that hold its words go with it, each with its own mark and
/// number. A message that is not there or removed already is left
/// as it is.
#[allow(clippy::too_many_arguments)]
pub fn remove(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    place: i64,
    by: &Json,
    now: i64,
    erased: bool,
    out: &mut Removed,
) -> Result<(), String> {
    if !one(conn, held, cv, place, by, now, erased, out)? {
        return Ok(());
    }
    loop {
        let sourced: Vec<i64> = {
            // Along the lookup of sources, named: otherwise SQLite walks
            // every row of the conversation for a column it does not hold.
            let mut st = conn
                .prepare_cached(
                    "SELECT place FROM message INDEXED BY message_source
                     WHERE conversation = ?1 AND source_place = ?2 AND removed IS NULL LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![cv, place, SOURCED], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
        };
        if sourced.is_empty() {
            return Ok(());
        }
        for p in sourced {
            one(conn, held, cv, p, by, now, erased, out)?;
        }
    }
}

/// One message removed: whether it was there to remove.
#[allow(clippy::too_many_arguments)]
fn one(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    place: i64,
    by: &Json,
    now: i64,
    erased: bool,
    out: &mut Removed,
) -> Result<bool, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let picture: Option<bool> = conn
        .prepare_cached(
            "SELECT attachment IS NOT NULL FROM message WHERE conversation = ?1 AND place = ?2 AND removed IS NULL",
        )
        .map_err(e)?
        .query_row(params![cv, place], |r| r.get(0))
        .optional()
        .map_err(e)?;
    let Some(picture) = picture else {
        return Ok(false);
    };
    if picture {
        out.pictures.extend(super::attach::removed(conn, cv, place)?);
    }
    // By each of its people, along the table's key (person first).
    conn.execute(
        "DELETE FROM mention WHERE conversation = ?1 AND place = ?2
           AND person IN (SELECT id FROM member WHERE conversation = ?1 AND kind = 'person')",
        params![cv, place],
    )
    .map_err(e)?;
    out.pins |= conn
        .execute(
            "DELETE FROM pin WHERE conversation = ?1 AND place = ?2",
            params![cv, place],
        )
        .map_err(e)?
        > 0;
    let n = held.next(conn, cv)?;
    conn.execute(
        "UPDATE message SET rev = ?3, parts = NULL, attachment = NULL, reactions = NULL, buttons = NULL,
            handled = NULL, todo = NULL, source_place = NULL, removed = ?4
         WHERE conversation = ?1 AND place = ?2",
        params![cv, place, n, mark(by, now, erased).to_string()],
    )
    .map_err(e)?;
    out.changes.push((place, n));
    Ok(true)
}

// ------------------------------------------------------------------ a person's own

/// The `meta` key of a person's erase under way.
fn key_of(person: &str) -> String {
    format!("erase_mine:{person}")
}

/// How far a person's erase came, as `meta` keeps it: its operation, when
/// it was asked for, and the conversation (by when it was made and its id)
/// and place it walked to; none before the first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursor {
    op: String,
    asked: i64,
    at: Option<(i64, String, i64)>,
}

impl Cursor {
    fn json(&self) -> Json {
        let mut v = json!({ "op": self.op, "asked": self.asked });
        if let Some((made, cv, place)) = &self.at {
            v["made"] = json!(made);
            v["cv"] = json!(cv);
            v["place"] = json!(place);
        }
        v
    }
    fn parse(v: &Json) -> Option<Cursor> {
        let at = match (v["made"].as_i64(), v["cv"].as_str(), v["place"].as_i64()) {
            (Some(m), Some(c), Some(p)) => Some((m, c.to_owned(), p)),
            _ => None,
        };
        Some(Cursor {
            op: v["op"].as_str()?.to_owned(),
            asked: v["asked"].as_i64()?,
            at,
        })
    }
}

fn cursor(conn: &Connection, person: &str) -> Result<Option<Cursor>, String> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key_of(person)], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(v.and_then(|s| serde_json::from_str::<Json>(&s).ok())
        .and_then(|j| Cursor::parse(&j)))
}

/// Keeps a person's erase as under way in the file at `now`, before
/// anything is erased, unless one is under way already: a stop before it is
/// begun leaves it to go on at the next start, as its operation, from the
/// first conversation (`night::look`, [`resume`]). What removing a person
/// whose messages go writes before they are removed; its
/// operation's id is made here.
pub fn keep_mine(conn: &Connection, person: &str, now: i64) -> Result<(), String> {
    let c = Cursor {
        op: homesm_base::ids::new("op_"),
        asked: now,
        at: None,
    };
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
        params![key_of(person), c.json().to_string()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The erases under way that a file keeps: person and cursor, at most
/// [`MAX_TOLD`].
pub fn kept(conn: &Connection) -> Result<Vec<(String, String, i64)>, String> {
    let mut st = conn
        .prepare("SELECT key, value FROM meta WHERE key LIKE 'erase_mine:%' LIMIT ?1")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([MAX_TOLD], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for x in rows {
        let (k, v) = x.map_err(|e| e.to_string())?;
        let Some(person) = k.strip_prefix("erase_mine:") else {
            continue;
        };
        if let Some(c) = serde_json::from_str::<Json>(&v)
            .ok()
            .and_then(|j| Cursor::parse(&j))
        {
            out.push((person.to_owned(), c.op, c.asked));
        }
    }
    Ok(out)
}

/// The conversation after `after` (when it was made, its id), in the order
/// they were made: a conversation made meanwhile comes last.
fn next_conversation(conn: &Connection, after: Option<(i64, &str)>) -> Result<Option<(i64, String)>, String> {
    let (made, id) = after.unwrap_or((i64::MIN, ""));
    conn.query_row(
        "SELECT made, id FROM conversation WHERE made > ?1 OR (made = ?1 AND id > ?2) ORDER BY made, id LIMIT 1",
        params![made, id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// How far a walk came, in percent: the conversations before the one it is
/// in, and the part of that one walked.
fn progress(conn: &Connection, made: i64, cv: &str, place: i64, seq: i64) -> Result<f64, String> {
    let (before, all): (i64, i64) = conn
        .query_row(
            "SELECT count(*) FILTER (WHERE made < ?1 OR (made = ?1 AND id < ?2)), count(*) FROM conversation",
            params![made, cv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if all == 0 {
        return Ok(100.0);
    }
    let within = if seq > 0 {
        (place as f64 / seq as f64).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Ok(((before as f64 + within) / all as f64 * 100.0).clamp(0.0, 99.0))
}

/// Starts erasing all of a person's own messages in a home at `now`, as the
/// operation `chat_erase_mine`: its first state. One already under way for
/// that person is answered as it is. With no chat file there is nothing to
/// erase, and the operation is done at once. It is also what removing a
/// person whose messages go (`DELETE /people/{id}`, `chat_messages: go`)
/// starts, as erasing their own does.
pub async fn start_mine(core: &Arc<Core>, home: &str, person: &str, now: i64) -> Result<Json, ApiError> {
    let cause = Cause {
        by: CauseBy::Person,
        id: Some(person.to_owned()),
        parent: None,
    };
    let mut op = crate::ops::Op::new(OP_KIND, cause, Some(person.to_owned()));
    op.progress = Some(0.0);
    let id = op.id.clone();
    // Asked on the writer, which serves one ask at a time: one under way is
    // found and a new one marked under the same lock, so that two asks at
    // once begin one erase. A new one is kept in the file before anything
    // is erased, so that a restart goes on.
    let (h, p, id2, core2) = (home.to_owned(), person.to_owned(), id.clone(), core.clone());
    let start = core
        .db
        .call(move |dbs| {
            let Some(f) = dbs.chat(&h, crate::db::ChatOpen::Existing, now)? else {
                return Ok(Start::Nothing);
            };
            if let Some(running) = claim(&core2, &h, &p, &id2) {
                return Ok(Start::Running(running));
            }
            let c = Cursor {
                op: id2,
                asked: now,
                at: None,
            };
            if let Err(e) = f.conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key_of(&p), c.json().to_string()],
            ) {
                if let Some(x) = lock(&core2.model).chat.homes.get_mut(&h) {
                    x.night.erasing.remove(&p);
                }
                return Err(e.to_string());
            }
            Ok(Start::Begun)
        })
        .await?;
    match start {
        Start::Nothing => {
            op.progress = Some(100.0);
            op.finish("done", None, None);
            let j = op.json();
            lock(&core.ops).insert(op);
            tell_op(core, person, j.clone());
            Ok(j)
        }
        Start::Running(running) => {
            let mut ops = lock(&core.ops);
            if let Some(o) = ops.get(&running) {
                return Ok(o.json());
            }
            // Its operation was let go meanwhile: followed again by its id.
            op.id = running;
            let j = op.json();
            ops.insert(op);
            Ok(j)
        }
        Start::Begun => {
            let j = op.json();
            lock(&core.ops).insert(op);
            begin(core, home, person, &id);
            tell_op(core, person, j.clone());
            Ok(j)
        }
    }
}

/// What asking for a person's erase found on the writer.
enum Start {
    /// No chat file: nothing to erase.
    Nothing,
    /// One under way for that person: its operation.
    Running(String),
    /// Kept in the file and marked under way.
    Begun,
}

/// Marks a person's erase under way in memory as `op`, unless one already
/// is: then that one's operation. Found and marked under one lock, so that
/// two asks at once, or an ask and the start's look, begin one erase.
fn claim(core: &Core, home: &str, person: &str, op: &str) -> Option<String> {
    let mut m = lock(&core.model);
    let h = m.chat.homes.get_mut(home)?;
    if let Some(running) = h.night.erasing.get(person) {
        return Some(running.clone());
    }
    h.night.erasing.insert(person.to_owned(), op.to_owned());
    None
}

fn tell_op(core: &Core, person: &str, j: Json) {
    core.bus.send(
        Topic::Operations {
            person: Some(person.to_owned()),
        },
        j,
    );
}

/// Runs a person's erase that [`claim`] marked under way.
fn begin(core: &Arc<Core>, home: &str, person: &str, op: &str) {
    let (core, home, person, op) = (core.clone(), home.to_owned(), person.to_owned(), op.to_owned());
    tokio::spawn(async move { run_mine(&core, &home, &person, &op).await });
}

/// At start, the erases a file kept under way go on, each as its operation
/// again, with its id: a page that follows it finds it.
pub fn resume(core: &Arc<Core>, home: &str, kept: Vec<(String, String, i64)>) {
    for (person, op_id, asked) in kept {
        if claim(core, home, &person, &op_id).is_some() {
            continue;
        }
        let cause = Cause {
            by: CauseBy::Person,
            id: Some(person.clone()),
            parent: None,
        };
        let mut op = crate::ops::Op::new(OP_KIND, cause, Some(person.clone()));
        op.id = op_id.clone();
        op.started = asked;
        op.progress = Some(0.0);
        lock(&core.ops).insert(op);
        begin(core, home, &person, &op_id);
    }
}

/// A person's erase, a step at a time until it is done; its operation says
/// how far it came, and ends `done`, or `failed` with the error, the erase
/// then going on at the next start.
async fn run_mine(core: &Arc<Core>, home: &str, person: &str, op: &str) {
    let mut outcome: Result<(), String> = Ok(());
    match super::pictures::folder(&core.cfg.data_dir, home) {
        Err(e) => outcome = Err(e),
        Ok(folder) => {
            for _ in 0..MAX_STEPS {
                match mine_step(core, home, person, &folder).await {
                    Ok(Some(p)) => {
                        let j = lock(&core.ops).get_mut(op).map(|o| {
                            o.progress = Some(p);
                            o.json()
                        });
                        if let Some(j) = j {
                            tell_op(core, person, j);
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        outcome = Err(e);
                        break;
                    }
                }
            }
        }
    }
    if let Some(h) = lock(&core.model).chat.homes.get_mut(home) {
        h.night.erasing.remove(person);
    }
    let j = lock(&core.ops).get_mut(op).map(|o| {
        match &outcome {
            Ok(()) => {
                o.progress = Some(100.0);
                o.finish("done", None, None);
            }
            Err(e) => o.finish("failed", None, Some(e.clone())),
        }
        o.json()
    });
    if let Some(j) = j {
        tell_op(core, person, j);
    }
    if let Err(e) = outcome {
        tracing::warn!(
            "chat: a person's messages in {home} were not all erased; it goes on at the next start: {e}"
        );
    }
    super::night::close_if_off(core, home).await;
}

/// One step of a person's erase: at most [`STEP`] messages of one
/// conversation walked, the person's among them erased with the home's that
/// hold their words, and how far it came written in the same step. How far
/// it came, in percent; none when it is done (or the file or its cursor is
/// gone).
async fn mine_step(core: &Arc<Core>, home: &str, person: &str, folder: &Path) -> Result<Option<f64>, String> {
    let (p, folder): (String, PathBuf) = (person.to_owned(), folder.to_owned());
    let r = members::on_file(core, home, Want::Existing, move |on| {
        let now = on.now;
        let (c, made, cv, place) = {
            let conn = &on.file.conn;
            let Some(c) = cursor(conn, &p)? else {
                return Ok(Ok(None));
            };
            let (made, cv, place) = match &c.at {
                Some(x) => x.clone(),
                None => match next_conversation(conn, None)? {
                    Some((m, cv)) => (m, cv, 0),
                    None => {
                        conn.execute("DELETE FROM meta WHERE key = ?1", [key_of(&p)])
                            .map_err(|e| e.to_string())?;
                        return Ok(Ok(None));
                    }
                },
            };
            (c, made, cv, place)
        };
        // The messages walked, and which of them are the person's to erase.
        let rows: Vec<(i64, bool)> = {
            let mut st = on
                .file
                .conn
                .prepare_cached(
                    "SELECT place, author_kind = 'person' AND author_id = ?3 AND kind = 'text' AND removed IS NULL
                     FROM message WHERE conversation = ?1 AND place > ?2 ORDER BY place LIMIT ?4",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(
                    params![cv, place, p, i64::try_from(STEP).unwrap_or(i64::MAX)],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
        };
        let last = rows.last().map_or(place, |r| r.0);
        // Where the next step goes on: further in this conversation, the
        // next one, or nowhere.
        let next = if rows.len() == STEP {
            Some((made, cv.clone(), last))
        } else {
            next_conversation(&on.file.conn, Some((made, &cv)))?.map(|(m, n)| (m, n, 0))
        };
        let by = json!({ "kind": "person", "id": p });
        let mine: Vec<i64> = rows.iter().filter(|r| r.1).map(|r| r.0).collect();
        let after = next.as_ref().map(|(m, n, pl)| Cursor {
            op: c.op.clone(),
            asked: c.asked,
            at: Some((*m, n.clone(), *pl)),
        });
        let (key, cv2) = (key_of(&p), cv.clone());
        let r = members::step(&mut *on.file, &cv, move |conn, held| {
            let mut out = Removed::default();
            for place in &mine {
                remove(conn, held, &cv2, *place, &by, now, true, &mut out)?;
            }
            match &after {
                Some(c) => conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![key, c.json().to_string()],
                ),
                None => conn.execute("DELETE FROM meta WHERE key = ?1", [&key]),
            }
            .map_err(|e| e.to_string())?;
            Ok(Ok(out))
        })?;
        let out = match r {
            Ok(o) => o,
            Err(e) => return Ok(Err(e)),
        };
        // The files of its pictures go now that the step is on the disk.
        super::pictures::unlink(&folder, &out.pictures);
        out.note(&cv, on.notes);
        match next {
            None => Ok(Ok(None)),
            Some((m, n, pl)) => {
                let crate::db::ChatFile { conn, held, .. } = &mut *on.file;
                let seq = held.seq(conn, &n)?;
                Ok(Ok(Some(progress(conn, m, &n, pl, seq)?)))
            }
        }
    })
    .await
    .map_err(|e| e.message)?;
    Ok(r.flatten())
}

// ------------------------------------------------------------------ the routes of one's own

/// `DELETE /chat/mine`: `202` with the operation.
async fn erase_mine(State(core): St, Auth(p): Auth) -> R {
    let a = Asker::of(&core, &p)?;
    may::may(&a, &Act::EraseMine, None)?;
    let op = start_mine(&core, &p.home, &p.person, now_ms()).await?;
    accepted(op)
}

// ------------------------------------------------------------------ the home's chat

/// `GET /chat/erase`: the coming erase (`ChatErase`), `{}` while none is
/// coming; to anyone of the home with a session, while chat is off too.
async fn get_erase(State(core): St, Auth(p): Auth) -> R {
    super::gate::session(&p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    let e = lock(&core.model)
        .chat
        .settings(&p.home)
        .and_then(|s| s.erase.clone());
    ok(e.map_or_else(|| json!({}), |e| e.json()))
}

/// The activity entry of an erase asked for or taken back, naming who and
/// no conversation.
fn activity(core: &Core, home: &str, event: &str, cause: &Cause) {
    core.activity_in(
        home,
        "chat",
        None,
        None,
        None,
        None,
        Some(&json!({ "event": event })),
        None,
        Some(cause),
        None,
    );
}

/// `POST /chat/erase`, by an administrator of the home: all of its chat is
/// erased [`ERASE_AFTER_MS`] from now. One already coming is answered as it
/// is; a home that keeps no chat file has nothing to erase (`conflict`).
async fn ask_erase(State(core): St, Auth(p): Auth) -> R {
    super::gate::session(&p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    p.need_admin()?;
    let now = now_ms();
    let (home, by, core2) = (p.home.clone(), p.person.clone(), core.clone());
    let done = core
        .db
        .call(move |dbs| {
            let s = settings::read(&dbs.home, &home);
            let (Some(mut s), true) = (s, dbs.chat_exists(&home)) else {
                return Ok(None);
            };
            if let Some(e) = &s.erase {
                return Ok(Some((e.clone(), false)));
            }
            let e = Erase {
                at: now + ERASE_AFTER_MS,
                by,
                asked: now,
            };
            s.erase = Some(e.clone());
            settings::write(&dbs.home, &home, &s)?;
            // Memory follows the disk in the writer's order.
            lock(&core2.model).chat.set(&home, s);
            Ok(Some((e, true)))
        })
        .await?;
    let Some((e, new)) = done else {
        return Err(ApiError::conflict("this home keeps no chat to erase"));
    };
    if new {
        activity(&core, &p.home, "erase_asked", &p.cause());
        notice(
            &core,
            &p.home,
            Notice::Erase {
                by: e.by.clone(),
                at: e.at,
            },
        )
        .await;
        // Chat's one timer takes its day.
        core.wake.notify_one();
    }
    ok(e.json())
}

/// `DELETE /chat/erase`, by an administrator of the home: a coming erase is
/// taken back, and every member told; `{}` either way.
async fn take_back(State(core): St, Auth(p): Auth) -> R {
    super::gate::session(&p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    p.need_admin()?;
    let (home, core2) = (p.home.clone(), core.clone());
    let was = core
        .db
        .call(move |dbs| {
            let Some(mut s) = settings::read(&dbs.home, &home) else {
                return Ok(false);
            };
            if s.erase.take().is_none() {
                return Ok(false);
            }
            settings::write(&dbs.home, &home, &s)?;
            lock(&core2.model).chat.set(&home, s);
            Ok(true)
        })
        .await?;
    if was {
        activity(&core, &p.home, "erase_withdrawn", &p.cause());
        notice(&core, &p.home, Notice::Withdrawn { by: p.person.clone() }).await;
        core.wake.notify_one();
    }
    ok(json!({}))
}

/// The day of a home's erase came, at `now`: the folder goes whole, file and
/// pictures; with chat on a new file is made at once, with a new epoch,
/// Family and its first line, and every connection of the home is told to
/// load again; with chat off nothing is left. An erase taken back meanwhile
/// is not done. A folder that cannot be deleted yet (a file still open
/// elsewhere) is tried again on the timer.
pub async fn run_home(core: &Arc<Core>, home: &str, now: i64) -> Result<(), String> {
    let r = super::roster::get(&mut lock(&core.model), home);
    let (h, core2, r2) = (home.to_owned(), core.clone(), r.clone());
    let done = core
        .db
        .call(move |dbs| {
            let Some(mut s) = settings::read(&dbs.home, &h) else {
                return Ok(None);
            };
            if s.erase.as_ref().is_none_or(|e| e.at > now) {
                return Ok(None);
            }
            dbs.chat_close(&h);
            let dir = crate::db::chat_dir(&dbs.dir, &h)?;
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
            s.erase = None;
            settings::write(&dbs.home, &h, &s)?;
            lock(&core2.model).chat.set(&h, s.clone());
            let mut notes = Notes::default();
            let mut followed = super::rules::Followed::default();
            if s.on {
                let f = members::open(dbs, &h, Want::Make, &r2, now, &mut notes)?
                    .ok_or_else(|| format!("chat: the file of {h} was not made anew"))?;
                super::live::emit(&core2, &h, f, &r2, &mut notes, now);
                // What the rules know of the conversations is read from the
                // new file at once, and every document checked again: each
                // conversation is new.
                followed = super::rules::follow(&core2, &h, f, &std::collections::BTreeSet::new());
                followed.recheck = true;
            }
            Ok(Some((s.on, notes, followed)))
        })
        .await?;
    let Some((on, notes, followed)) = done else {
        return Ok(());
    };
    {
        let mut m = lock(&core.model);
        if let Some(c) = m.chat.homes.get_mut(home) {
            // A new file is looked at anew; with chat off there is none.
            let d = &mut c.night;
            *d = super::night::Due {
                looked: !on,
                file: on,
                running: d.running,
                erasing: std::mem::take(&mut d.erasing),
                ..Default::default()
            };
        }
    }
    if on {
        members::tell(core, home, &r, notes);
        super::live::reset(core, home);
        super::rules::followed(core, home, followed);
    } else {
        super::live::off(core, home);
    }
    tracing::info!("chat: all of {home}'s chat was erased");
    Ok(())
}

// ------------------------------------------------------------------ telling the members

/// What every member of a home's conversations is told.
#[derive(Debug, Clone)]
pub enum Notice {
    /// All of the home's chat is erased at `at`, as `by` asked.
    Erase { by: String, at: i64 },
    /// `by` took a coming erase back.
    Withdrawn { by: String },
    /// A shorter keeping time takes effect at `from`.
    Keep { from: i64, keep: Keep },
}

/// Every person who is in one of the home's conversations now is told by a
/// notification of the core's own, in their language, naming no
/// conversation and holding no words. Nothing when the home keeps no file.
pub async fn notice(core: &Arc<Core>, home: &str, what: Notice) {
    let people = members::on_file(core, home, Want::Existing, |on| {
        let mut st = on
            .file
            .conn
            .prepare(
                "SELECT DISTINCT id FROM member WHERE kind = 'person' AND left IS NULL ORDER BY id LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([MAX_TOLD], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        Ok(Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?))
    })
    .await;
    let people = match people {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("chat: the members of {home} were not told: {}", e.message);
            return;
        }
    };
    let told: Vec<(String, String, String)> = {
        let m = lock(&core.model);
        let tz = m.tz_of(home).clone();
        let name = |id: &str| m.people.get(id).map_or_else(|| id.to_owned(), |p| p.name.clone());
        people
            .iter()
            .map(|p| {
                let w = super::words::of(&m, p);
                let days = |n: u64| super::words::days(&m.language_of(p), n);
                let (title, message) = match &what {
                    Notice::Erase { by, at } => (
                        w.erase_title,
                        super::words::fill(
                            w.erase,
                            &[
                                ("who", &name(by)),
                                ("when", &super::words::moment(&m.locale_of(p), &tz, *at)),
                            ],
                        ),
                    ),
                    Notice::Withdrawn { by } => (
                        w.erase_back_title,
                        super::words::fill(w.erase_back, &[("who", &name(by))]),
                    ),
                    Notice::Keep { from, keep } => (
                        w.keep_title,
                        super::words::fill(
                            w.keep,
                            &[
                                ("when", &super::words::moment(&m.locale_of(p), &tz, *from)),
                                ("messages", &days(u64::from(keep.messages))),
                                ("people", &days(u64::from(keep.people_pictures))),
                                ("home", &days(u64::from(keep.home_pictures))),
                            ],
                        ),
                    ),
                };
                (p.clone(), title.to_owned(), message)
            })
            .collect()
    };
    let cause = Cause::new(CauseBy::System, "chat");
    let now = now_ms();
    for (p, title, message) in told {
        crate::automation::notify_one(core, home, &p, Some(&title), &message, "normal", &[], &cause, now);
    }
    super::night::close_if_off(core, home).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_is_kept_as_it_is_read() {
        for c in [
            Cursor {
                op: "op_a".into(),
                asked: 5,
                at: None,
            },
            Cursor {
                op: "op_a".into(),
                asked: 5,
                at: Some((7, "cv_b".into(), 500)),
            },
        ] {
            assert_eq!(Cursor::parse(&c.json()), Some(c.clone()));
        }
        assert_eq!(Cursor::parse(&json!({ "asked": 1 })), None);
        assert_eq!(
            mark(&json!({ "kind": "person", "id": "u_amy" }), 9, true),
            json!({ "by": { "kind": "person", "id": "u_amy" }, "at": 9, "erased": true })
        );
    }
}
