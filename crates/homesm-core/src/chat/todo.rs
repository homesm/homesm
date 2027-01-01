//! What is still to do for a stored message (docs/contracts/api.md, "Chat
//! kept in HomeSM"): the step that stores a message stores with
//! it what it still needs, its `todo`, an object whose keys are an open set:
//! `alert` (`true` for everyone it may alert, or the people an edit newly
//! mentions) and `rules` (it was said to the home, which may start
//! automations). After the step is on the disk, [`hand_over`] gives it to
//! whoever does it, each in a file of its own: the alerts ([`super::alerts`])
//! and the rules' side ([`super::rules`]); only after that is the `todo`
//! cleared, with the writer's next writing of what it holds
//! (`held::Held::flush`, at the core's minute or before the file closes), so
//! that a crash between hands the work over again and never loses it.
//! At start, what is left is done for the
//! messages stored less than [`AT_START_MS`] before the core stopped, and
//! dropped for the rest ([`at_start`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use homesm_base::time::{MINUTE, now_ms};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};

use crate::core::{Core, lock};

use crate::db::ChatOpen;

use super::held::Given;
use super::members::{self, Want};
use super::message::{self, Row};
use super::store::{self, Loaded};

/// What is still to do: alerting.
pub const ALERT: &str = "alert";
/// What is still to do: the home hears it (automations).
pub const RULES: &str = "rules";
/// At start, what is left is done for messages stored less than this
/// before the core stopped.
pub const AT_START_MS: i64 = 10 * MINUTE;
/// Before this instant (2026-01-01T00:00:00Z) the hub's clock was never
/// set: what is left is done and the log says so.
pub const CLOCK_FLOOR_MS: i64 = 1_767_225_600_000;
/// Messages taken up at start in one home's file.
pub const MAX_AT_START: usize = 1_000;

/// With alerting: the person whose message it replies to, alerted for a
/// reply (`alerts.rs`).
pub const REPLY: &str = "reply";

/// A new message's `todo` with whose message it replies to, when it alerts
/// and that is a person's.
pub fn with_reply(todo: Option<Json>, to: Option<&str>) -> Option<Json> {
    match (todo, to) {
        (Some(mut t), Some(p)) if t.get(ALERT).is_some() => {
            t[REPLY] = json!(p);
            Some(t)
        }
        (t, _) => t,
    }
}

/// A new message's `todo`: alerting when someone else is in the
/// conversation, the rules when it was said to the home; none when nothing.
pub fn of_new(alert: bool, rules: bool) -> Option<Json> {
    let mut v = json!({});
    if alert {
        v[ALERT] = json!(true);
    }
    if rules {
        v[RULES] = json!(true);
    }
    (alert || rules).then_some(v)
}

/// An edit's `todo`, joined with what was still to do: it alerts only the
/// people it newly mentions.
pub fn of_edit(was: Option<&Json>, newly: &BTreeSet<String>) -> Option<Json> {
    let mut v = was.cloned().unwrap_or_else(|| json!({}));
    if !newly.is_empty() && v.get(ALERT) != Some(&json!(true)) {
        let mut people: BTreeSet<String> = v
            .get(ALERT)
            .and_then(Json::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        people.extend(newly.iter().cloned());
        v[ALERT] = json!(people);
    }
    v.as_object().is_some_and(|o| !o.is_empty()).then_some(v)
}

/// One message whose work is handed over: what both who do it are given.
#[derive(Debug, Clone)]
pub struct Handed {
    pub conversation: String,
    pub place: i64,
    pub id: String,
    /// What it still has to do ([`ALERT`], [`RULES`]).
    pub todo: Json,
    /// The wording its `todo` was written at when this work was stored or
    /// read: its clearing leaves a `todo` an edit wrote since
    /// ([`super::held::Given`]).
    pub wording: i64,
    /// The message as stored.
    pub row: Row,
    /// Its conversation as it was when the message was stored.
    pub loaded: Loaded,
    /// The members its mentions alert, worked out once when it was stored
    /// (the `mention` table); for an edit, those it newly mentions.
    pub mentioned: BTreeSet<String>,
    /// The conversation's read marks that wait to be written, as the step
    /// held them (`Held::waiting_marks`): an alert counts them as read.
    /// At most one for each of its people.
    pub marks: Vec<(String, i64)>,
}

/// Whom a message alerts, as its `todo` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alerts<'a> {
    /// Nobody.
    Nobody,
    /// Everyone it may alert: the members, each by their own setting.
    Everyone,
    /// Only these people (an edit's newly mentioned).
    Only(&'a [Json]),
}

impl Handed {
    /// Whom it alerts.
    pub fn alerts(&self) -> Alerts<'_> {
        match self.todo.get(ALERT) {
            Some(Json::Bool(true)) => Alerts::Everyone,
            Some(Json::Array(people)) => Alerts::Only(people),
            _ => Alerts::Nobody,
        }
    }
    /// Whether the home hears it: it was said to the home, or the home
    /// hears everything there, and it may start automations.
    pub fn home_hears(&self) -> bool {
        self.todo.get(RULES) == Some(&json!(true))
    }
    /// What its clearing clears: its `todo` as far as it was written at its
    /// wording.
    pub fn given(&self) -> Given {
        Given {
            conversation: self.conversation.clone(),
            place: self.place,
            wording: self.wording,
        }
    }
}

