//! Changing a stored message (docs/contracts/api.md, "Chat kept in
//! HomeSM": "Editing", "Removing", "Remove for me", "Reactions", "Pins",
//! "Buttons"): each change takes the conversation's
//! next number, as the message's `rev`, in the step that stores it, and is
//! decided by the one function ([`may`]). What is asked again of a message
//! that has it already (removing what is removed, taking back a reaction
//! that is not there, a second answer, an edit to the wording it has)
//! answers the present state and takes no number.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Query, State};
use homesm_base::time::now_ms;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, R, St, no_content, ok};
use crate::core::{Core, lock};

use super::body::{self, Door, PartIn};
use super::conversations::cv_id;
use super::held::Held;
use super::may::{self, Act, Asker, View};
use super::members::{self, On, Want};
use super::message::{self, Reader, Row};
use super::pins::{self, MAX_PINS};
use super::roster::Roster;
use super::route::{Path, Route, route};
use super::store::{self, Loaded};
use super::sync::Changed;
use super::things;

/// Different reactions on a message.
pub const MAX_REACTIONS: usize = 12;
/// The characters of one emoji.
pub const MAX_EMOJI: usize = 32;
/// People of one reaction: one for each person of the home.
pub const MAX_REACTING: usize = 100;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/chat/conversations/{cv}/messages/{m}", super::sync::one),
    route!(Patch, "/chat/conversations/{cv}/messages/{m}", edit),
    route!(Delete, "/chat/conversations/{cv}/messages/{m}", remove),
    route!(Put, "/chat/conversations/{cv}/messages/{m}/reactions", react),
    route!(Delete, "/chat/conversations/{cv}/messages/{m}/reactions", unreact),
    route!(Post, "/chat/conversations/{cv}/messages/{m}/answer", answer),
    route!(Put, "/chat/conversations/{cv}/messages/{m}/pin", pin),
    route!(Delete, "/chat/conversations/{cv}/messages/{m}/pin", unpin),
    route!(Put, "/chat/conversations/{cv}/messages/{m}/hidden", hide),
    route!(Delete, "/chat/conversations/{cv}/messages/{m}/hidden", unhide),
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelQ {
    #[serde(default)]
    panel: Option<String>,
}

/// A message's id as the contract writes it; any other is no message.
fn m_id(id: &str) -> Result<String, ApiError> {
    if super::ids::place_of(id).is_some() {
        Ok(id.to_owned())
    } else {
        Err(ApiError::not_found("message"))
    }
}

/// What a change found, for its answer.
struct Done {
    row: Row,
    reply: Option<Row>,
    hidden: bool,
    loaded: Loaded,
    epoch: String,
    roster: Arc<Roster>,
    pins: Vec<pins::Pin>,
}

/// The conversation and the message a change is asked of, for a member
/// who may read it.
fn find(on: &On<'_>, a: &Asker, cv: &str, m: &str) -> Result<Result<(Loaded, View, Row), ApiError>, String> {
    let Some(l) = store::load(&on.file.conn, cv)? else {
        return Ok(Err(ApiError::not_member()));
    };
    let v = View::of(&l, on.roster, &a.person);
    if let Err(e) = may::may(a, &Act::Open, Some(&v)) {
        return Ok(Err(e));
    }
    let start = l.person(&a.person).and_then(|x| x.start).unwrap_or(0);
    match message::by_id(&on.file.conn, cv, m)?.filter(|r| r.place >= start) {
        Some(r) => Ok(Ok((l, v, r))),
        None => Ok(Err(ApiError::not_found("message"))),
    }
}

/// For tests only: the conversation whose next read in [`done`] fails,
/// once, as a read of the disk may fail right after a step's commit.
#[cfg(test)]
pub(super) static FAIL_DONE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// For tests only: the conversation whose next read of the row an edit
/// leaves fails, once.
#[cfg(test)]
pub(super) static FAIL_EDITED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Whether the test's fault of `hook` is set for `cv`: taken, it fails once.
#[cfg(test)]
fn fails(hook: &std::sync::Mutex<Option<String>>, cv: &str) -> bool {
    hook.lock().is_ok_and(|mut x| x.take_if(|c| c == cv).is_some())
}

