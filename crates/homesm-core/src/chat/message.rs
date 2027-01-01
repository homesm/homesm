//! A message as the chat file keeps it (`db::CHAT_TABLES`, `message`), read
//! along the table's key, and as the API answers it to one reader
//! (`ChatMessage`; docs/contracts/api.md, "Chat kept in HomeSM", "A
//! message"). A removed message answers its mark, a message of the home the
//! reader removed for themselves `hidden`, and every part its `alt` for that
//! reader.

use homesm_base::time::format_rfc3339;
use rusqlite::{Connection, OptionalExtension, Row as SqlRow, params};
use serde_json::{Value as Json, json};

use crate::model::Model;

use super::body;
use super::held::Held;
use super::may::{self, Msg};
use super::roster::Roster;
use super::store;

/// One message's row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub conversation: String,
    pub place: i64,
    pub id: String,
    pub rev: i64,
    pub wording: i64,
    pub at: i64,
    pub written: Option<i64>,
    pub edited: Option<i64>,
    pub kind: String,
    pub author_kind: String,
    pub author_id: Option<String>,
    pub via: Option<Json>,
    pub cause: Option<Json>,
    pub source: Option<Json>,
    pub reply_to: Option<i64>,
    pub parts: Option<Json>,
    pub system: Option<Json>,
    pub attachment: Option<Json>,
    pub reactions: Option<Json>,
    pub buttons: Option<Json>,
    pub handled: Option<Json>,
    pub key: Option<String>,
    pub todo: Option<Json>,
    pub removed: Option<Json>,
}

/// The columns [`row`] reads, in its order.
pub const COLUMNS: &str = "conversation, place, id, rev, wording, at, written, edited, kind, author_kind, \
     author_id, via, cause, source, reply_to, parts, system, attachment, reactions, buttons, handled, key, \
     todo, removed";

fn json_col(r: &SqlRow, i: usize) -> rusqlite::Result<Option<Json>> {
    Ok(r.get::<_, Option<String>>(i)?
        .and_then(|s| serde_json::from_str(&s).ok()))
}

/// A row of [`COLUMNS`].
pub fn row(r: &SqlRow) -> rusqlite::Result<Row> {
    Ok(Row {
        conversation: r.get(0)?,
        place: r.get(1)?,
        id: r.get(2)?,
        rev: r.get(3)?,
        wording: r.get(4)?,
        at: r.get(5)?,
        written: r.get(6)?,
        edited: r.get(7)?,
        kind: r.get(8)?,
        author_kind: r.get(9)?,
        author_id: r.get(10)?,
        via: json_col(r, 11)?,
        cause: json_col(r, 12)?,
        source: json_col(r, 13)?,
        reply_to: r.get(14)?,
        parts: json_col(r, 15)?,
        system: json_col(r, 16)?,
        attachment: json_col(r, 17)?,
        reactions: json_col(r, 18)?,
        buttons: json_col(r, 19)?,
        handled: json_col(r, 20)?,
        key: r.get(21)?,
        todo: json_col(r, 22)?,
        removed: json_col(r, 23)?,
    })
}

impl Row {
    /// The message as the one function sees it.
    pub fn msg(&self) -> Msg<'_> {
        Msg {
            author_kind: &self.author_kind,
            author: self.author_id.as_deref(),
            source: self
                .source
                .as_ref()
                .and_then(|s| s.get("person"))
                .and_then(Json::as_str),
            via: self
                .via
                .as_ref()
                .and_then(|v| v.get("panel"))
                .and_then(Json::as_str)
                .map(|p| (p, self.at)),
        }
    }
    pub fn is_removed(&self) -> bool {
        self.removed.is_some()
    }
    pub fn is_line(&self) -> bool {
        self.kind == "system"
    }
    pub fn by_home(&self) -> bool {
        self.author_kind == store::HOME
    }
    /// A rough size of the message as answered, in bytes: its words are
    /// answered twice (as written and as `alt`).
    pub fn size(&self) -> usize {
        let j = |v: &Option<Json>| v.as_ref().map_or(0, |x| x.to_string().len());
        256 + 2 * j(&self.parts)
            + j(&self.system)
            + j(&self.reactions)
            + j(&self.buttons)
            + j(&self.attachment)
            + j(&self.via)
    }
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

/// One message of a conversation by its place.
pub fn at_place(conn: &Connection, cv: &str, place: i64) -> Result<Option<Row>, String> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM message WHERE conversation = ?1 AND place = ?2"
    ))
    .map_err(e)?
    .query_row(params![cv, place], row)
    .optional()
    .map_err(e)
}

/// One message of a conversation by its id, which carries its place.
pub fn by_id(conn: &Connection, cv: &str, id: &str) -> Result<Option<Row>, String> {
    let Some(place) = super::ids::place_of(id) else {
        return Ok(None);
    };
    Ok(at_place(conn, cv, place)?.filter(|r| r.id == id))
}