/// Messages handed over at once at start: the rows read whole for them
/// (at most 16 KiB of parts each) stay within a megabyte.
pub const AT_START_STEP: usize = 64;

/// A step's messages are on the disk: their work goes to whoever does it,
/// each given the home, the conversation, the message as stored, whom it
/// alerts and whether the home hears it: the alerts
/// ([`super::alerts::stored`]) and the rules' side
/// ([`super::rules::stored`]). Then, and only then, what they still had to
/// do is cleared ([`cleared`]): a crash before that hands them over again
/// at the next start, never loses them. The step that stored them, or
/// read them to be handed over, noted them first ([`noted`]).
pub async fn hand_over(core: &Arc<Core>, home: &str, list: &[Handed]) {
    super::events::ready(core, home, list.iter().filter_map(|h| h.row.parts.as_ref())).await;
    give(core, home, list);
    cleared(core, home, list).await;
}

/// Messages whose work is handed over and not yet cleared that a home holds
/// at most ([`noted`], `state::Home::given`): the one step in flight of its
/// queue's one drain, at most 64 KiB of messages, an edit's one message and
/// the start's few at a time, each cleared at the writer's next turn. Beyond
/// it the oldest are forgotten; a stop before they are cleared hands their
/// work over again at the next start, as after a crash.
pub const MAX_GIVEN: usize = 4_096;

/// On the writer, in the step that stored the messages (or read them to be
/// handed over at start), once it is on the disk: they are noted for the
/// step that turns chat off. Noted in the step itself, and not when their
/// work is given after it, so that a switch queued behind the step always
/// finds them, and clears them as it closes the file ([`given_at_close`])
/// when their own clearing ([`cleared`]) comes after it. It clears nothing
/// itself: the order stays.
pub fn noted(core: &Core, home: &str, list: &[Handed]) {
    if list.is_empty() {
        return;
    }
    let mut m = lock(&core.model);
    if let Some(c) = m.chat.homes.get_mut(home) {
        c.given.extend(list.iter().map(Handed::given));
        let over = c.given.len().saturating_sub(MAX_GIVEN);
        c.given.drain(..over);
    }
}

/// The part of [`hand_over`] that gives the work to whoever does it, off the
/// writer, after the step that stored it noted it ([`noted`]).
pub fn give(core: &Arc<Core>, home: &str, list: &[Handed]) {
    for h in list {
        super::alerts::stored(core, home, h);
        super::rules::stored(core, home, h);
    }
}