/// The message as it is now, after a change or none, for the answer.
fn done(on: &mut On<'_>, a: &Asker, l: Loaded, place: i64) -> Result<Done, String> {
    let cv = l.conv.id.clone();
    #[cfg(test)]
    if fails(&FAIL_DONE, &cv) {
        return Err("chat: a test's read after the step failed".into());
    }
    let row = message::at_place(&on.file.conn, &cv, place)?.ok_or("chat: a message went")?;
    let reply = match row.reply_to {
        Some(p) => message::at_place(&on.file.conn, &cv, p)?,
        None => None,
    };
    Ok(Done {
        hidden: message::hidden_for(&on.file.conn, &a.person, &cv, place)?,
        reply,
        row,
        loaded: l,
        epoch: on.file.epoch.clone(),
        roster: on.roster.clone(),
        pins: pins::of(&on.file.conn, &cv)?,
    })
}

/// Runs a change as one step: `f` writes it and takes its number.
fn change<T>(
    on: &mut On<'_>,
    cv: &str,
    f: impl FnOnce(&rusqlite::Connection, &mut Held) -> Result<Result<T, ApiError>, String>,
) -> Result<Result<T, ApiError>, String> {
    members::step(&mut *on.file, cv, f)
}

/// The change for the event connection.
fn note(on: &mut On<'_>, cv: &str, seq: i64, place: i64, only: Option<&str>) {
    on.notes.messages.push(Changed {
        conversation: cv.to_owned(),
        seq,
        place,
        only: only.map(str::to_owned),
    });
}

async fn answer_of(core: &Arc<Core>, a: &Asker, d: &Done) -> Json {
    let o = super::sync::One {
        loaded: &d.loaded,
        epoch: &d.epoch,
        row: &d.row,
        reply: d.reply.as_ref(),
        hidden: d.hidden,
    };
    super::sync::one_answer(core, a, &d.roster, o).await
}

