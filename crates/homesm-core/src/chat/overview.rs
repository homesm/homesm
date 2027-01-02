//! A person's overview of their conversations (docs/contracts/api.md,
//! "Chat kept in HomeSM", "Live" and "Read marks, writing marks, counts"):
//! each conversation with its faces, its last message's first
//! line cut to 100 characters, unread and mentions, its alert setting and
//! its newest number. One function, [`summaries`], answers
//! `GET /chat/conversations` and is the state of the topic `chats`.
//!
//! Unread is the number of messages after the person's mark, written by
//! others or by the home, not removed, not hidden, not the conversation's
//! own lines, nor written at a wall panel as the person, counted up
//! to [`MAX_COUNT`]; mentions are counted apart, from their own table.
//! Counts are kept with the open file ([`super::kept`]) for each person
//! whose connection holds the overview or the badge, and moved by each
//! change the writer's steps tell (`live::emit`): a new message, an edit,
//! a removal, "Remove for me" and its taking back, a read mark moved
//! forward, someone out of a conversation. They are counted from the file
//! ([`unread`], [`mentions`]) when it opens, or when a mark moves back;
//! and for one person's one conversation where what is kept cannot tell,
//! as `kept.rs` names. A new message is never counted again from the file.

use std::sync::Arc;

use homesm_base::time::{format_rfc3339, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::model::Model;

use super::body;
use super::conversations::MAX_CONVERSATIONS;
use super::header::{self, Read};
use super::may::{self, Act, Asker};
use super::members::{self, Want};
use super::message::{self, COLUMNS, Row};
use super::roster::Roster;
use super::store::{self, FAMILY};

/// Unread and mentions are counted up to this, shown as "99+".
pub const MAX_COUNT: u32 = 100;

/// What a summary shows of a conversation's messages for one person.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Its last message the person may see, shared by the summaries of a
    /// step that show it.
    pub last: Option<Arc<Row>>,
    pub counts: Counts,
}

/// A person's counts of one conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub unread: u32,
    pub mentions: u32,
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

fn count(n: i64) -> u32 {
    u32::try_from(n.clamp(0, i64::from(MAX_COUNT))).unwrap_or(MAX_COUNT)
}

/// A person's unread in a conversation after their mark, counted up to
/// [`MAX_COUNT`]. A message written at a wall panel as the person chosen
/// under "Who is writing?" (`via.as`) is theirs, as it shows them as its
/// writer.
pub fn unread(conn: &Connection, cv: &str, person: &str, mark: i64, start: i64) -> Result<u32, String> {
    let n: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM (SELECT 1 FROM message m
               WHERE m.conversation = ?1 AND m.place > ?3 AND m.place >= ?4
                 AND m.kind <> 'system' AND m.removed IS NULL
                 AND (m.author_kind <> 'person' OR m.author_id IS NOT ?2)
                 AND (m.via IS NULL OR json_extract(m.via, '$.as') IS NOT ?2)
                 AND NOT EXISTS (SELECT 1 FROM hidden h
                     WHERE h.person = ?2 AND h.conversation = ?1 AND h.place = m.place)
               LIMIT 100)",
        )
        .map_err(e)?
        .query_row(params![cv, person, mark, start], |r| r.get(0))
        .map_err(e)?;
    Ok(count(n))
}

/// A person's mentions in a conversation after their mark, from the table
/// of mentions, counted up to [`MAX_COUNT`].
pub fn mentions(conn: &Connection, cv: &str, person: &str, mark: i64) -> Result<u32, String> {
    let n: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM (SELECT 1 FROM mention
               WHERE person = ?1 AND conversation = ?2 AND place > ?3 LIMIT 100)",
        )
        .map_err(e)?
        .query_row(params![person, cv, mark], |r| r.get(0))
        .map_err(e)?;
    Ok(count(n))
}

/// The last message of a conversation a person may see: from their start
/// on, not a line of the conversation, not one they removed for themselves.
pub fn last(conn: &Connection, cv: &str, person: &str, start: i64) -> Result<Option<Row>, String> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM message m WHERE m.conversation = ?1 AND m.place >= ?3 AND m.kind <> 'system'
           AND NOT EXISTS (SELECT 1 FROM hidden h
               WHERE h.person = ?2 AND h.conversation = ?1 AND h.place = m.place)
         ORDER BY m.place DESC LIMIT 1"
    ))
    .map_err(e)?
    .query_row(params![cv, person, start], message::row)
    .optional()
    .map_err(e)
}