/// The part of [`hand_over`] after the work was given: the writer clears
/// the messages' `todo` with what it next writes (`held::Held::flush`, at
/// the core's minute or before the file closes), at once when
/// [`super::held::MAX_DONE`] wait. Only in a file that is open: the step
/// that turned chat off meanwhile cleared them as it closed the file
/// ([`given_at_close`]), and with chat off no chat file opens. A file closed
/// for being idle or for a fifth meanwhile keeps their `todo`, handed over
/// again at a start within [`AT_START_MS`], as after a crash.
pub async fn cleared(core: &Arc<Core>, home: &str, list: &[Handed]) {
    if list.is_empty() {
        return;
    }
    let done: Vec<Given> = list.iter().map(Handed::given).collect();
    let (h, c) = (home.to_owned(), core.clone());
    let r = core
        .db
        .call(move |dbs| {
            if let Some(x) = lock(&c.model).chat.homes.get_mut(&h) {
                let mine: std::collections::HashSet<&Given> = done.iter().collect();
                x.given.retain(|g| !mine.contains(g));
            }
            if !dbs.chat_is_open(&h) {
                return Ok(());
            }
            let now = now_ms();
            let Some(f) = dbs.chat(&h, ChatOpen::Existing, now)? else {
                return Ok(());
            };
            for g in done {
                f.held.handed(g);
                if f.held.done_full()
                    && let Err(e) = f.held.flush(&f.conn, now)
                {
                    tracing::warn!("chat: what the file held was not written: {e}");
                }
            }
            Ok(())
        })
        .await;
    if let Err(e) = r {
        tracing::warn!("chat: the work handed over in {home} is cleared at the next start: {e}");
    }
}

/// On the writer, in the step that turns chat off, before it closes the
/// home's file: the messages whose work was given and whose clearing has not
/// come yet are cleared with what the file writes as it closes, since their
/// own clearing ([`cleared`]) opens no file.
pub fn given_at_close(core: &Core, dbs: &mut crate::db::Dbs, home: &str, now: i64) {
    let given = match lock(&core.model).chat.homes.get_mut(home) {
        Some(x) => std::mem::take(&mut x.given),
        None => return,
    };
    if given.is_empty() || !dbs.chat_is_open(home) {
        return;
    }
    if let Ok(Some(f)) = dbs.chat(home, ChatOpen::Existing, now) {
        for g in given {
            f.held.handed(g);
            if f.held.done_full()
                && let Err(e) = f.held.flush(&f.conn, now)
            {
                tracing::warn!("chat: what the file held was not written: {e}");
            }
        }
    }
}

/// A message whose work was left at start, by its key: read whole only
/// when it is handed over.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub conversation: String,
    pub place: i64,
    pub id: String,
    pub todo: Json,
    /// The wording its `todo` was written at, read with it.
    pub wording: i64,
}

