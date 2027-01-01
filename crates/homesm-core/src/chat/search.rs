//! Search (docs/contracts/api.md, "Chat kept in HomeSM", "Search"):
//! `GET /chat/search?q=` looks for a word or the start of one,
//! after the fold ([`super::fold`]), in the conversations the asker is in,
//! newest first, [`PAGE`] results a page. It reads the conversations
//! directly, on a connection that only reads, and stops at
//! [`MAX_MESSAGES`], [`MAX_TEXT`] or [`MAX_TIME_MS`], whichever comes first,
//! saying how far back it looked. One search runs at a time in the
//! installation.
//!
//! Newest first is by the time each message was stored, then by
//! conversation and place, so that a page goes on where the last ended
//! (`before` with `conversation`).

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::Instant;

use axum::extract::{Query, State};
use homesm_base::time::{format_rfc3339, now_ms};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Limit, R, St, ok};
use crate::core::lock;

use super::conversations::cv_id;
use super::fold::{finds, fold};
use super::may::{self, Act, Asker, View};
use super::members::{self, Want};
use super::message::{self, Reader, Row};
use super::route::{Route, route};
use super::store;
use super::things::Thing;

/// Results in a page.
pub const PAGE: usize = 50;
/// Messages one search reads at most.
pub const MAX_MESSAGES: usize = 20_000;
/// Bytes of words one search reads at most.
pub const MAX_TEXT: usize = 8 * 1024 * 1024;
/// Time one search takes at most, ms. Measured as the time it runs on its
/// thread, which is never less than the processor time it takes.
pub const MAX_TIME_MS: u128 = 50;
/// Keys read from a conversation at once: what a cursor holds of it.
const CHUNK: i64 = 32;
/// What one search holds at once, in bytes: its page of [`PAGE`]
/// messages of at most 16 KiB each as stored (800 KiB), the keys of its
/// cursors ([`KEY_BYTES`] each, [`CHUNK`] for each of a home's 200
/// conversations: 200 KiB) and the one message it is reading. A cursor
/// holds only keys; a message's parts are read when its turn comes and
/// dropped unless it is found.
pub const MAX_HELD: usize = 1024 * 1024 + 64 * 1024;
/// What a key a cursor holds takes, in bytes: its place, its time and
/// whether it is a message to read.
pub const KEY_BYTES: usize = 24;
/// The characters of what is looked for.
pub const MAX_Q: usize = 100;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[route!(Get, "/chat/search", search)];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Q {
    q: String,
    #[serde(default)]
    conversation: Option<String>,
    #[serde(default)]
    before: Option<i64>,
}

/// Where a page goes on: older than this message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct After {
    pub cv: String,
    pub place: i64,
}

/// One conversation as a search reads it.
#[derive(Debug, Clone)]
pub struct Conv {
    pub id: String,
    pub start: i64,
}

/// What a search found.
#[derive(Debug, Default)]
pub struct Found {
    pub rows: Vec<Row>,
    pub more: bool,
    /// The time of the oldest message it read, when a limit stopped it.
    pub reached: Option<i64>,
    /// The most it held at once, in bytes, as [`MAX_HELD`] counts it.
    pub held: usize,
    /// The names the file keeps of the results' writers who were removed
    /// from the home (`gone::names`), by id: at most a page's writers.
    pub names: BTreeMap<String, Json>,
}

/// One message as a cursor holds it: its key, not its words.
#[derive(Debug, Clone, Copy)]
struct Key1 {
    place: i64,
    at: i64,
    /// A message with words to compare: not a line of the conversation,
    /// not removed.
    words: bool,
}

/// The limits of one search, as arguments so that tests set them.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub messages: usize,
    pub text: usize,
    pub time_ms: u128,
}

pub const LIMITS: Limits = Limits {
    messages: MAX_MESSAGES,
    text: MAX_TEXT,
    time_ms: MAX_TIME_MS,
};

/// The order of a message among all the asker's: newest first.
type Key = (i64, String, i64);