/// A writer's message of a conversation by the key it was sent with: its
/// place from the lookup of keys, then its row.
pub fn by_key(conn: &Connection, cv: &str, person: &str, key: &str) -> Result<Option<Row>, String> {
    match place_by_key(conn, cv, Some(person), key)? {
        Some(place) => at_place(conn, cv, place),
        None => Ok(None),
    }
}

/// The place of a conversation's message by its writer (none: the home's)
/// and its key, read from the lookup of keys (`message_key`) alone. A query
/// that asks for a column the lookup does not hold is answered along the
/// conversation's rows instead, every one of them read.
pub fn place_by_key(
    conn: &Connection,
    cv: &str,
    person: Option<&str>,
    key: &str,
) -> Result<Option<i64>, String> {
    let place = |r: &SqlRow| r.get(0);
    match person {
        Some(p) => conn
            .prepare_cached(
                "SELECT place FROM message WHERE conversation = ?1 AND author_id = ?2 AND key = ?3",
            )
            .map_err(e)?
            .query_row(params![cv, p, key], place),
        None => conn
            .prepare_cached(
                "SELECT place FROM message WHERE conversation = ?1 AND author_id IS NULL AND key = ?2",
            )
            .map_err(e)?
            .query_row(params![cv, key], place),
    }
    .optional()
    .map_err(e)
}

/// Rows of a query of [`COLUMNS`].
pub fn rows(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Row>, String> {
    let mut st = conn.prepare_cached(sql).map_err(e)?;
    let rows = st.query_map(p, row).map_err(e)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// Whether a person removed a message of the home for themselves.
pub fn hidden_for(conn: &Connection, person: &str, cv: &str, place: i64) -> Result<bool, String> {
    conn.prepare_cached("SELECT 1 FROM hidden WHERE person = ?1 AND conversation = ?2 AND place = ?3")
        .map_err(e)?
        .query_row(params![person, cv, place], |_| Ok(()))
        .optional()
        .map(|x| x.is_some())
        .map_err(e)
}

/// The places among `places` a person removed for themselves.
pub fn hidden_among(
    conn: &Connection,
    person: &str,
    cv: &str,
    from: i64,
    to: i64,
) -> Result<Vec<i64>, String> {
    let mut st = conn
        .prepare_cached(
            "SELECT place FROM hidden WHERE person = ?1 AND conversation = ?2 AND place >= ?3 AND place <= ?4",
        )
        .map_err(e)?;
    let rows = st
        .query_map(params![person, cv, from, to], |r| r.get(0))
        .map_err(e)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
}

/// A change of a message takes the conversation's next number: its `rev`.
pub fn touch(conn: &Connection, held: &mut Held, cv: &str, place: i64) -> Result<i64, String> {
    let n = held.next(conn, cv)?;
    conn.execute(
        "UPDATE message SET rev = ?3 WHERE conversation = ?1 AND place = ?2",
        params![cv, place, n],
    )
    .map_err(e)?;
    Ok(n)
}

/// Writes one JSON column of a message (`reactions`, `buttons`, ...).
pub fn set_json(
    conn: &Connection,
    cv: &str,
    place: i64,
    column: &str,
    v: Option<&Json>,
) -> Result<(), String> {
    // The column is one of the table's own, named by the code.
    let sql = format!("UPDATE message SET {column} = ?3 WHERE conversation = ?1 AND place = ?2");
    conn.execute(&sql, params![cv, place, v.map(Json::to_string)])
        .map(|_| ())
        .map_err(e)
}

/// Who reads, with what they may see.
pub struct Reader<'a> {
    pub m: &'a Model,
    pub r: &'a Roster,
    /// The home it is read in: its time zone for values.
    pub home: &'a str,
    pub person: &'a str,
    /// The reader's start: what was written before it shows no words.
    pub start: i64,
    pub now: i64,
}

fn author(r: &Row) -> Json {
    let mut a = json!({ "kind": r.author_kind });
    if let Some(id) = &r.author_id {
        a["id"] = json!(id);
    }
    a
}

/// What of a message's view ([`view`]) depends on who reads it. Readers
/// with the same lens are answered the same message, so a change is made
/// once for each lens among its readers, not once for each reader
/// (`live.rs`). It holds everything of the reader that [`view`] and what
/// it calls read: a change of what they read changes [`lens`] with it (the
/// tests answer each reader of a shared frame on their own as well, and
/// compare).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Lens {
    /// They removed it for themselves: the view is `hidden`.
    hidden: bool,
    /// Its writer, who gets its key back (`client_id`).
    writer: bool,
    /// How the reader reads ([`Model::locale_of`]) where the view says
    /// anything their way (`body::lens`); none where it says nothing so.
    words: Option<String>,
    /// For each group and each thing of the home the view names, in its
    /// order (its parts, its line's `through`, the reply's parts): whether
    /// the reader sees it. At most the parts of the message and of the one
    /// it replies to, and one.
    sees: Vec<bool>,
    /// The reply's first line shows: it is from the reader's start on.
    line: bool,
    /// A camera's still: whether the reader may see the camera now.
    camera: Option<bool>,
    /// A rule's handling that names it: whether the reader sees rules.
    rules: Option<bool>,
}