/// A message left to do, read whole to be handed over: its row, its
/// conversation, the members its mentions alert and the read marks that
/// wait to be written. None when it went.
fn handed_of(conn: &Connection, held: &super::held::Held, p: Pending) -> Result<Option<Handed>, String> {
    let (Some(row), Some(loaded)) = (
        message::at_place(conn, &p.conversation, p.place)?,
        store::load(conn, &p.conversation)?,
    ) else {
        return Ok(None);
    };
    let mut st = conn
        .prepare_cached("SELECT person FROM mention WHERE conversation = ?1 AND place = ?2")
        .map_err(|e| e.to_string())?;
    let mentioned = st
        .query_map(params![p.conversation, p.place], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<BTreeSet<_>>>()
        .map_err(|e| e.to_string())?;
    let marks = held.waiting_marks(&p.conversation);
    Ok(Some(Handed {
        conversation: p.conversation,
        place: p.place,
        id: p.id,
        todo: p.todo,
        // The `todo` as it was read at start: an edit since wrote its own,
        // which its clearing leaves.
        wording: p.wording,
        row,
        loaded,
        mentioned,
        marks,
    }))
}

/// Which of the messages left to do at start are done: those stored less
/// than [`AT_START_MS`] before `stopped`, every one when the clock was never
/// set (`now` before [`CLOCK_FLOOR_MS`]) or nothing tells when it stopped.
pub fn to_do_at_start(left: Vec<(Pending, i64)>, stopped: Option<i64>, now: i64) -> (Vec<Pending>, usize) {
    let all = now < CLOCK_FLOOR_MS || stopped.is_none();
    let since = stopped.map_or(i64::MIN, |s| s - AT_START_MS);
    let mut dropped = 0;
    let mut out = Vec::new();
    for (h, at) in left {
        if all || at > since {
            out.push(h);
        } else {
            dropped += 1;
        }
    }
    (out, dropped)
}

/// What is left to do in a chat file, oldest first, each with its time,
/// and the time of the newest message, as when the core stopped.
type Left = (Vec<(Pending, i64)>, Option<i64>);

/// What was left in a file of the messages stored before `before`: those
/// stored since this start (whose time is never earlier than the clock was
/// when it was stored) are handed over by their own step.
fn left(conn: &Connection, before: i64) -> Result<Left, String> {
    let e = |x: rusqlite::Error| x.to_string();
    // The newest first, so that those stored shortly before the stop are
    // among the ones taken up; answered oldest first.
    let mut st = conn
        .prepare(
            "SELECT conversation, place, id, todo, at, wording FROM message WHERE todo IS NOT NULL AND at < ?2
             ORDER BY at DESC LIMIT ?1",
        )
        .map_err(e)?;
    let rows = st
        .query_map(
            params![i64::try_from(MAX_AT_START).unwrap_or(i64::MAX), before],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .map_err(e)?;
    let mut out = Vec::new();
    for x in rows {
        let (conversation, place, id, todo, at, wording) = x.map_err(e)?;
        let todo = serde_json::from_str(&todo).unwrap_or(Json::Null);
        out.push((
            Pending {
                conversation,
                place,
                id,
                todo,
                wording,
            },
            at,
        ));
    }
    out.reverse();
    let stopped: Option<i64> = conn
        .query_row("SELECT max(at) FROM message WHERE at < ?1", [before], |r| {
            r.get(0)
        })
        .map_err(e)?;
    Ok((out, stopped))
}

/// At start (`started`, the clock before the core answers anything): for
/// every home with chat on, what its messages still had to do is done, for
/// those stored less than 10 minutes before the core stopped; the rest is
/// dropped, and the log says how many. Messages stored since the start are
/// not among them; while the clock is not set nothing tells them apart.
pub async fn at_start(core: &Arc<Core>, started: i64) {
    let before = if started < CLOCK_FLOOR_MS {
        i64::MAX
    } else {
        started
    };
    let homes: Vec<String> = {
        let m = lock(&core.model);
        if core.demo_without_chat() {
            return;
        }
        m.chat
            .homes
            .iter()
            .filter(|(_, h)| h.settings.on)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for home in homes {
        let now = now_ms();
        let r = members::on_file(core, &home, Want::WhileOn, move |on| {
            let (list, stopped) = left(&on.file.conn, before)?;
            if list.is_empty() {
                return Ok(Ok(Vec::new()));
            }
            let (todo, dropped) = to_do_at_start(list, stopped, now);
            if dropped > 0 {
                tracing::info!(
                    "chat: {dropped} messages stored long before the stop are neither alerted nor heard by the automations now"
                );
            }
            if now < CLOCK_FLOOR_MS {
                tracing::info!("chat: the clock is not set: what was left is done for every message");
            }
            // What was dropped is not done later either.
            on.file
                .conn
                .execute(
                    "UPDATE message SET todo = NULL WHERE todo IS NOT NULL AND at <= ?1",
                    [stopped.map_or(i64::MIN, |s| s - AT_START_MS)],
                )
                .map_err(|e| e.to_string())?;
            Ok(Ok(todo))
        })
        .await;
        let list = match r {
            Ok(Some(list)) => list,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(
                    "chat: what {home}'s messages had left to do was not taken up: {}",
                    e.message
                );
                continue;
            }
        };
        // Read whole and handed over a few at a time.
        let mut rest = list.into_iter();
        loop {
            let chunk: Vec<Pending> = rest.by_ref().take(AT_START_STEP).collect();
            if chunk.is_empty() {
                break;
            }
            let (c2, h2) = (core.clone(), home.clone());
            let r = members::on_file(core, &home, Want::WhileOn, move |on| {
                let mut out = Vec::with_capacity(chunk.len());
                for p in chunk {
                    if let Some(h) = handed_of(&on.file.conn, &on.file.held, p)? {
                        out.push(h);
                    }
                }
                noted(&c2, &h2, &out);
                Ok(Ok(out))
            })
            .await;
            match r {
                Ok(Some(handed)) => hand_over(core, &home, &handed).await,
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(
                        "chat: what {home}'s messages had left to do was not taken up: {}",
                        e.message
                    );
                    break;
                }
            }
        }
    }
    // A camera's still that a stop left coming will not come.
    super::pictures::at_start(core, before).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(place: i64) -> Pending {
        Pending {
            conversation: "cv_a".into(),
            place,
            id: format!("m_aaaaaaaa{place}"),
            todo: json!({ "alert": true }),
            wording: place,
        }
    }

    #[test]
    fn at_start_only_what_was_stored_shortly_before_the_stop() {
        let stop = CLOCK_FLOOR_MS + 100 * MINUTE;
        let now = stop + 60 * MINUTE;
        let left = vec![
            (h(1), stop - 11 * MINUTE),
            (h(2), stop - 9 * MINUTE),
            (h(3), stop),
        ];
        let (todo, dropped) = to_do_at_start(left.clone(), Some(stop), now);
        assert_eq!(todo.iter().map(|x| x.place).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(dropped, 1);
        // A clock that was never set: everything, and the log says so.
        let (todo, dropped) = to_do_at_start(left, Some(stop), 1_000);
        assert_eq!((todo.len(), dropped), (3, 0));
    }

    #[test]
    fn at_start_the_newest_left_are_among_those_taken_up() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        let stop = CLOCK_FLOOR_MS + 100 * MINUTE;
        let put = |place: i64, at: i64| {
            c.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, todo)
                 VALUES ('cv_a', ?1, ?2, ?1, ?1, ?3, 'text', 'person', '{\"alert\":true}')",
                params![place, format!("m_aaaaaaaa{place}"), at],
            )
            .unwrap();
        };
        let old = i64::try_from(MAX_AT_START).unwrap();
        for p in 1..=old {
            put(p, stop - 60 * MINUTE);
        }
        put(old + 1, stop);
        put(old + 2, stop + 2 * MINUTE);
        let (list, stopped) = left(&c, stop + MINUTE).unwrap();
        assert_eq!((list.len(), stopped), (MAX_AT_START, Some(stop)));
        assert_eq!(
            list.last().map(|(h, _)| h.place),
            Some(old + 1),
            "oldest first, the newest kept"
        );
        let (todo, dropped) = to_do_at_start(list, stopped, stop + MINUTE);
        assert_eq!(
            (todo.iter().map(|h| h.place).collect::<Vec<_>>(), dropped),
            (vec![old + 1], MAX_AT_START - 1)
        );
    }

    #[test]
    fn what_a_message_still_has_to_do() {
        assert_eq!(of_new(false, false), None);
        assert_eq!(of_new(true, false), Some(json!({ "alert": true })));
        assert_eq!(of_new(true, true), Some(json!({ "alert": true, "rules": true })));
        assert_eq!(
            with_reply(of_new(true, false), Some("u_bob")),
            Some(json!({ "alert": true, "reply": "u_bob" }))
        );
        assert_eq!(
            with_reply(of_new(false, true), Some("u_bob")),
            Some(json!({ "rules": true })),
            "nobody is alerted"
        );
        let newly: BTreeSet<String> = ["u_bob".to_owned()].into();
        assert_eq!(of_edit(None, &newly), Some(json!({ "alert": ["u_bob"] })));
        assert_eq!(of_edit(None, &BTreeSet::new()), None);
        // A message not yet alerted at all stays so.
        assert_eq!(
            of_edit(Some(&json!({ "alert": true })), &newly),
            Some(json!({ "alert": true }))
        );
        assert_eq!(
            of_edit(Some(&json!({ "alert": ["u_amy"] })), &newly),
            Some(json!({ "alert": ["u_amy", "u_bob"] }))
        );
    }
}
