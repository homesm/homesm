//! Order and catching up (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Order, catching up, sending once"): every change
//! of a conversation takes its next number in the step that stores it; a
//! message has `place` and `rev`. `GET .../messages` answers a page (the
//! newest, those before a place, those around one message) or what changed
//! after a number (`since`), read on a connection that only reads, with the
//! header whole, the epoch and `expired_before`; a client whose copy cannot
//! be caught up is answered `reset` with the newest page.
//!
//! A change a member may not see (a message from before their start,
//! another person's "Remove for me") reaches them as its bare number
//! ([`bare_for`]): the event connection sends each change so.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::extract::{Query, State};
use homesm_base::time::now_ms;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, R, St, ok};
use crate::core::{Core, lock};

use super::conversations::cv_id;
use super::header::{self, Read};
use super::held;
use super::may::{self, Act, Asker, View};
use super::members::{self, Want};
use super::message::{self, COLUMNS, Reader, Row};
use super::roster::Roster;
use super::route::Path;
use super::store;

/// A page of history: its messages by default, and at most.
pub const PAGE: usize = 50;
pub const MAX_PAGE: usize = 100;
/// What changed after a number: messages in one answer.
pub const MAX_SINCE: usize = 500;
/// An answer of messages, in bytes.
pub const MAX_ANSWER: usize = 256 * 1024;
/// The first state of a conversation's topic: its newest [`PAGE`] messages,
/// in at most this many bytes.
pub const FIRST_BYTES: usize = 64 * 1024;

/// A change a step stored, for the event connection: the conversation, the
/// number it took, the message's place, and, for a change only one person
/// sees whole (their own "Remove for me"), that person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub conversation: String,
    pub seq: i64,
    pub place: i64,
    pub only: Option<String>,
}

/// Whether a member gets a change as its bare number: it concerns a message
/// from before their start, or another person's "Remove for me".
pub fn bare_for(c: &Changed, reader: &str, start: i64) -> bool {
    c.place < start || c.only.as_deref().is_some_and(|p| p != reader)
}

/// A change as its bare number (`ChatChange`).
pub fn bare(epoch: &str, seq: i64) -> Json {
    json!({ "epoch": epoch, "seq": seq })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    around: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    since: Option<i64>,
    #[serde(default)]
    epoch: Option<String>,
}

/// What is asked of a conversation's messages.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ask {
    /// The topic's first state: [`PAGE`] and [`FIRST_BYTES`].
    First,
    Newest(usize),
    Before(i64, usize),
    Around(i64, usize),
    Since(i64, Option<String>),
}

/// What a read of messages found, to be answered.
#[derive(Debug)]
pub struct Got {
    pub read: Read,
    pub rows: Vec<Row>,
    /// The messages they reply to, by place.
    pub replies: BTreeMap<i64, Row>,
    /// The places among them the reader removed for themselves.
    pub hidden: BTreeSet<i64>,
    pub more: bool,
    pub upto: Option<i64>,
    pub reset: bool,
    /// The names the file keeps of its writers who were removed from the
    /// home (`gone::names`), by id.
    pub names: BTreeMap<String, Json>,
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

fn epoch_of(conn: &Connection) -> Result<String, String> {
    conn.query_row("SELECT value FROM meta WHERE key = 'epoch'", [], |r| r.get(0))
        .map_err(e)
}

/// Messages of a conversation from `from` on, newest first, before
/// `before`: at most `n`.
fn newest(conn: &Connection, cv: &str, from: i64, before: i64, n: usize) -> Result<Vec<Row>, String> {
    message::rows(
        conn,
        &format!(
            "SELECT {COLUMNS} FROM message WHERE conversation = ?1 AND place >= ?2 AND place < ?3
             ORDER BY place DESC LIMIT ?4"
        ),
        rusqlite::params![cv, from, before, i64::try_from(n).unwrap_or(i64::MAX)],
    )
}

/// A page, oldest first, of at most `n` messages and [`MAX_ANSWER`] bytes,
/// read newest first before `before`; whether older ones are left.
fn page_before(
    conn: &Connection,
    cv: &str,
    start: i64,
    before: i64,
    n: usize,
) -> Result<(Vec<Row>, bool), String> {
    page_within(conn, cv, start, before, n, MAX_ANSWER)
}

/// [`page_before`] within `bytes`.
fn page_within(
    conn: &Connection,
    cv: &str,
    start: i64,
    before: i64,
    n: usize,
    bytes: usize,
) -> Result<(Vec<Row>, bool), String> {
    let mut rows = newest(conn, cv, start, before, n + 1)?;
    let mut more = rows.len() > n;
    rows.truncate(n);
    let mut size = 0;
    let mut keep = 0;
    for r in &rows {
        size += r.size();
        if size > bytes && keep > 0 {
            more = true;
            break;
        }
        keep += 1;
    }
    rows.truncate(keep);
    rows.reverse();
    Ok((rows, more))
}

/// A row's answered size as [`Row::size`] works it out, in SQL: the rows of
/// `since` are picked by place, rev and size before any is read whole.
// text-spaces: meant
pub const SIZE_SQL: &str = "256 + 2 * coalesce(length(CAST(parts AS BLOB)), 0)
    + coalesce(length(CAST(system AS BLOB)), 0) + coalesce(length(CAST(reactions AS BLOB)), 0)
    + coalesce(length(CAST(buttons AS BLOB)), 0) + coalesce(length(CAST(attachment AS BLOB)), 0)
    + coalesce(length(CAST(via AS BLOB)), 0)";

/// One row of `since` before it is read: its place, rev and answered size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pick {
    place: i64,
    rev: i64,
    size: usize,
}

