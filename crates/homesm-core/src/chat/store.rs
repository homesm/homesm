//! A home's conversations and their members as the chat file keeps them
//! (`db::CHAT_TABLES`: `conversation`, `member`), read and written on the
//! writer, and the lines of the conversation's own (`message.kind`
//! `system`: joined, left, earlier shown, a setting changed), each a
//! message with its number.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value as Json, json};

use super::held::Held;
use super::ids;

/// Member kinds (`member.kind`, an open set).
pub const PERSON: &str = "person";
pub const GROUP: &str = "group";
pub const RESIDENTS: &str = "residents";
pub const HOME: &str = "home";

/// Conversation kinds (`conversation.kind`, an open set).
pub const FAMILY: &str = super::family::KIND;
pub const DIRECT: &str = "direct";
pub const GROUP_KIND: &str = "group";

/// Why a person is out of a conversation (`member.left_how`, an open set).
/// They left a group conversation themselves: they come back only when
/// someone adds them by name.
pub const LEFT: &str = "left";
/// Taken out by who runs it: as [`LEFT`], also when their role changes.
pub const TAKEN_OUT: &str = "taken_out";
/// Left out because they may not talk with someone in it; in again when
/// they may.
pub const LEFT_OUT: &str = "left_out";
/// Their way in went: the group they were in through, or living here.
pub const THROUGH: &str = "through";
/// Their chat is `none` now.
pub const NO_CHAT: &str = "no_chat";
/// Removed from the home, their membership of it ended, or no sign-in.
pub const GONE: &str = "gone";

/// The conversation's own lines (`ChatMessage.system.event`) for the home
/// joining a group conversation and being taken out of it, with who did it
/// (`by`); what the home hears is the header's.
pub const HOME_ADDED: &str = "home_added";
pub const HOME_TAKEN_OUT: &str = "home_taken_out";

/// What blocks a person's coming in again through a group or `residents`.
pub fn blocks(how: &str) -> bool {
    how == LEFT || how == TAKEN_OUT
}

/// A conversation's own row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conv {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub name: Option<String>,
    pub home_hears: String,
    pub pass_on: bool,
    pub made_by: Option<String>,
    pub made_key: Option<String>,
    pub made: i64,
    pub pair: Option<String>,
    pub expired_before: i64,
}

const CONV: &str =
    "id, kind, scope, name, home_hears, pass_on, made_by, made_key, made, pair, expired_before";

fn conv(r: &Row) -> rusqlite::Result<Conv> {
    Ok(Conv {
        id: r.get(0)?,
        kind: r.get(1)?,
        scope: r.get(2)?,
        name: r.get(3)?,
        home_hears: r.get(4)?,
        pass_on: r.get::<_, i64>(5)? != 0,
        made_by: r.get(6)?,
        made_key: r.get(7)?,
        made: r.get(8)?,
        pair: r.get(9)?,
        expired_before: r.get(10)?,
    })
}

/// A member's row: a person with their own state, a group, `residents` or
/// the home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub kind: String,
    pub id: String,
    pub role: String,
    pub since: i64,
    /// A person in their own name; else in through `through`.
    pub own: bool,
    /// The group (`g_`) or `residents` a person is in through.
    pub through: Option<String>,
    pub start: Option<i64>,
    pub read: Option<i64>,
    pub alerts: Option<String>,
    /// Muted until when, ms; -1 until turned back on.
    pub muted: Option<i64>,
    pub left: Option<i64>,
    pub left_how: Option<String>,
    pub left_note: Option<String>,
}

impl Member {
    /// A person who is in it now.
    pub fn is_in(&self) -> bool {
        self.kind == PERSON && self.left.is_none()
    }
    /// Who runs it, as stored (a group conversation's).
    pub fn runs(&self) -> bool {
        self.role == "admin"
    }
}

const MEMBER: &str =
    "kind, id, role, since, own, through, start, read, alerts, muted, left, left_how, left_note";

fn member(r: &Row) -> rusqlite::Result<Member> {
    Ok(Member {
        kind: r.get(0)?,
        id: r.get(1)?,
        role: r.get(2)?,
        since: r.get(3)?,
        own: r.get::<_, i64>(4)? != 0,
        through: r.get(5)?,
        start: r.get(6)?,
        read: r.get(7)?,
        alerts: r.get(8)?,
        muted: r.get(9)?,
        left: r.get(10)?,
        left_how: r.get(11)?,
        left_note: r.get(12)?,
    })
}