/// Runs a change of a message on its home's file: `f` decides and writes
/// it, and answers its place.
async fn on_message<F>(core: &Arc<Core>, a: &Asker, cv: &str, m: &str, f: F) -> Result<Done, ApiError>
where
    F: FnOnce(&mut On<'_>, Loaded, View, Row) -> Result<Result<(Loaded, i64), ApiError>, String>
        + Send
        + 'static,
{
    let (a2, cv2, m2) = (a.clone(), cv.to_owned(), m.to_owned());
    members::on_file(core, &a.home, Want::Make, move |mut on| {
        let (l, v, row) = match find(&on, &a2, &cv2, &m2)? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        match f(&mut on, l, v, row)? {
            Ok((l, place)) => done(&mut on, &a2, l, place).map(Ok),
            Err(e) => Ok(Err(e)),
        }
    })
    .await?
    .ok_or_else(ApiError::not_member)
}

fn ask(
    core: &Arc<Core>,
    p: &crate::api::Principal,
    cv: &str,
    m: &str,
) -> Result<(Asker, String, String), ApiError> {
    let a = Asker::of(core, p)?;
    may::before(&a, &Act::Open)?;
    Ok((a, cv_id(cv)?, m_id(m)?))
}

// ------------------------------------------------------------------ editing

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditIn {
    parts: Vec<PartIn>,
    wording: i64,
}

/// What an edit found.
enum Edited {
    Done,
    /// The words changed meanwhile.
    Conflict,
}

async fn edit(
    State(core): St,
    Auth(p): Auth,
    Path((cv, m)): Path<(String, String)>,
    Query(q): Query<PanelQ>,
    Door(b): Door<EditIn>,
) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    if b.wording < 1 {
        return Err(ApiError::invalid("/wording", "the number its words were set at"));
    }
    // A message with a picture may lose its words; that is known once it
    // is read.
    let checked = body::check(&b.parts, true)?;
    super::events::ready_for(&core, &p.home, &checked.things).await;
    let unseen = things::unseen(&lock(&core.model), &p.home, &a.person, &checked.things);
    let a2 = a.clone();
    let outcome = std::sync::Mutex::new(Edited::Done);
    let outcome = Arc::new(outcome);
    let o2 = outcome.clone();
    let handed: Arc<std::sync::Mutex<Option<super::todo::Handed>>> = Arc::default();
    let h2 = handed.clone();
    let (c2, home2) = (core.clone(), p.home.clone());
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        let now = on.now;
        let act = Act::Edit {
            msg: row.msg(),
            panel: q.panel.as_deref(),
            now,
        };
        if let Err(e) = may::may(&a2, &act, Some(&v)) {
            return Ok(Err(e));
        }
        if row.is_removed() || row.is_line() {
            if let Ok(mut x) = o2.lock() {
                *x = Edited::Conflict;
            }
            return Ok(Ok((l, row.place)));
        }
        // An edit to the wording it has answers it as it is.
        if row.parts.as_ref() == Some(&checked.parts) {
            return Ok(Ok((l, row.place)));
        }
        if b.wording != row.wording {
            if let Ok(mut x) = o2.lock() {
                *x = Edited::Conflict;
            }
            return Ok(Ok((l, row.place)));
        }
        if !checked.words && row.attachment.is_none() {
            return Ok(Err(ApiError::invalid(
                "/parts",
                "1 to 4,000 characters, or a picture",
            )));
        }
        // What the message links already stays, also when its writer no
        // longer sees it.
        let held_now = row.parts.as_ref().map(things::all_of).unwrap_or_default();
        if let Some(t) = unseen.difference(&held_now).next() {
            return Ok(Err(things::refused(t)));
        }
        let alerted = match body::alerted(&a2, &v, &l, on.roster, &checked.mentions, row.via.as_ref()) {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let cv = l.conv.id.clone();
        let place = row.place;
        let r = change(on, &cv, |conn, held| {
            let old: BTreeSet<String> = {
                let mut st = conn
                    .prepare_cached("SELECT person FROM mention WHERE conversation = ?1 AND place = ?2")
                    .map_err(|e| e.to_string())?;
                let rows = st
                    .query_map(params![cv, place], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
            };
            let newly: BTreeSet<String> = alerted.difference(&old).cloned().collect();
            for p in old.difference(&alerted) {
                conn.execute(
                    "DELETE FROM mention WHERE person = ?1 AND conversation = ?2 AND place = ?3",
                    params![p, cv, place],
                )
                .map_err(|e| e.to_string())?;
            }
            for p in &newly {
                conn.execute(
                    "INSERT OR IGNORE INTO mention (person, conversation, place) VALUES (?1, ?2, ?3)",
                    params![p, cv, place],
                )
                .map_err(|e| e.to_string())?;
            }
            // What the stored `todo` holds was handed over already when its
            // clearing waits: only the edit's own work is still to do, and
            // nothing when it newly mentions nobody. Its clearing, written
            // at the wording before, leaves the `todo` the edit writes.
            let was = if held.gave(&cv, place, row.wording) {
                None
            } else {
                row.todo.as_ref()
            };
            let todo = super::todo::of_edit(was, &newly);
            let n = held.next(conn, &cv)?;
            conn.execute(
                "UPDATE message SET parts = ?3, wording = ?4, rev = ?4, edited = ?5, todo = ?6
                 WHERE conversation = ?1 AND place = ?2",
                params![
                    cv,
                    place,
                    checked.parts.to_string(),
                    n,
                    now,
                    todo.as_ref().map(Json::to_string)
                ],
            )
            .map_err(|e| e.to_string())?;
            // The row as the edit leaves it, for the work it hands over, is
            // read in its own step: a failed read takes the edit back whole
            // and never leaves work stored that is neither given nor noted.
            let now_row = if newly.is_empty() {
                None
            } else {
                #[cfg(test)]
                if fails(&FAIL_EDITED, &cv) {
                    return Err("chat: a test's read of the edited row failed".into());
                }
                message::at_place(conn, &cv, place)?
            };
            Ok(Ok((n, newly, now_row)))
        })?;
        match r {
            Ok((n, newly, now_row)) => {
                // Only the edit's own work is handed over: what the stored
                // `todo` held before was handed over with its step.
                if let Some(now_row) = now_row
                    && let Ok(mut x) = h2.lock()
                {
                    let h = super::todo::Handed {
                        conversation: cv.clone(),
                        place,
                        id: row.id.clone(),
                        todo: json!({ super::todo::ALERT: newly }),
                        // Its clearing takes the `todo` this edit wrote, and
                        // the clearing of the work before it no longer does.
                        wording: n,
                        row: now_row,
                        loaded: l.clone(),
                        mentioned: newly.clone(),
                        // Who just read it is not alerted by the edit.
                        marks: on.file.held.waiting_marks(&cv),
                    };
                    // Noted in the edit's step, which is on the disk: the
                    // step that turns chat off may come right behind it.
                    super::todo::noted(&c2, &home2, std::slice::from_ref(&h));
                    *x = Some(h);
                }
                note(on, &cv, n, place, None);
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await;
    // The work its step stored and noted is handed over even when what is
    // read after the step fails: the step is on the disk.
    if let Some(h) = handed.lock().ok().and_then(|mut x| x.take()) {
        super::todo::hand_over(&core, &p.home, &[h]).await;
    }
    let d = d?;
    let conflict = outcome
        .lock()
        .map(|x| matches!(*x, Edited::Conflict))
        .unwrap_or(false);
    let v = answer_of(&core, &a, &d).await;
    if conflict {
        let mut e = ApiError::conflict("the words changed meanwhile");
        e.more().current = Some(v["message"].clone());
        return Err(e);
    }
    ok(v)
}

// ------------------------------------------------------------------ removing

async fn remove(
    State(core): St,
    Auth(p): Auth,
    Path((cv, m)): Path<(String, String)>,
    Query(q): Query<PanelQ>,
) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    let a2 = a.clone();
    let folder = super::pictures::folder(&core.cfg.data_dir, &a.home).map_err(ApiError::internal)?;
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if row.is_line() {
            return Ok(Err(ApiError::conflict(
                "a line of the conversation is not removed",
            )));
        }
        let now = on.now;
        let act = Act::Remove {
            msg: row.msg(),
            panel: q.panel.as_deref(),
            now,
        };
        if let Err(e) = may::may(&a2, &act, Some(&v)) {
            return Ok(Err(e));
        }
        if row.is_removed() {
            return Ok(Ok((l, row.place)));
        }
        let cv = l.conv.id.clone();
        let place = row.place;
        let by = json!({ "kind": "person", "id": a2.person });
        // The home's messages that hold its words go with it, each with its
        // own mark and number.
        let r = change(on, &cv, |conn, held| {
            let mut out = super::erase::Removed::default();
            super::erase::remove(conn, held, &cv, place, &by, now, false, &mut out)?;
            Ok(Ok(out))
        })?;
        match r {
            Ok(out) => {
                // Its picture's files go at once, now that the step is on
                // the disk.
                super::pictures::unlink(&folder, &out.pictures);
                out.note(&cv, on.notes);
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await?;
    ok(answer_of(&core, &a, &d).await)
}

// ------------------------------------------------------------------ remove for me

async fn hide(State(core): St, Auth(p): Auth, Path((cv, m)): Path<(String, String)>) -> R {
    hidden(core, p, cv, m, true).await
}

async fn unhide(State(core): St, Auth(p): Auth, Path((cv, m)): Path<(String, String)>) -> R {
    hidden(core, p, cv, m, false).await
}

async fn hidden(core: Arc<Core>, p: crate::api::Principal, cv: String, m: String, hide: bool) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    let a2 = a.clone();
    on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if let Err(e) = may::may(&a2, &Act::Hide { msg: row.msg() }, Some(&v)) {
            return Ok(Err(e));
        }
        let cv = l.conv.id.clone();
        let place = row.place;
        let me = a2.person.clone();
        if message::hidden_for(&on.file.conn, &me, &cv, place)? == hide {
            return Ok(Ok((l, place)));
        }
        let r = change(on, &cv, |conn, held| {
            let sql = if hide {
                "INSERT OR IGNORE INTO hidden (person, conversation, place) VALUES (?1, ?2, ?3)"
            } else {
                "DELETE FROM hidden WHERE person = ?1 AND conversation = ?2 AND place = ?3"
            };
            conn.execute(sql, params![me, cv, place])
                .map_err(|e| e.to_string())?;
            message::touch(conn, held, &cv, place).map(Ok)
        })?;
        match r {
            Ok(n) => {
                note(on, &cv, n, place, Some(&me));
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await?;
    no_content()
}

// ------------------------------------------------------------------ reactions

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReactIn {
    emoji: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmojiQ {
    emoji: String,
}

/// One emoji as a person sends it: 1 to 32 characters, none of them a
/// letter, a space or a control.
pub fn emoji_ok(e: &str) -> bool {
    let n = e.chars().count();
    (1..=MAX_EMOJI).contains(&n)
        && !e
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c.is_ascii_alphabetic())
}

/// A message's reactions with a person's reaction of an emoji added or
/// taken back; none when nothing changes; a limit refused.
pub fn react_in(list: &Json, emoji: &str, person: &str, add: bool) -> Result<Option<Json>, ApiError> {
    let mut l: Vec<Json> = list.as_array().cloned().unwrap_or_default();
    let i = l.iter().position(|x| x["emoji"] == json!(emoji));
    let people = |x: &Json| -> Vec<String> {
        x["people"]
            .as_array()
            .map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    match (i, add) {
        (Some(i), true) => {
            let mut ps = people(&l[i]);
            if ps.iter().any(|p| p == person) {
                return Ok(None);
            }
            if ps.len() >= MAX_REACTING {
                return Err(ApiError::limit_reached(
                    Limit::ChatReactions,
                    "this reaction has as many people as it may",
                ));
            }
            ps.push(person.to_owned());
            l[i]["people"] = json!(ps);
        }
        (None, true) => {
            if l.len() >= MAX_REACTIONS {
                return Err(ApiError::limit_reached(
                    Limit::ChatReactions,
                    format!("a message has at most {MAX_REACTIONS} different reactions"),
                ));
            }
            l.push(json!({ "emoji": emoji, "people": [person] }));
        }
        (Some(i), false) => {
            let ps: Vec<String> = people(&l[i]).into_iter().filter(|p| p != person).collect();
            if ps.len() == people(&l[i]).len() {
                return Ok(None);
            }
            if ps.is_empty() {
                l.remove(i);
            } else {
                l[i]["people"] = json!(ps);
            }
        }
        (None, false) => return Ok(None),
    }
    Ok(Some(Json::Array(l)))
}

async fn reaction(
    core: Arc<Core>,
    p: crate::api::Principal,
    cv: String,
    m: String,
    emoji: String,
    add: bool,
) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    if !emoji_ok(&emoji) {
        return Err(ApiError::invalid("/emoji", "one emoji"));
    }
    let a2 = a.clone();
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if let Err(e) = may::may(&a2, &Act::React, Some(&v)) {
            return Ok(Err(e));
        }
        if add && (row.is_removed() || row.is_line()) {
            return Ok(Err(ApiError::conflict("this takes no reaction")));
        }
        let list = row.reactions.clone().unwrap_or_else(|| json!([]));
        let new = match react_in(&list, &emoji, &a2.person, add) {
            Ok(Some(x)) => x,
            Ok(None) => return Ok(Ok((l, row.place))),
            Err(e) => return Ok(Err(e)),
        };
        let cv = l.conv.id.clone();
        let place = row.place;
        let r = change(on, &cv, |conn, held| {
            let empty = new.as_array().is_some_and(Vec::is_empty);
            message::set_json(conn, &cv, place, "reactions", (!empty).then_some(&new))?;
            message::touch(conn, held, &cv, place).map(Ok)
        })?;
        match r {
            Ok(n) => {
                note(on, &cv, n, place, None);
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await?;
    ok(answer_of(&core, &a, &d).await)
}

async fn react(
    State(core): St,
    Auth(p): Auth,
    Path((cv, m)): Path<(String, String)>,
    Body(b): Body<ReactIn>,
) -> R {
    reaction(core, p, cv, m, b.emoji, true).await
}

async fn unreact(
    State(core): St,
    Auth(p): Auth,
    Path((cv, m)): Path<(String, String)>,
    Query(q): Query<EmojiQ>,
) -> R {
    reaction(core, p, cv, m, q.emoji, false).await
}

// ------------------------------------------------------------------ pins

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinIn {
    #[serde(default)]
    until: Option<String>,
}

async fn pins_answer(core: &Arc<Core>, a: &Asker, d: &Done) -> Json {
    super::events::ready(core, &a.home, pins::parts(&d.pins)).await;
    let m = lock(&core.model);
    let start = d.loaded.person(&a.person).and_then(|x| x.start).unwrap_or(0);
    let rd = Reader {
        m: &m,
        r: &d.roster,
        home: &a.home,
        person: &a.person,
        start,
        now: now_ms(),
    };
    json!({ "epoch": d.epoch, "pins": d.pins.iter().map(|x| pins::view(&rd, x)).collect::<Vec<_>>() })
}

async fn pin(
    State(core): St,
    Auth(p): Auth,
    Path((cv, m)): Path<(String, String)>,
    // Its body is required, as the page always sends one: `{}` pins until
    // someone takes it down. A body that is not JSON is `bad_request`.
    Body(b): Body<PinIn>,
) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    let tz = lock(&core.model).tz_of(&p.home).clone();
    let until = pins::until(&tz, now_ms(), b.until.as_deref())?;
    let a2 = a.clone();
    let (c2, home2) = (core.clone(), p.home.clone());
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if let Err(e) = may::may(&a2, &Act::React, Some(&v)) {
            return Ok(Err(e));
        }
        if row.is_removed() || row.is_line() {
            return Ok(Err(ApiError::conflict("this is not pinned")));
        }
        let cv = l.conv.id.clone();
        let place = row.place;
        let was = pins::pinned(&on.file.conn, &cv, place)?;
        if was == Some(until) {
            return Ok(Ok((l, place)));
        }
        if was.is_none() && pins::count(&on.file.conn, &cv)? >= MAX_PINS {
            return Ok(Err(ApiError::limit_reached(
                Limit::ChatPins,
                format!("a conversation has at most {MAX_PINS} pins"),
            )));
        }
        let (me, now) = (a2.person.clone(), on.now);
        let r = change(on, &cv, |conn, held| {
            pins::put(conn, held, &cv, place, &me, until, now).map(Ok)
        })?;
        match r {
            Ok(n) => {
                note(on, &cv, n, place, None);
                on.notes.changed.insert(cv.clone(), n);
                // Chat's one timer takes it down at its end: told once the
                // step is on the disk, whatever the read for the answer.
                if let Some(end) = until {
                    super::night::pinned(&c2, &home2, end);
                }
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await?;
    ok(pins_answer(&core, &a, &d).await)
}

async fn unpin(State(core): St, Auth(p): Auth, Path((cv, m)): Path<(String, String)>) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    let a2 = a.clone();
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if let Err(e) = may::may(&a2, &Act::React, Some(&v)) {
            return Ok(Err(e));
        }
        let cv = l.conv.id.clone();
        let place = row.place;
        let mut taken = None;
        let r = change(on, &cv, |conn, held| {
            if pins::take_down(conn, held, &cv, place)? {
                taken = Some(held.seq(conn, &cv)?);
            }
            Ok(Ok(()))
        })?;
        if let Err(e) = r {
            return Ok(Err(e));
        }
        if let Some(n) = taken {
            note(on, &cv, n, place, None);
            on.notes.changed.insert(cv.clone(), n);
        }
        Ok(Ok((l, place)))
    })
    .await?;
    ok(pins_answer(&core, &a, &d).await)
}

// ------------------------------------------------------------------ buttons

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerIn {
    button: String,
}

async fn answer(
    State(core): St,
    Auth(p): Auth,
    crate::api::Peer(peer): crate::api::Peer,
    Path((cv, m)): Path<(String, String)>,
    Query(q): Query<PanelQ>,
    Body(b): Body<AnswerIn>,
) -> R {
    let (a, cv, m) = ask(&core, &p, &cv, &m)?;
    if !super::buttons::id_ok(&b.button) {
        return Err(ApiError::invalid("/button", "a button's id"));
    }
    let (a2, core2, button) = (a.clone(), core.clone(), b.button.clone());
    // The message whose answer counts, as read before its step: what the
    // rules are handed (its key) is known before any read after the step.
    let answered: Arc<std::sync::Mutex<Option<Row>>> = Arc::default();
    let ans2 = answered.clone();
    // The press found its step no longer waiting: the buttons were settled.
    let settled = Arc::new(std::sync::Mutex::new(false));
    let set2 = settled.clone();
    let home = p.home.clone();
    let d = on_message(&core, &a, &cv, &m, move |on, l, v, row| {
        if let Err(e) = may::may(
            &a2,
            &Act::Answer {
                panel: q.panel.is_some(),
            },
            Some(&v),
        ) {
            return Ok(Err(e));
        }
        let Some(bs) = row.buttons.clone().filter(|_| row.by_home()) else {
            return Ok(Err(ApiError::invalid("/button", "this message has no buttons")));
        };
        if row.is_removed() || super::buttons::gone(&bs, on.now) {
            return Ok(Err(ApiError::conflict("its buttons work no more")));
        }
        let Some(btn) = super::buttons::find(&bs, &button).cloned() else {
            // An answer's button that went with its wait, a routine's left.
            if super::buttons::went(&bs, &button) {
                return Ok(Err(ApiError::conflict("its buttons work no more")));
            }
            return Ok(Err(ApiError::invalid("/button", "not a button of this message")));
        };
        if super::buttons::answered(&bs, &a2.person, &button) {
            // Their answer is stored. A stop between storing it and the run
            // taking it leaves its step waiting: the same press again hands
            // it over (once taken, nothing waits for it any more).
            let again = super::buttons::answer_of(&bs, &a2.person) == Some(button.as_str())
                && super::rules::may_answer(&core2, &home, &l.conv.id, &row, &a2.person, &button)
                    == super::rules::Press::Counts;
            if again && let Ok(mut x) = ans2.lock() {
                *x = Some(row.clone());
            }
            return Ok(Ok((l, row.place)));
        }
        let cv = l.conv.id.clone();
        match super::rules::may_answer(&core2, &home, &cv, &row, &a2.person, &button) {
            super::rules::Press::Counts => {}
            super::rules::Press::Refused => {
                return Ok(Err(ApiError::forbidden("your answer does not count here")));
            }
            // Settled then and there as no longer asked, a change with its
            // own number; the press is answered `conflict`.
            super::rules::Press::NoLongerAsked => {
                let new = super::buttons::without_answers(&bs, row.at, on.now, true);
                let place = row.place;
                let r = change(on, &cv, |conn, held| {
                    message::set_json(conn, &cv, place, "buttons", Some(&new))?;
                    message::touch(conn, held, &cv, place).map(Ok)
                })?;
                return match r {
                    Ok(n) => {
                        note(on, &cv, n, place, None);
                        if let Ok(mut x) = set2.lock() {
                            *x = true;
                        }
                        Ok(Ok((l, place)))
                    }
                    Err(e) => Ok(Err(e)),
                };
            }
        }
        // A routine's button pressed again by the same person runs the
        // routine again with them; the message shows the press once.
        if super::buttons::pressed(&bs, &a2.person, &button) {
            if let Ok(mut x) = ans2.lock() {
                *x = Some(row.clone());
            }
            return Ok(Ok((l, row.place)));
        }
        let Some(new) = super::buttons::with_answer(&bs, &a2.person, &btn) else {
            return Ok(Err(ApiError::conflict(
                "this message has as many answers as it keeps",
            )));
        };
        let place = row.place;
        let r = change(on, &cv, |conn, held| {
            message::set_json(conn, &cv, place, "buttons", Some(&new))?;
            message::touch(conn, held, &cv, place).map(Ok)
        })?;
        match r {
            Ok(n) => {
                note(on, &cv, n, place, None);
                if let Ok(mut x) = ans2.lock() {
                    *x = Some(row.clone());
                }
                Ok(Ok((l, place)))
            }
            Err(e) => Ok(Err(e)),
        }
    })
    .await;
    // An answer that counts reaches the rules once its step is on the disk,
    // also when the read for the press's answer fails after that step.
    if let Some(row) = answered.lock().ok().and_then(|mut x| x.take()) {
        // Whether they were on the home network, as the access check
        // decides it for this request.
        let at_home = peer.is_some_and(crate::access::is_home_network);
        super::rules::answered(&core, &p.home, &cv, &row, &a.person, &b.button, at_home);
    }
    let d = d?;
    // The run that took it, now or at a press before that was not answered,
    // is on the disk before the press is answered.
    crate::automation::runs_kept(&core, &p.home)
        .await
        .map_err(crate::api::answer_not_kept)?;
    let v = answer_of(&core, &a, &d).await;
    if settled.lock().map(|x| *x).unwrap_or(false) {
        let mut e = ApiError::conflict("this is no longer asked: nothing waits for the answer");
        e.more().current = Some(v["message"].clone());
        return Err(e);
    }
    ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_of_each_emoji_from_a_person_and_twelve_on_a_message() {
        for ok in ["👍", "❤️", "🙏🏽", "1️⃣", "👨‍👩‍👧"] {
            assert!(emoji_ok(ok), "{ok}");
        }
        for bad in ["", "ok", "👍 👍", "\n", &"😀".repeat(33)] {
            assert!(!emoji_ok(bad), "{bad}");
        }
        let l = react_in(&json!([]), "👍", "u_amy", true).unwrap().unwrap();
        assert_eq!(
            react_in(&l, "👍", "u_amy", true).unwrap(),
            None,
            "the same again changes nothing"
        );
        let l = react_in(&l, "👍", "u_bob", true).unwrap().unwrap();
        assert_eq!(l, json!([{ "emoji": "👍", "people": ["u_amy", "u_bob"] }]));
        assert_eq!(
            react_in(&l, "😢", "u_amy", false).unwrap(),
            None,
            "taking back what is not there"
        );
        let l = react_in(&l, "👍", "u_amy", false).unwrap().unwrap();
        assert_eq!(l, json!([{ "emoji": "👍", "people": ["u_bob"] }]));
        let mut full = json!([]);
        for i in 0..MAX_REACTIONS {
            full = react_in(
                &full,
                &format!("{}", char::from_u32(0x1F600 + i as u32).unwrap()),
                "u_amy",
                true,
            )
            .unwrap()
            .unwrap();
        }
        let e = react_in(&full, "🙏", "u_amy", true).unwrap_err();
        assert_eq!((e.code, e.limit), ("limit_reached", Some(Limit::ChatReactions)));
        // One more person on a reaction that is there is no new reaction.
        assert!(react_in(&full, "😀", "u_bob", true).unwrap().is_some());
    }
}