fn picks(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Pick>, String> {
    let mut st = conn.prepare_cached(sql).map_err(e)?;
    let rows = st
        .query_map(p, |r| {
            Ok(Pick {
                place: r.get(0)?,
                rev: r.get(1)?,
                size: usize::try_from(r.get::<_, i64>(2)?).unwrap_or(usize::MAX),
            })
        })
        .map_err(e)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// Which rows `since` answers: by `rev`, at most [`MAX_SINCE`] and
/// [`MAX_ANSWER`] bytes; whether more is left, and the highest number
/// covered.
fn pick_since(new: Vec<Pick>, changed: Vec<Pick>, since: i64, seq: i64) -> (Vec<Pick>, bool, i64) {
    // Past a list cut short, a number may belong to a message not picked:
    // the answer covers only the numbers below it.
    let mut bound = i64::MAX;
    if new.len() > MAX_SINCE {
        bound = bound.min(new[MAX_SINCE].place);
    }
    if changed.len() > MAX_SINCE {
        bound = bound.min(changed[MAX_SINCE].rev);
    }
    let mut all: Vec<Pick> = new.into_iter().chain(changed).filter(|r| r.rev < bound).collect();
    all.sort_by_key(|r| r.rev);
    let (mut size, mut keep) = (0usize, 0usize);
    for r in &all {
        size = size.saturating_add(r.size);
        if keep >= MAX_SINCE || (size > MAX_ANSWER && keep > 0) {
            break;
        }
        keep += 1;
    }
    let cut = keep < all.len();
    all.truncate(keep);
    let upto = if cut {
        all.last().map_or(since, |r| r.rev)
    } else if bound < i64::MAX {
        bound - 1
    } else {
        seq
    };
    (all, cut || bound < i64::MAX, upto.max(since))
}

/// What changed after `since`: every message from the reader's start whose
/// `rev` is above it, by `rev`, at most [`MAX_SINCE`] and [`MAX_ANSWER`]
/// bytes; whether more is left, and the highest number covered. The rows
/// are picked by their place, rev and size first, and only those answered
/// are read.
fn since(
    conn: &Connection,
    cv: &str,
    start: i64,
    since: i64,
    seq: i64,
) -> Result<(Vec<Row>, bool, i64), String> {
    let n = i64::try_from(MAX_SINCE + 1).unwrap_or(i64::MAX);
    // New since: along the key.
    let new = picks(
        conn,
        &format!(
            "SELECT place, rev, {SIZE_SQL} FROM message WHERE conversation = ?1 AND place > ?2 AND place >= ?3
             ORDER BY place LIMIT ?4"
        ),
        rusqlite::params![cv, since, start, n],
    )?;
    // Older ones changed since: along the lookup of changed messages.
    let changed = picks(
        conn,
        &format!(
            "SELECT place, rev, {SIZE_SQL} FROM message WHERE conversation = ?1 AND rev > place AND rev > ?2
               AND place <= ?2 AND place >= ?3
             ORDER BY rev LIMIT ?4"
        ),
        rusqlite::params![cv, since, start, n],
    )?;
    let (kept, more, upto) = pick_since(new, changed, since, seq);
    let mut rows = Vec::with_capacity(kept.len());
    for p in kept {
        if let Some(r) = message::at_place(conn, cv, p.place)? {
            rows.push(r);
        }
    }
    Ok((rows, more, upto))
}

/// The messages around one, it among them, oldest first; whether older
/// ones are left.
fn around(conn: &Connection, cv: &str, start: i64, place: i64, n: usize) -> Result<(Vec<Row>, bool), String> {
    let older = n / 2;
    let (mut rows, more) = page_before(conn, cv, start, place, older)?;
    let newer = message::rows(
        conn,
        &format!(
            "SELECT {COLUMNS} FROM message WHERE conversation = ?1 AND place >= ?2 ORDER BY place LIMIT ?3"
        ),
        rusqlite::params![cv, place, i64::try_from(n - older).unwrap_or(i64::MAX)],
    )?;
    let mut size: usize = rows.iter().map(Row::size).sum();
    for r in newer {
        size += r.size();
        if size > MAX_ANSWER && !rows.is_empty() {
            break;
        }
        rows.push(r);
    }
    Ok((rows, more))
}

/// Reads what is asked, in one read of the file: the conversation as it is
/// now, which the reader must still be in.
fn read(
    conn: &Connection,
    cv: &str,
    reader: &str,
    r: &Roster,
    marks: Vec<(String, i64)>,
    ask: &Ask,
) -> Result<Option<Got>, String> {
    let tx = conn.unchecked_transaction().map_err(e)?;
    let Some(loaded) = store::load(&tx, cv)? else {
        return Ok(None);
    };
    if !View::of(&loaded, r, reader).member {
        return Ok(None);
    }
    let start = loaded.person(reader).and_then(|m| m.start).unwrap_or(0);
    let seq = held::counted(&tx, cv)?;
    let epoch = epoch_of(&tx)?;
    let expired = loaded.conv.expired_before;
    let from = start.max(expired);
    let reset = match ask {
        Ask::Since(n, ep) => {
            ep.as_deref().is_some_and(|x| x != epoch) || *n < expired || *n < start || *n > seq
        }
        _ => false,
    };
    let (rows, more, upto) = match ask {
        _ if reset => {
            let (rows, more) = page_before(&tx, cv, from, i64::MAX, PAGE)?;
            (rows, more, Some(seq))
        }
        Ask::First => {
            let (rows, more) = page_within(&tx, cv, from, i64::MAX, PAGE, FIRST_BYTES)?;
            (rows, more, None)
        }
        Ask::Newest(n) => {
            let (rows, more) = page_before(&tx, cv, from, i64::MAX, *n)?;
            (rows, more, None)
        }
        Ask::Before(b, n) => {
            let (rows, more) = page_before(&tx, cv, from, *b, *n)?;
            (rows, more, None)
        }
        Ask::Around(p, n) => {
            let (rows, more) = around(&tx, cv, from, *p, *n)?;
            (rows, more, None)
        }
        Ask::Since(n, _) => {
            let (rows, more, upto) = since(&tx, cv, from, *n, seq)?;
            (rows, more, Some(upto))
        }
    };
    let mut replies = BTreeMap::new();
    for p in rows.iter().filter_map(|r| r.reply_to) {
        if let std::collections::btree_map::Entry::Vacant(v) = replies.entry(p)
            && let Some(x) = message::at_place(&tx, cv, p)?
        {
            v.insert(x);
        }
    }
    let hidden = match (
        rows.iter().map(|r| r.place).min(),
        rows.iter().map(|r| r.place).max(),
    ) {
        (Some(a), Some(b)) => message::hidden_among(&tx, reader, cv, a, b)?
            .into_iter()
            .collect(),
        _ => BTreeSet::new(),
    };
    let newest = store::newest_at(&tx, cv)?;
    let pins = super::pins::of(&tx, cv)?;
    let names = super::gone::names(&tx, rows.iter().filter_map(|r| r.author_id.as_deref()))?;
    Ok(Some(Got {
        names,
        read: Read {
            loaded,
            seq,
            epoch,
            newest,
            pins,
            marks,
        },
        rows,
        replies,
        hidden,
        more,
        upto,
        reset,
    }))
}

/// Before a read off the writer: the file is opened and worked out against
/// the home's people, and the asker may read the conversation; the roster,
/// and the read marks the writer holds for it.
async fn settled(
    core: &Arc<Core>,
    a: &Asker,
    cv: &str,
) -> Result<(Arc<Roster>, Vec<(String, i64)>), ApiError> {
    let (a2, cv2) = (a.clone(), cv.to_owned());
    members::on_file(core, &a.home, Want::Make, move |on| {
        let Some(l) = store::load(&on.file.conn, &cv2)? else {
            return Ok(Err(ApiError::not_member()));
        };
        let v = View::of(&l, on.roster, &a2.person);
        if let Err(e) = may::may(&a2, &Act::Open, Some(&v)) {
            return Ok(Err(e));
        }
        Ok(Ok((on.roster.clone(), on.file.held.waiting_marks(&cv2))))
    })
    .await?
    .ok_or_else(ApiError::not_member)
}

/// Reads off the writer what is asked of a conversation.
async fn got(core: &Arc<Core>, a: &Asker, cv: &str, ask: Ask) -> Result<(Got, Arc<Roster>), ApiError> {
    let (r, marks) = settled(core, a, cv).await?;
    let (cv2, me, r2) = (cv.to_owned(), a.person.clone(), r.clone());
    let g = super::read::read(core, &a.home, move |conn| read(conn, &cv2, &me, &r2, marks, &ask))
        .await?
        .flatten()
        .ok_or_else(ApiError::not_member)?;
    let rows = g.rows.iter().chain(g.replies.values());
    let parts = rows
        .filter_map(|x| x.parts.as_ref())
        .chain(super::pins::parts(&g.read.pins));
    super::events::ready(core, &a.home, parts).await;
    Ok((g, r))
}

/// The writers of the messages who are no longer here (`ChatMessages.gone`):
/// removed, under the name the file kept, or without a sign-in.
fn gone(m: &crate::model::Model, home: &str, rows: &[Row], names: &BTreeMap<String, Json>) -> Vec<Json> {
    let mut seen = BTreeSet::new();
    rows.iter()
        .filter(|r| r.author_kind == store::PERSON)
        .filter_map(|r| r.author_id.as_deref())
        .filter(|id| seen.insert(id.to_owned()))
        .filter_map(|id| super::gone::writer(m, home, id, names))
        .take(MAX_SINCE)
        .collect()
}

/// A read as the API answers it (`ChatMessages`).
fn answer(core: &Core, a: &Asker, r: &Roster, g: &Got) -> Json {
    let m = lock(&core.model);
    let now = now_ms();
    let start = g.read.loaded.person(&a.person).and_then(|x| x.start).unwrap_or(0);
    let rd = Reader {
        m: &m,
        r,
        home: &a.home,
        person: &a.person,
        start,
        now,
    };
    let messages: Vec<Json> = g
        .rows
        .iter()
        .map(|x| {
            let reply = x.reply_to.and_then(|p| g.replies.get(&p));
            message::view(&rd, x, reply, g.hidden.contains(&x.place))
        })
        .collect();
    let mut v = json!({
        "epoch": g.read.epoch,
        "conversation": header::header(&m, &a.home, r, &a.person, &g.read, now),
        "messages": messages,
        "more": g.more,
        "expired_before": g.read.loaded.conv.expired_before,
    });
    if let Some(u) = g.upto {
        v["upto"] = json!(u);
    }
    let gone = gone(&m, &a.home, &g.rows, &g.names);
    if !gone.is_empty() {
        v["gone"] = json!(gone);
    }
    if g.reset {
        v["reset"] = json!(true);
    }
    v
}

fn epoch_ok(s: &str) -> bool {
    (8..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `GET /chat/conversations/{cv}/messages`.
pub async fn page(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Query(q): Query<Page>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Open)?;
    let cv = cv_id(&cv)?;
    let n = q.limit.unwrap_or(PAGE);
    if !(1..=MAX_PAGE).contains(&n) {
        return Err(ApiError::invalid("/limit", "1 to 100"));
    }
    if let Some(ep) = &q.epoch
        && !epoch_ok(ep)
    {
        return Err(ApiError::invalid("/epoch", "an epoch"));
    }
    let ask = match (q.since, q.before, q.around.as_deref()) {
        (Some(s), None, None) if s >= 0 => Ask::Since(s, q.epoch.clone()),
        (None, Some(b), None) if b >= 0 => Ask::Before(b, n),
        (None, None, Some(m)) => {
            let place = super::ids::place_of(m).ok_or_else(|| ApiError::not_found("message"))?;
            Ask::Around(place, n)
        }
        (None, None, None) => Ask::Newest(n),
        _ => {
            return Err(ApiError::invalid(
                "",
                "one of since, before and around, each a number or a message",
            ));
        }
    };
    if let Some(id) = q.around.as_deref() {
        // The message itself must be one the asker may read.
        one_row(&core, &a, &cv, id).await?;
    }
    let (g, r) = got(&core, &a, &cv, ask).await?;
    ok(answer(&core, &a, &r, &g))
}

/// A state of a conversation's topic as the event connection sends it,
/// written straight into its frame.
#[derive(Debug, Clone)]
pub struct Live {
    /// `{"type": "state", "topic": "chat:<cv>", "data": ChatMessages}`.
    pub frame: String,
    /// The highest number it covers: the client's last from then.
    pub last: i64,
    pub epoch: String,
    /// Its people now.
    pub people: usize,
}

/// The state of `chat:<cv>` read from the disk (E8): its first state, the
/// newest [`PAGE`] messages within [`FIRST_BYTES`], or what changed after
/// `since` (`reset` for a number or an `epoch` that cannot be caught up),
/// as `GET .../messages` answers them.
pub async fn live_state(
    core: &Arc<Core>,
    a: &Asker,
    cv: &str,
    since: Option<i64>,
    epoch: Option<String>,
) -> Result<Live, ApiError> {
    may::before(a, &Act::Open)?;
    let cv = cv_id(cv)?;
    let ask = match since {
        Some(n) if n >= 0 => Ask::Since(n, epoch),
        _ => Ask::First,
    };
    let (g, r) = got(core, a, &cv, ask).await?;
    let data = answer(core, a, &r, &g);
    Ok(Live {
        frame: format!(r#"{{"type":"state","topic":"chat:{cv}","data":{data}}}"#),
        last: g.upto.unwrap_or(g.read.seq),
        epoch: g.read.epoch.clone(),
        people: g.read.loaded.people().count(),
    })
}

/// One message the asker may read, with what it replies to, read off the
/// writer: none from before their start.
async fn one_row(
    core: &Arc<Core>,
    a: &Asker,
    cv: &str,
    id: &str,
) -> Result<(Row, Option<Row>, bool, Read, Arc<Roster>), ApiError> {
    if super::ids::place_of(id).is_none() {
        return Err(ApiError::not_found("message"));
    }
    let (r, marks) = settled(core, a, cv).await?;
    let (cv2, me, id2, r2) = (cv.to_owned(), a.person.clone(), id.to_owned(), r.clone());
    let got = super::read::read(core, &a.home, move |conn| -> Result<Option<_>, String> {
        let tx = conn.unchecked_transaction().map_err(e)?;
        let Some(loaded) = store::load(&tx, &cv2)? else {
            return Ok(None);
        };
        if !View::of(&loaded, &r2, &me).member {
            return Ok(None);
        }
        let start = loaded.person(&me).and_then(|m| m.start).unwrap_or(0);
        let row = message::by_id(&tx, &cv2, &id2)?.filter(|x| x.place >= start);
        let Some(row) = row else {
            return Ok(Some(Err(())));
        };
        let reply = match row.reply_to {
            Some(p) => message::at_place(&tx, &cv2, p)?,
            None => None,
        };
        let hidden = message::hidden_for(&tx, &me, &cv2, row.place)?;
        let read = Read {
            seq: held::counted(&tx, &cv2)?,
            epoch: epoch_of(&tx)?,
            newest: None,
            pins: Vec::new(),
            marks,
            loaded,
        };
        Ok(Some(Ok((row, reply, hidden, read))))
    })
    .await?
    .flatten()
    .ok_or_else(ApiError::not_member)?
    .map_err(|()| ApiError::not_found("message"))?;
    let (row, reply, hidden, read) = got;
    Ok((row, reply, hidden, read, r))
}

/// One message as an answer shows it: its conversation and the file's
/// epoch, what it replies to, and whether the reader hid it.
pub struct One<'a> {
    pub loaded: &'a store::Loaded,
    pub epoch: &'a str,
    pub row: &'a Row,
    pub reply: Option<&'a Row>,
    pub hidden: bool,
}

/// A message answered with the file's epoch (`ChatMessageAnswer`).
pub async fn one_answer(core: &Arc<Core>, a: &Asker, r: &Roster, o: One<'_>) -> Json {
    let parts = [Some(o.row), o.reply]
        .into_iter()
        .flatten()
        .filter_map(|x| x.parts.as_ref());
    super::events::ready(core, &a.home, parts).await;
    let m = lock(&core.model);
    let start = o.loaded.person(&a.person).and_then(|x| x.start).unwrap_or(0);
    let rd = Reader {
        m: &m,
        r,
        home: &a.home,
        person: &a.person,
        start,
        now: now_ms(),
    };
    json!({ "epoch": o.epoch, "message": message::view(&rd, o.row, o.reply, o.hidden) })
}

/// `GET /chat/conversations/{cv}/messages/{m}`.
pub async fn one(State(core): St, Auth(p): Auth, Path((cv, m)): Path<(String, String)>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Open)?;
    let cv = cv_id(&cv)?;
    let (row, reply, hidden, read, r) = one_row(&core, &a, &cv, &m).await?;
    let o = One {
        loaded: &read.loaded,
        epoch: &read.epoch,
        row: &row,
        reply: reply.as_ref(),
        hidden,
    };
    ok(one_answer(&core, &a, &r, o).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn what_changed_is_picked_by_size_first_and_only_the_rows_answered_are_read() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        let overhead = json!([{ "kind": "text", "text": "" }]).to_string().len();
        let text = "a".repeat(super::super::body::MAX_STORED - overhead);
        let parts = json!([{ "kind": "text", "text": text }]).to_string();
        for place in 1..=40i64 {
            c.execute(
                "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts, reactions)
                 VALUES ('cv_a', ?1, ?2, ?1, ?1, ?1, 'text', 'person', 'u_amy', ?3, ?4)",
                params![place, format!("m_aaaaaaaa{place}"), parts, (place % 3 == 0).then_some("[{\"emoji\":\"👍\"}]")],
            )
            .unwrap();
        }
        // The size picked is the size as answered.
        let all = picks(
            &c,
            &format!("SELECT place, rev, {SIZE_SQL} FROM message WHERE conversation = 'cv_a' ORDER BY place"),
            [],
        )
        .unwrap();
        for p in &all {
            let r = message::at_place(&c, "cv_a", p.place).unwrap().unwrap();
            assert_eq!(p.size, r.size(), "place {}", p.place);
        }
        let (rows, more, upto) = since(&c, "cv_a", 0, 0, 40).unwrap();
        let size: usize = rows.iter().map(Row::size).sum();
        assert!(size <= MAX_ANSWER, "{size}");
        assert!(more);
        assert_eq!(rows.len(), MAX_ANSWER / all[0].size, "as many as fit");
        assert_eq!(upto, rows.last().unwrap().rev);
        // The next part goes on from there, to the end.
        let (next, _, _) = since(&c, "cv_a", 0, upto, 40).unwrap();
        assert_eq!(next.first().map(|r| r.place), Some(upto + 1));
        // A change of an old message comes by its rev.
        c.execute("UPDATE message SET rev = 41 WHERE place = 2", [])
            .unwrap();
        let (rows, more, upto) = since(&c, "cv_a", 0, 40, 41).unwrap();
        assert_eq!(
            (rows.iter().map(|r| r.place).collect::<Vec<_>>(), more, upto),
            (vec![2], false, 41)
        );
    }
    #[test]
    fn a_change_a_member_may_not_see_is_its_bare_number() {
        let c = |place, only: Option<&str>| Changed {
            conversation: "cv_a".into(),
            seq: 600,
            place,
            only: only.map(str::to_owned),
        };
        // A member who joined at 500: an edit of a message before it.
        assert!(bare_for(&c(420, None), "u_bob", 500));
        assert!(!bare_for(&c(520, None), "u_bob", 500));
        // Another person's "Remove for me".
        assert!(bare_for(&c(520, Some("u_amy")), "u_bob", 500));
        assert!(!bare_for(&c(520, Some("u_bob")), "u_bob", 500));
        assert_eq!(
            bare("k3m9q2rt7a4x", 600),
            json!({ "epoch": "k3m9q2rt7a4x", "seq": 600 })
        );
    }
}