/// A conversation with its members' rows, read in one go: at most the
/// home's people, its groups, `residents` and the home.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub conv: Conv,
    pub members: Vec<Member>,
    /// In a direct conversation, the names the file keeps of its people
    /// who are out of it (`gone::names`: those removed from the home), by
    /// id, so that it is still named by the other person;
    /// empty otherwise, at most its two people.
    pub gone: BTreeMap<String, Json>,
}

impl Loaded {
    /// A person's row, in or out.
    pub fn person(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.kind == PERSON && m.id == id)
    }
    /// The people in it now.
    pub fn people(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|m| m.is_in())
    }
    /// Whether a person is in it now.
    pub fn is_in(&self, person: &str) -> bool {
        self.person(person).is_some_and(Member::is_in)
    }
    /// Whether it shows `other` to `reader` with their picture: a direct or
    /// a group conversation the reader is in, and the other too, or the
    /// other person of a direct one while they are out of it, who is named
    /// there still. Family gives nobody a picture they would not see.
    pub fn shows_picture(&self, reader: &str, other: &str) -> bool {
        let direct = self.conv.kind == DIRECT;
        (direct || self.conv.kind == GROUP_KIND)
            && self.is_in(reader)
            && self.person(other).is_some_and(|x| direct || x.is_in())
    }
    /// Whether it has a member of a kind (`home`, `residents`) or a group.
    pub fn has(&self, kind: &str, id: &str) -> bool {
        self.members.iter().any(|m| m.kind == kind && m.id == id)
    }
    /// The groups among its members.
    pub fn groups(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|m| m.kind == GROUP)
    }
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

/// One conversation; none when the file has no such. Read for every
/// message: its statements are prepared once.
pub fn load(conn: &Connection, cv: &str) -> Result<Option<Loaded>, String> {
    let Some(c) = crate::db::row_cached(
        conn,
        &format!("SELECT {CONV} FROM conversation WHERE id = ?1"),
        [cv],
        conv,
    )
    .optional()
    .map_err(e)?
    else {
        return Ok(None);
    };
    let members = members(conn, cv)?;
    let gone = if c.kind == DIRECT {
        super::gone::names(
            conn,
            members
                .iter()
                .filter(|m| m.kind == PERSON && !m.is_in())
                .map(|m| m.id.as_str()),
        )?
    } else {
        BTreeMap::new()
    };
    Ok(Some(Loaded {
        conv: c,
        members,
        gone,
    }))
}

/// A conversation's members' rows, in the order they joined.
///
/// Sorted here, not by SQLite: SQLite (3.54) plans a query of one table
/// with an `ORDER BY` by asking whether the value bound to `conversation =
/// ?1` is a small integer (its guess of how many rows a term leaves), which
/// marks the statement to be prepared again once its bindings change, and
/// rusqlite clears them each time a cached statement goes back to its
/// cache: the statement would be prepared again at every use. Without the
/// `ORDER BY` it is prepared once. The rows are at most the
/// home's people, its groups, `residents` and the home.
pub fn members(conn: &Connection, cv: &str) -> Result<Vec<Member>, String> {
    let mut st = conn
        .prepare_cached(&format!("SELECT {MEMBER} FROM member WHERE conversation = ?1"))
        .map_err(e)?;
    let rows = st.query_map([cv], member).map_err(e)?;
    let mut list = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
    list.sort_by(|a, b| (a.since, &a.kind, &a.id).cmp(&(b.since, &b.kind, &b.id)));
    Ok(list)
}

/// Every conversation of the file, Family first, then in the order they
/// were made.
pub fn all(conn: &Connection) -> Result<Vec<Conv>, String> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {CONV} FROM conversation ORDER BY kind <> ?1, made, id"
        ))
        .map_err(e)?;
    let rows = st.query_map([FAMILY], conv).map_err(e)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// How many conversations the file holds.
pub fn count(conn: &Connection) -> Result<usize, String> {
    let n: i64 = conn
        .query_row("SELECT count(*) FROM conversation", [], |r| r.get(0))
        .map_err(e)?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// The ids of the conversations a person is in now.
pub fn of_person(conn: &Connection, person: &str) -> Result<Vec<String>, String> {
    let mut st = conn
        .prepare_cached("SELECT conversation FROM member WHERE kind = 'person' AND id = ?1 AND left IS NULL")
        .map_err(e)?;
    let rows = st.query_map([person], |r| r.get(0)).map_err(e)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// The people whose pictures the conversations of `person` show them
/// ([`Loaded::shows_picture`]).
pub fn pictured_to(conn: &Connection, person: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for cv in of_person(conn, person)? {
        if let Some(l) = load(conn, &cv)? {
            let all = l.members.iter().filter(|x| x.kind == PERSON);
            out.extend(
                all.filter(|x| l.shows_picture(person, &x.id))
                    .map(|x| x.id.clone()),
            );
        }
    }
    Ok(out)
}

/// Family's id, when the file has it.
pub fn family(conn: &Connection) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT id FROM conversation WHERE kind = ?1 ORDER BY made LIMIT 1",
        [FAMILY],
        |r| r.get(0),
    )
    .optional()
    .map_err(e)
}