/// The [`Lens`] a reader sees a message through, as [`view`] answers it.
pub fn lens(x: &Reader<'_>, r: &Row, reply: Option<&Row>, hidden: bool) -> Lens {
    let mut l = Lens {
        hidden,
        writer: false,
        words: None,
        sees: Vec::new(),
        line: false,
        camera: None,
        rules: None,
    };
    if hidden {
        return l;
    }
    l.writer = r.author_kind == store::PERSON && r.author_id.as_deref() == Some(x.person) && r.key.is_some();
    if r.removed.is_some() {
        return l;
    }
    let mut words = false;
    if let Some(p) = &r.parts {
        body::lens(x.m, x.r, x.home, x.person, p, &mut words, &mut l.sees);
    }
    if let Some(g) = r
        .system
        .as_ref()
        .and_then(|s| s.get("through"))
        .and_then(Json::as_str)
    {
        l.sees.push(may::sees(x.r, x.person, g));
    }
    if let Some(q) = reply
        && !q.is_removed()
        && q.place >= x.start
        && let Some(p) = &q.parts
    {
        l.line = true;
        body::lens(x.m, x.r, x.home, x.person, p, &mut words, &mut l.sees);
    }
    if let Some(a) = &r.attachment {
        l.camera = super::attach::camera_seen(x, a);
    }
    if let Some(h) = &r.handled {
        l.rules = super::rules::handled_seen(x.m, x.home, x.person, h);
    }
    if words {
        l.words = Some(x.m.locale_of(x.person));
    }
    l
}

/// The message as one reader is answered it (`ChatMessage`). Everything of
/// the reader it reads is in [`lens`].
pub fn view(x: &Reader<'_>, r: &Row, reply: Option<&Row>, hidden: bool) -> Json {
    let mut v = json!({
        "id": r.id,
        "place": r.place,
        "rev": r.rev,
        "at": format_rfc3339(r.at),
        "kind": r.kind,
        "author": author(r),
    });
    if hidden {
        v["hidden"] = json!(true);
        return v;
    }
    // Its key goes to its writer, its mark too: a page that sent it again
    // knows it by it.
    if r.author_kind == store::PERSON
        && r.author_id.as_deref() == Some(x.person)
        && let Some(k) = &r.key
    {
        v["client_id"] = json!(k);
    }
    if let Some(rm) = &r.removed {
        let mut m = json!({ "at": format_rfc3339(rm.get("at").and_then(Json::as_i64).unwrap_or(r.at)) });
        if let Some(by) = rm.get("by") {
            m["by"] = by.clone();
        }
        if rm.get("erased") == Some(&json!(true)) {
            m["erased"] = json!(true);
        }
        v["removed"] = m;
        return v;
    }
    v["wording"] = json!(r.wording);
    if let Some(w) = r.written {
        v["written"] = json!(format_rfc3339(w));
    }
    if let Some(t) = r.edited {
        v["edited"] = json!(format_rfc3339(t));
    }
    if let Some(via) = &r.via {
        v["via"] = via.clone();
    }
    if let Some(p) = &r.parts {
        v["parts"] = body::for_reader(x.m, x.r, x.home, x.person, p);
    }
    if let Some(s) = &r.system {
        let mut s = s.clone();
        if let Some(g) = s.get("through").and_then(Json::as_str)
            && !may::sees(x.r, x.person, g)
            && let Some(o) = s.as_object_mut()
        {
            o.remove("through");
        }
        v["system"] = s;
    }
    if let Some(q) = reply {
        v["reply_to"] = json!(q.id);
        let mut rp = json!({ "author": author(q) });
        if q.is_removed() {
            rp["removed"] = json!(true);
        } else if q.place >= x.start
            && let Some(p) = &q.parts
        {
            rp["line"] = json!(body::first_line(x.m, x.r, x.home, x.person, p));
        }
        v["reply"] = rp;
    }
    if let Some(a) = &r.attachment {
        v["attachment"] = super::attach::for_reader(x, a);
    }
    if let Some(list) = r
        .reactions
        .as_ref()
        .and_then(Json::as_array)
        .filter(|l| !l.is_empty())
    {
        v["reactions"] = json!(list);
    }
    if let Some(b) = &r.buttons {
        super::buttons::view(&mut v, b, x.now);
    }
    if let Some(h) = &r.handled {
        // The rule's name goes only to a reader who may see rules.
        v["handled"] = super::rules::handled(x.m, x.home, x.person, h);
    }
    if let Some(c) = &r.cause {
        v["cause"] = c.clone();
    }
    if let Some(s) = &r.source {
        v["source"] = s.clone();
    }
    v
}