/// One conversation's cursor: the keys read of it and not yet taken.
struct Cursor {
    conv: Conv,
    /// Keys read, newest first.
    rows: std::collections::VecDeque<Key1>,
    /// The next read is of places below this.
    below: i64,
    /// Only messages stored at or before this (or before, `strict`).
    at_most: Option<(i64, bool)>,
    hidden: BTreeSet<i64>,
    done: bool,
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

impl Cursor {
    /// Reads the next keys when it holds none; how many it read.
    fn fill(&mut self, conn: &Connection) -> Result<usize, String> {
        if self.done || !self.rows.is_empty() {
            return Ok(0);
        }
        let (at, strict) = self.at_most.unwrap_or((i64::MAX, false));
        let mut st = conn
            .prepare_cached(
                "SELECT place, at, kind <> 'system' AND removed IS NULL FROM message
                 WHERE conversation = ?1 AND place < ?2 AND place >= ?3
                   AND (at < ?4 OR (at = ?4 AND ?5 = 0))
                 ORDER BY place DESC LIMIT ?6",
            )
            .map_err(e)?;
        let rows = st
            .query_map(
                rusqlite::params![
                    self.conv.id,
                    self.below,
                    self.conv.start,
                    at,
                    i64::from(strict),
                    CHUNK
                ],
                |r| {
                    Ok(Key1 {
                        place: r.get(0)?,
                        at: r.get(1)?,
                        words: r.get(2)?,
                    })
                },
            )
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        if (rows.len() as i64) < CHUNK {
            self.done = true;
        }
        if let Some(last) = rows.last() {
            self.below = last.place;
        }
        let n = rows.len();
        self.rows.extend(rows);
        Ok(n)
    }
    fn key(&self) -> Option<Key> {
        self.rows.front().map(|r| (r.at, self.conv.id.clone(), r.place))
    }
}

/// The words of a message a search compares: its text, its links, the names
/// it mentions as the asker reads them and those of the home's things it
/// links that the asker sees.
fn text_of(r: &Row, names: &BTreeMap<String, String>, things: &Things<'_>) -> String {
    let mut out = String::new();
    for p in r
        .parts
        .as_ref()
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let s = |k: &str| p.get(k).and_then(Json::as_str).unwrap_or_default();
        match s("kind") {
            "text" => out.push_str(s("text")),
            "link" => {
                out.push(' ');
                out.push_str(s("url"));
                out.push(' ');
            }
            "person" | "group" => {
                if let Some(n) = names.get(if s("kind") == "person" {
                    s("person")
                } else {
                    s("group")
                }) {
                    out.push(' ');
                    out.push_str(n);
                    out.push(' ');
                }
            }
            "home" => out.push_str(" Home "),
            super::things::REF => {
                if let Some(n) = Thing::of(p).and_then(|t| things(&t)) {
                    out.push(' ');
                    out.push_str(&n);
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out
}

/// The name of a thing of the home a message links, where the asker sees it.
pub type Things<'a> = dyn Fn(&Thing) -> Option<String> + 'a;

/// Searches the conversations for `q`, folded, newest first, from after
/// `after`: at most [`PAGE`] results, within `limits`.
#[allow(clippy::too_many_arguments)]
pub fn find(
    conn: &Connection,
    person: &str,
    convs: &[Conv],
    q: &str,
    after: Option<&After>,
    names: &BTreeMap<String, String>,
    things: &Things<'_>,
    limits: Limits,
) -> Result<Found, String> {
    let started = Instant::now();
    let tx = conn.unchecked_transaction().map_err(e)?;
    // Only a place the asker may read anchors a page: in one of the
    // conversations searched, at or after their start there. The request
    // refuses any other (`search`); here it is not read either.
    let after = after.filter(|a| convs.iter().any(|c| c.id == a.cv && a.place >= c.start));
    let anchor_at = match after {
        Some(a) => message::at_place(&tx, &a.cv, a.place)?.map(|r| r.at),
        None => None,
    };
    let mut cursors = Vec::with_capacity(convs.len());
    for c in convs {
        let (below, at_most) = match (after, anchor_at) {
            (Some(a), Some(_)) if a.cv == c.id => (a.place, None),
            (Some(a), Some(at)) => (i64::MAX, Some((at, c.id > a.cv))),
            // Its message went: from that place down in its conversation.
            (Some(a), None) if a.cv == c.id => (a.place, None),
            _ => (i64::MAX, None),
        };
        let hidden = {
            let mut st = tx
                .prepare_cached("SELECT place FROM hidden WHERE person = ?1 AND conversation = ?2")
                .map_err(e)?;
            let rows = st
                .query_map(rusqlite::params![person, c.id], |r| r.get::<_, i64>(0))
                .map_err(e)?;
            rows.collect::<rusqlite::Result<BTreeSet<_>>>().map_err(e)?
        };
        cursors.push(Cursor {
            conv: c.clone(),
            rows: Default::default(),
            below,
            at_most,
            hidden,
            done: false,
        });
    }
    let mut heap: BinaryHeap<(Key, usize)> = BinaryHeap::new();
    // What it holds: the keys of its cursors, the parts of what it found,
    // and the message it reads now.
    let mut keys = 0usize;
    for (i, c) in cursors.iter_mut().enumerate() {
        keys += c.fill(&tx)?;
        if let Some(k) = c.key() {
            heap.push((k, i));
        }
    }
    let mut found = Found::default();
    let (mut read, mut text) = (0usize, 0usize);
    let mut limited = false;
    let mut kept = 0usize;
    while let Some((k, i)) = heap.pop() {
        // A page is full, or what it holds would pass its bound with one
        // more message of the largest size: the rest on the next page.
        if found.rows.len() >= PAGE || kept + keys * KEY_BYTES + super::body::MAX_STORED > MAX_HELD {
            heap.push((k, i));
            break;
        }
        if read >= limits.messages || text >= limits.text || started.elapsed().as_millis() >= limits.time_ms {
            heap.push((k, i));
            limited = true;
            break;
        }
        let c = &mut cursors[i];
        let Some(key) = c.rows.pop_front() else { continue };
        keys -= 1;
        read += 1;
        found.reached = Some(key.at);
        if key.words
            && !c.hidden.contains(&key.place)
            && let Some(r) = message::at_place(&tx, &c.conv.id, key.place)?
        {
            let t = text_of(&r, names, things);
            text += t.len();
            let size = r.parts.as_ref().map_or(0, |p| p.to_string().len());
            found.held = found.held.max(kept + size + (keys + 1) * KEY_BYTES);
            if finds(&fold(&t), q) {
                kept += size;
                found.rows.push(r);
            }
        }
        keys += c.fill(&tx)?;
        if let Some(k) = c.key() {
            heap.push((k, i));
        }
        found.held = found.held.max(kept + keys * KEY_BYTES);
    }
    found.more = !heap.is_empty();
    // How far back it looked is said only when a limit stopped it.
    if !limited {
        found.reached = None;
    }
    found.names = super::gone::names(&tx, found.rows.iter().filter_map(writer))?;
    Ok(found)
}

async fn search(State(core): St, Auth(p): Auth, Query(q): Query<Q>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Open)?;
    let n = q.q.chars().count();
    let folded = fold(&q.q);
    if n == 0 || n > MAX_Q || folded.is_empty() {
        return Err(ApiError::invalid("/q", "1 to 100 characters"));
    }
    let after = match (q.conversation.as_deref(), q.before) {
        (Some(cv), Some(place)) if place >= 0 => Some(After {
            cv: cv_id(cv)?,
            place,
        }),
        (None, None) => None,
        _ => {
            return Err(ApiError::invalid(
                "/before",
                "before with the conversation of the last result",
            ));
        }
    };
    let Ok(_one) = core.chat_readers.search() else {
        let mut e = ApiError::limit_reached(Limit::ChatSearch, "one search at a time: try again");
        e.retry_after_s = Some(1);
        return Err(e);
    };
    let a2 = a.clone();
    let (convs, r, epoch, pictured) = members::on_file(&core, &p.home, Want::Make, move |on| {
        let mut out = Vec::new();
        for cv in store::of_person(&on.file.conn, &a2.person)?
            .into_iter()
            .take(super::conversations::MAX_CONVERSATIONS)
        {
            if let Some(l) = store::load(&on.file.conn, &cv)?
                && may::may(&a2, &Act::Open, Some(&View::of(&l, on.roster, &a2.person))).is_ok()
            {
                let start = l.person(&a2.person).and_then(|x| x.start).unwrap_or(0);
                out.push(Conv { id: cv, start });
            }
        }
        let pictured = store::pictured_to(&on.file.conn, &a2.person)?;
        Ok(Ok((out, on.roster.clone(), on.file.epoch.clone(), pictured)))
    })
    .await?
    .ok_or_else(ApiError::chat_off)?;
    // A page goes on only from a conversation the asker is in, as every
    // request for one answers (`not_member`, whether it is there or not),
    // and from a place they may read: one before their start is answered as
    // a message from before it is.
    if let Some(x) = &after {
        match convs.iter().find(|c| c.id == x.cv) {
            None => return Err(ApiError::not_member()),
            Some(c) if x.place < c.start => return Err(ApiError::not_found("message")),
            Some(_) => {}
        }
    }
    let names: BTreeMap<String, String> = {
        let m = lock(&core.model);
        let mut x: BTreeMap<String, String> = r
            .people
            .keys()
            .chain(r.without.iter())
            .filter_map(|id| m.people.get(id).map(|p| (id.clone(), p.name.clone())))
            .collect();
        // A group by the name its mention shows the asker: a ready-made one
        // nobody renamed by its preset in their language.
        for g in r.groups.keys().filter(|g| may::sees(&r, &a.person, g)) {
            if let Some(n) = super::words::group_name(&m, &a.person, g) {
                x.insert(g.clone(), n);
            }
        }
        x
    };
    let (me, convs2) = (a.person.clone(), convs.clone());
    let (core2, home2) = (core.clone(), p.home.clone());
    let found = super::read::read(&core, &p.home, move |conn| {
        // Asked only for a message that links a thing: a few of them.
        let things = |t: &Thing| {
            if let Thing::Event(_) = t {
                let one = BTreeSet::from([t.clone()]);
                tokio::runtime::Handle::current().block_on(super::events::ready_for(&core2, &home2, &one));
            }
            super::things::seen(&lock(&core2.model), &home2, &me, t).map(|n| n.name)
        };
        find(
            conn,
            &me,
            &convs2,
            &folded,
            after.as_ref(),
            &names,
            &things,
            LIMITS,
        )
    })
    .await?
    .unwrap_or_default();
    super::events::ready(&core, &p.home, found.rows.iter().filter_map(|x| x.parts.as_ref())).await;
    let m = lock(&core.model);
    let now = now_ms();
    let starts: BTreeMap<&str, i64> = convs.iter().map(|c| (c.id.as_str(), c.start)).collect();
    let results: Vec<Json> = found
        .rows
        .iter()
        .map(|row| {
            let rd = Reader {
                m: &m,
                r: &r,
                home: &a.home,
                person: &a.person,
                start: starts.get(row.conversation.as_str()).copied().unwrap_or(0),
                now,
            };
            let mut v = message::view(&rd, row, None, false);
            v["conversation"] = json!(row.conversation);
            v
        })
        .collect();
    let people = writers(&m, &a.home, &a.person, &found, &pictured);
    let mut v = json!({ "epoch": epoch, "results": results, "more": found.more, "people": people });
    if let Some(t) = found.reached {
        v["reached"] = json!(format_rfc3339(t));
    }
    ok(v)
}

/// The person who wrote a message, when a person did.
fn writer(r: &Row) -> Option<&str> {
    (r.author_kind == store::PERSON)
        .then_some(r.author_id.as_deref())
        .flatten()
}

/// The writers of what a search found (`ChatSearch.people`), each once, in
/// the order of the results: by their names as they are now, and one who is
/// no longer here with `gone` and the name their messages stay under. At
/// most a page's [`PAGE`]. A picture's version only where its route serves
/// it to the reader; `pictured` is `store::pictured_to`.
pub fn writers(
    m: &crate::model::Model,
    home: &str,
    reader: &str,
    found: &Found,
    pictured: &BTreeSet<String>,
) -> Vec<Json> {
    let shows = |id: &str| pictured.contains(id);
    let pics = super::header::Pictures::of(m, home, reader, &shows);
    let mut seen = BTreeSet::new();
    found
        .rows
        .iter()
        .filter_map(writer)
        .filter(|id| seen.insert(*id))
        .take(PAGE)
        .map(|id| {
            super::gone::writer(m, home, id, &found.names)
                .unwrap_or_else(|| super::header::person(m, &pics, id))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    /// A file of `convs` conversations of `n` messages each, every one of
    /// the largest size as stored, `every`th holding the word looked for.
    fn file(convs: usize, n: i64, every: i64) -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        let overhead = json!([{ "kind": "text", "text": "" }]).to_string().len();
        for cv in 0..convs {
            for place in 1..=n {
                let word = if place % every == 0 { "milk " } else { "tea " };
                let mut t = word.to_owned();
                t.push_str(&"a".repeat(super::super::body::MAX_STORED - overhead - word.len()));
                let parts = json!([{ "kind": "text", "text": t }]).to_string();
                assert_eq!(parts.len(), super::super::body::MAX_STORED);
                c.execute(
                    "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, author_id, parts)
                     VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'person', 'u_amy', ?5)",
                    params![format!("cv_{cv}"), place, format!("m_aaaaaaaa{place}"), place * 1_000, parts],
                )
                .unwrap();
            }
        }
        c
    }

    /// The limits without the time: a test build compares slower than the
    /// hub's.
    fn no_clock() -> Limits {
        Limits {
            time_ms: u128::MAX,
            ..LIMITS
        }
    }

    fn convs(n: usize) -> Vec<Conv> {
        (0..n)
            .map(|i| Conv {
                id: format!("cv_{i}"),
                start: 0,
            })
            .collect()
    }

    #[test]
    fn a_search_holds_keys_and_its_page_within_its_bound_with_messages_of_the_largest_size() {
        let c = file(12, 60, 1);
        let f = find(
            &c,
            "u_amy",
            &convs(12),
            "milk",
            None,
            &BTreeMap::new(),
            &|_| None,
            no_clock(),
        )
        .unwrap();
        assert_eq!((f.rows.len(), f.more), (PAGE, true));
        assert!(f.held <= MAX_HELD, "held {} of {MAX_HELD}", f.held);
        assert!(
            f.held >= PAGE * super::super::body::MAX_STORED,
            "its page is what it holds most of: {}",
            f.held
        );
        // Newest first, across the conversations.
        assert!(f.rows.windows(2).all(|w| w[0].at >= w[1].at));
    }

    #[test]
    fn an_anchor_outside_the_conversations_searched_or_before_a_start_is_not_read() {
        let c = file(2, 60, 1);
        let places = |convs: &[Conv], after: Option<&After>| -> Vec<(String, i64)> {
            find(
                &c,
                "u_amy",
                convs,
                "milk",
                after,
                &BTreeMap::new(),
                &|_| None,
                no_clock(),
            )
            .unwrap()
            .rows
            .iter()
            .map(|r| (r.conversation.clone(), r.place))
            .collect()
        };
        let one = convs(1);
        let alone = places(&one, None);
        assert_eq!(alone.len(), PAGE);
        // A conversation the asker is not in: its message's time cuts none.
        let elsewhere = After {
            cv: "cv_1".into(),
            place: 30,
        };
        assert_eq!(places(&one, Some(&elsewhere)), alone);
        // A place before the asker's start in theirs: its time cuts none
        // of the others either.
        let mut both = convs(2);
        both[1].start = 40;
        let before_start = After {
            cv: "cv_1".into(),
            place: 30,
        };
        assert_eq!(places(&both, Some(&before_start)), places(&both, None));
    }

    #[test]
    fn a_search_that_finds_little_holds_little_and_stops_at_its_limits() {
        let c = file(12, 60, 1_000);
        let f = find(
            &c,
            "u_amy",
            &convs(12),
            "milk",
            None,
            &BTreeMap::new(),
            &|_| None,
            no_clock(),
        )
        .unwrap();
        assert!(f.rows.is_empty());
        // 8 MB of text compared: 512 messages of 16 KiB, not all 720.
        assert!(f.more && f.reached.is_some(), "{f:?}");
        assert!(
            f.held <= 12 * CHUNK as usize * KEY_BYTES + super::super::body::MAX_STORED,
            "only keys and the one message it reads: {}",
            f.held
        );
    }
}