/// The time of a conversation's newest message, when it has one.
pub fn newest_at(conn: &Connection, cv: &str) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT at FROM message WHERE conversation = ?1 ORDER BY place DESC LIMIT 1",
        [cv],
        |r| r.get(0),
    )
    .optional()
    .map_err(e)
}

/// A new conversation's row.
pub fn insert(conn: &Connection, c: &Conv) -> Result<(), String> {
    conn.execute(
        "INSERT INTO conversation (id, kind, scope, name, home_hears, pass_on, made_by, made_key, made, pair)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            c.id,
            c.kind,
            c.scope,
            c.name,
            c.home_hears,
            i64::from(c.pass_on),
            c.made_by,
            c.made_key,
            c.made,
            c.pair
        ],
    )
    .map(|_| ())
    .map_err(e)
}

/// A conversation's settings as they are in `c`.
pub fn update(conn: &Connection, c: &Conv) -> Result<(), String> {
    conn.execute(
        "UPDATE conversation SET name = ?2, home_hears = ?3, pass_on = ?4 WHERE id = ?1",
        params![c.id, c.name, c.home_hears, i64::from(c.pass_on)],
    )
    .map(|_| ())
    .map_err(e)
}

/// A member's row as it is in `m`, new or replaced.
pub fn put(conn: &Connection, cv: &str, m: &Member) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO member
            (conversation, kind, id, role, since, own, through, start, read, alerts, muted, left, left_how, left_note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            cv,
            m.kind,
            m.id,
            m.role,
            m.since,
            i64::from(m.own),
            m.through,
            m.start,
            m.read,
            m.alerts,
            m.muted,
            m.left,
            m.left_how,
            m.left_note
        ],
    )
    .map(|_| ())
    .map_err(e)
}

/// Takes a member's row out: a group, `residents` or the home.
pub fn remove(conn: &Connection, cv: &str, kind: &str, id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM member WHERE conversation = ?1 AND kind = ?2 AND id = ?3",
        params![cv, kind, id],
    )
    .map(|_| ())
    .map_err(e)
}

/// Writes a line of the conversation's own (`kind` `system`, by the home)
/// with its next number, at `now` or later than its newest message; its
/// place.
pub fn line(conn: &Connection, held: &mut Held, cv: &str, now: i64, system: &Json) -> Result<i64, String> {
    let place = held.next(conn, cv)?;
    let at = held.newest_at(conn, cv)?.map_or(now, |t| t.max(now));
    conn.execute(
        "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, system)
         VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'system', 'home', ?5)",
        params![cv, place, ids::message(place), at, system.to_string()],
    )
    .map_err(e)?;
    held.stored_at(cv, at);
    Ok(place)
}

/// A line's `system`: the event, and who, by whom, through which group,
/// and the new value, each when given.
pub fn event(
    event: &str,
    person: Option<&str>,
    by: Option<&str>,
    through: Option<&str>,
    value: Option<Json>,
) -> Json {
    let mut v = json!({ "event": event });
    if let Some(p) = person {
        v["person"] = json!(p);
    }
    if let Some(b) = by {
        v["by"] = json!(b);
    }
    if let Some(t) = through {
        v["through"] = json!(t);
    }
    if let Some(x) = value {
        v["value"] = x;
    }
    v
}

/// The `system` lines of a conversation from a place on, oldest first, for
/// tests and the conversation's header: at most `limit`.
pub fn lines(conn: &Connection, cv: &str, from: i64, limit: usize) -> Result<Vec<(i64, Json)>, String> {
    let mut st = conn
        .prepare_cached(
            "SELECT place, system FROM message WHERE conversation = ?1 AND place >= ?2 AND kind = 'system'
             ORDER BY place LIMIT ?3",
        )
        .map_err(e)?;
    let rows = st
        .query_map(params![cv, from, i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(e)?;
    let mut out = Vec::new();
    for r in rows {
        let (p, s) = r.map_err(e)?;
        out.push((
            p,
            s.and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Json::Null),
        ));
    }
    Ok(out)
}