/// The facts of one conversation for a person who is in it.
pub fn facts(conn: &Connection, x: &Read, person: &str) -> Result<Facts, String> {
    let cv = &x.loaded.conv.id;
    let Some(row) = x.loaded.person(person).filter(|m| m.is_in()) else {
        return Ok(Facts::default());
    };
    let start = row.start.unwrap_or(0);
    let mark = header::mark_of(x, row);
    Ok(Facts {
        last: last(conn, cv, person, start)?.map(Arc::new),
        counts: Counts {
            unread: unread(conn, cv, person, mark, start)?,
            mentions: mentions(conn, cv, person, mark)?,
        },
    })
}

/// Puts a conversation's facts into its summary.
pub fn fill(m: &Model, r: &Roster, home: &str, reader: &str, v: &mut Json, f: &Facts) {
    if let Some(l) = &f.last {
        let mut a = json!({ "kind": l.author_kind });
        if let Some(id) = &l.author_id {
            a["id"] = json!(id);
        }
        let line = match (&l.removed, &l.parts) {
            (None, Some(p)) => body::first_line(m, r, home, reader, p),
            _ => String::new(),
        };
        v["last"] = json!({ "at": format_rfc3339(l.at), "author": a, "line": line });
    }
    v["unread"] = json!(f.counts.unread);
    v["mentions"] = json!(f.counts.mentions);
}

/// The asker's conversations as their overview sums them up
/// (`ChatSummary`): Family first, then by their last message; while chat is
/// off, their ids, kinds, names and epochs only.
pub async fn summaries(core: &Arc<Core>, a: &Asker) -> Result<Vec<Json>, ApiError> {
    may::may(a, &Act::List, None)?;
    let read = move |on: bool| {
        let me = a.person.clone();
        let want = if on { Want::Make } else { Want::Existing };
        members::on_file(core, &a.home, want, move |mut on_| {
            let list = collect(&mut on_, &me, on, false)?;
            Ok(Ok((list, on_.roster.clone())))
        })
    };
    let mut on = a.on;
    let got = match read(on).await {
        // Turned off as the writer had it: the names while it is off.
        Err(e) if on && e.code == "chat_off" => {
            on = false;
            read(false).await?
        }
        r => r?,
    };
    let Some((mut list, r)) = got else {
        return Ok(Vec::new());
    };
    super::events::ready(core, &a.home, lines(&list)).await;
    let m = lock(&core.model);
    Ok(render(&m, &r, &a.home, &a.person, &mut list, on, now_ms()))
}

/// What the last messages hold, whose first lines an overview shows.
pub fn lines(list: &[(Read, Option<Facts>)]) -> impl Iterator<Item = &Json> {
    list.iter()
        .filter_map(|(_, f)| f.as_ref()?.last.as_ref()?.parts.as_ref())
}

/// On the writer: each conversation a person is in, read with its facts
/// for them while chat is `on`: from their counts kept with the open file
/// when it keeps them ([`super::kept`]), else counted from the file, and
/// then kept when `keep` (a connection holds their overview or badge).
pub fn collect(
    on_: &mut members::On<'_>,
    me: &str,
    on: bool,
    keep: bool,
) -> Result<Vec<(Read, Option<Facts>)>, String> {
    let mut out = Vec::new();
    let mut kept = on_.file.held.kept.of(me).cloned();
    let had = kept.is_some();
    let mut all = std::collections::BTreeMap::new();
    for cv in store::of_person(&on_.file.conn, me)?
        .into_iter()
        .take(MAX_CONVERSATIONS)
    {
        if let Some(l) = store::load(&on_.file.conn, &cv)? {
            let x = super::conversations::read(on_, l)?;
            let f = if on {
                let c = match kept.as_mut().and_then(|k| k.remove(&cv)) {
                    Some(c) => Some(c),
                    None => super::kept::count(&on_.file.conn, &x.loaded, &x.marks, me)?,
                };
                match c {
                    Some(c) => {
                        let f = super::kept::facts(&on_.file.conn, &cv, &c, &mut Default::default())?;
                        all.insert(cv.clone(), c);
                        Some(f)
                    }
                    None => Some(Facts::default()),
                }
            } else {
                None
            };
            out.push((x, f));
        }
    }
    if on && (keep || had) {
        on_.file.held.kept.keep(me, all);
    }
    Ok(out)
}

/// The summaries of what [`collect`] read, Family first, then by their
/// newest message.
pub fn render(
    m: &Model,
    r: &Roster,
    home: &str,
    reader: &str,
    list: &mut [(Read, Option<Facts>)],
    on: bool,
    now: i64,
) -> Vec<Json> {
    list.sort_by(|(x, _), (y, _)| {
        (x.loaded.conv.kind != FAMILY)
            .cmp(&(y.loaded.conv.kind != FAMILY))
            .then_with(|| y.newest.cmp(&x.newest))
            .then_with(|| x.loaded.conv.id.cmp(&y.loaded.conv.id))
    });
    list.iter()
        .map(|(x, f)| header::summary(m, r, home, reader, x, on, now, f.as_ref()))
        .collect()
}
