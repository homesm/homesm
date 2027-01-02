//! Saving (docs/contracts/api.md, "Chat kept in HomeSM", "Saving"):
//! `GET /chat/conversations/{cv}/export` saves a
//! conversation the asker is in, `GET /chat/export` all of theirs, as one
//! ZIP file ([`super::zip`]) made as it streams, one at a time in the
//! installation, while chat is off too.
//!
//! For each conversation, in the overview's order (Family first, then by
//! their newest message), a folder named as the asker reads its name holds
//! `messages.json` (`ChatMessages` with every message from the asker's
//! start: the header, each message as the asker is answered it, the
//! writers no longer here), `messages.txt` (each message on its lines: the
//! time in the home's time zone, the writer, what it replies to, its words
//! as the asker reads them, its picture) and `pictures/`, each picture the
//! asker may see as `<id>.<jpg|png|webp>`. A picture goes through
//! `attach::for_reader` and `pictures::file`: a camera's still the asker may
//! not see now is left out and named as such, and no camera is ever named.
//!
//! What a saving holds at once: one read of at most [`CHUNK`] messages and
//! [`CHUNK_BYTES`] with what they reply to, the piece being filled,
//! [`WAITING`] pieces sent, those the HTTP server takes ahead of a slow page
//! while it holds less than its buffer (408 KiB, hyper's `max_buf_size`,
//! which the core leaves as it is), and the file's directory
//! ([`super::zip`]). Each
//! read is a reader of its own off the writer (`read::read`), so a slow page
//! holds no reading connection between reads; a page that takes no piece
//! for [`TAKE_MS`] ends the saving. A saving that ends before its file is
//! whole fails the download ([`body`]), so no file seems whole that is not.
//! Saving is refused at a wall panel (`?panel=`, `403 forbidden`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use bytes::Bytes;
use homesm_base::time::now_ms;
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use crate::api::{ApiError, Auth, Limit, R, St};
use crate::core::{Core, lock};
use crate::model::Model;

use super::conversations::{MAX_CONVERSATIONS, cv_id};
use super::may::{self, Act, Asker, View};
use super::members::{self, Want};
use super::message::{self, COLUMNS, Reader, Row};
use super::roster::Roster;
use super::route::{Path, Route, route};
use super::store;
use super::words::{self, Words};
use super::zip::{MAX_ENTRIES, Zip};

/// What a saving sends at once, in bytes.
pub const PIECE: usize = 64 * 1024;
/// Pieces sent and not yet taken by the page.
pub const WAITING: usize = 2;
/// How long a piece waits for the page to take it before the saving ends.
pub const TAKE_MS: u64 = 60_000;
/// Messages one read takes at most, with what they reply to.
pub const CHUNK: usize = 50;
/// Bytes of messages one read takes at most, as answered (`Row::size`).
pub const CHUNK_BYTES: usize = 256 * 1024;
/// When one saving is made, the next is asked again after this, s.
pub const RETRY_S: i64 = 5;
/// The characters of a conversation's folder in the file.
pub const FOLDER: usize = 64;
/// The writers no longer here that a conversation's file names, as a page
/// does (`ChatMessages.gone`).
const MAX_GONE: usize = 500;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/chat/conversations/{cv}/export", one),
    route!(Get, "/chat/export", all),
];

/// A page in panel mode names its wall panel (`?panel=`, with or without an
/// id), as it does on every route of chat.
#[derive(Debug, Default, serde::Deserialize)]
struct PanelQ {
    #[serde(default)]
    panel: Option<String>,
}

/// Saving is never done at a wall panel: a whole conversation's
/// file is not taken from a wall, as a read mark is not moved there.
fn not_at_a_panel(q: &PanelQ) -> Result<(), ApiError> {
    match q.panel {
        Some(_) => Err(ApiError::forbidden("saving is not done at a wall panel")),
        None => Ok(()),
    }
}

async fn one(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Query(q): Query<PanelQ>) -> R {
    let a = Asker::of(&core, &p)?;
    not_at_a_panel(&q)?;
    let cv = cv_id(&cv)?;
    save(&core, a, Some(cv)).await
}

async fn all(State(core): St, Auth(p): Auth, Query(q): Query<PanelQ>) -> R {
    let a = Asker::of(&core, &p)?;
    not_at_a_panel(&q)?;
    save(&core, a, None).await
}

/// One conversation as it is saved.
#[derive(Debug, Clone)]
struct Conv {
    id: String,
    /// Its folder in the file.
    folder: String,
    /// Its name as the asker reads it.
    title: String,
    /// Its header for the asker (`ChatConversation`).
    header: Json,
    epoch: String,
    expired_before: i64,
    /// The asker's start in it.
    start: i64,
}

/// The names Windows keeps for its devices, whatever follows a dot: a
/// folder named so would not unpack there.
const DEVICES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Whether a name is one of Windows's devices, in any letter case, with or
/// without an extension (`nul.txt`, `Com1`).
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d))
}

/// A folder's name for a conversation from its name as the asker reads it:
/// what a file system takes, at most [`FOLDER`] characters, a `_` before a
/// name of Windows's devices, once in the file whatever the
/// letter case (its id where nothing is left).
fn folder_name(title: &str, id: &str, used: &mut BTreeSet<String>) -> String {
    let clean: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean: String = clean
        .trim()
        .trim_matches('.')
        .trim()
        .chars()
        .take(FOLDER)
        .collect();
    let base = if clean.is_empty() {
        id.to_owned()
    } else if is_device(&clean) {
        format!("_{clean}").chars().take(FOLDER).collect()
    } else {
        clean
    };
    let mut name = base.clone();
    let mut n = 2;
    while !used.insert(name.to_lowercase()) {
        name = format!("{base} ({n})");
        n += 1;
    }
    name
}

/// Makes the saving's answer: the asker's conversations read on the
/// writer, worked out against the home's people first, then the file
/// streamed from a task of its own that holds the installation's one saving.
async fn save(core: &Arc<Core>, a: Asker, cv: Option<String>) -> R {
    may::before(&a, &Act::Save)?;
    let Ok(permit) = core.chat_readers.save() else {
        let mut e = ApiError::limit_reached(Limit::ChatExport, "one saved file at a time: try again");
        e.retry_after_s = Some(RETRY_S);
        return Err(e);
    };
    let (a2, one) = (a.clone(), cv.clone());
    let got = members::on_file(core, &a.home, Want::Existing, move |mut on| {
        let ids: Vec<String> = match &one {
            Some(c) => vec![c.clone()],
            None => store::of_person(&on.file.conn, &a2.person)?
                .into_iter()
                .take(MAX_CONVERSATIONS)
                .collect(),
        };
        let mut out = Vec::new();
        for id in ids {
            let Some(l) = store::load(&on.file.conn, &id)? else {
                if one.is_some() {
                    return Ok(Err(ApiError::not_member()));
                }
                continue;
            };
            let v = View::of(&l, on.roster, &a2.person);
            if let Err(e) = may::may(&a2, &Act::Save, Some(&v)) {
                if one.is_some() {
                    return Ok(Err(e));
                }
                continue;
            }
            out.push(super::conversations::read(&mut on, l)?);
        }
        Ok(Ok((out, on.roster.clone())))
    })
    .await;
    super::night::close_if_off(core, &a.home).await;
    let (mut reads, r) = match got? {
        Some(x) => x,
        None if cv.is_some() => return Err(ApiError::not_member()),
        // No chat file: a file with nothing in it.
        None => (Vec::new(), Arc::new(Roster::default())),
    };
    // In the overview's order: Family first, then by their newest message.
    reads.sort_by(|x, y| {
        (x.loaded.conv.kind != store::FAMILY)
            .cmp(&(y.loaded.conv.kind != store::FAMILY))
            .then_with(|| y.newest.cmp(&x.newest))
            .then_with(|| x.loaded.conv.id.cmp(&y.loaded.conv.id))
    });
    let pinned = reads.iter().flat_map(|x| super::pins::parts(&x.pins));
    super::events::ready(core, &a.home, pinned).await;
    let now = now_ms();
    let (convs, tz) = {
        let m = lock(&core.model);
        let w = words::of(&m, &a.person);
        let mut used = BTreeSet::new();
        let convs: Vec<Conv> = reads
            .iter()
            .map(|x| {
                let l = &x.loaded;
                let title = super::alerts::conversation_name(&m, &w, l, &a.person);
                Conv {
                    id: l.conv.id.clone(),
                    folder: folder_name(&title, &l.conv.id, &mut used),
                    title,
                    header: super::header::header(&m, &a.home, &r, &a.person, x, now),
                    epoch: x.epoch.clone(),
                    expired_before: l.conv.expired_before,
                    start: l.person(&a.person).and_then(|p| p.start).unwrap_or(0),
                }
            })
            .collect();
        (convs, m.tz_of(&a.home).clone())
    };
    let day = words::instant(&tz, now);
    let name = format!("homesm-chat-{}.zip", day.get(..10).unwrap_or("saved"));
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(WAITING);
    let whole = Arc::new(AtomicBool::new(false));
    let job = Job {
        core: core.clone(),
        a,
        r,
        tz,
        now,
        whole: whole.clone(),
    };
    tokio::spawn(async move {
        let _one = permit;
        job.run(&convs, tx).await;
    });
    let mut resp = Response::new(Body::from_stream(body(rx, whole)));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

/// The answer's body: the pieces the saving sends, then its end, or an
/// error when the saving ended before the file was whole (a read failed,
/// or the page took nothing for [`TAKE_MS`]), so that the download fails
/// rather than end as a file that seems whole.
fn body(
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    whole: Arc<AtomicBool>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    futures_util::stream::unfold(Some(rx), move |rx| {
        let whole = whole.clone();
        async move {
            let mut rx = rx?;
            match rx.recv().await {
                Some(x) => Some((x, Some(rx))),
                None if whole.load(Ordering::SeqCst) => None,
                None => Some((
                    Err(std::io::Error::other("the saved file was not made whole")),
                    None,
                )),
            }
        }
    })
}

/// One read of a conversation's messages, off the writer.
#[derive(Debug, Default)]
struct Chunk {
    rows: Vec<Row>,
    /// The messages they reply to, by place.
    replies: BTreeMap<i64, Row>,
    /// The places among them the asker removed for themselves.
    hidden: BTreeSet<i64>,
    /// The names the file keeps of writers no longer here.
    names: BTreeMap<String, Json>,
    /// The type of each picture they hold (`jpeg`, `png`, `webp`).
    types: BTreeMap<String, String>,
}

/// The messages of a conversation after `after`, in the order of their
/// places, at most [`CHUNK`] and [`CHUNK_BYTES`]; none when the asker is no
/// longer in it.
fn chunk(conn: &Connection, cv: &str, person: &str, after: i64) -> Result<Option<Chunk>, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let tx = conn.unchecked_transaction().map_err(e)?;
    if !store::load(&tx, cv)?.is_some_and(|l| l.is_in(person)) {
        return Ok(None);
    }
    let mut c = Chunk::default();
    {
        let mut st = tx
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM message WHERE conversation = ?1 AND place > ?2 ORDER BY place"
            ))
            .map_err(e)?;
        let mut rows = st.query(params![cv, after]).map_err(e)?;
        let mut size = 0usize;
        while let Some(r) = rows.next().map_err(e)? {
            let row = message::row(r).map_err(e)?;
            size += row.size();
            c.rows.push(row);
            if c.rows.len() >= CHUNK || size >= CHUNK_BYTES {
                break;
            }
        }
    }
    for p in c.rows.iter().filter_map(|r| r.reply_to) {
        if let std::collections::btree_map::Entry::Vacant(v) = c.replies.entry(p)
            && let Some(x) = message::at_place(&tx, cv, p)?
        {
            v.insert(x);
        }
    }
    if let (Some(a), Some(b)) = (c.rows.first(), c.rows.last()) {
        c.hidden = message::hidden_among(&tx, person, cv, a.place, b.place)?
            .into_iter()
            .collect();
    }
    c.names = super::gone::names(&tx, c.rows.iter().filter_map(|r| r.author_id.as_deref()))?;
    let mut st = tx
        .prepare_cached("SELECT type FROM picture WHERE id = ?1")
        .map_err(e)?;
    for cp in c
        .rows
        .iter()
        .filter_map(|r| r.attachment.as_ref()?.get("id")?.as_str())
    {
        if let Some(t) = st
            .query_row([cp], |r| r.get::<_, String>(0))
            .optional()
            .map_err(e)?
        {
            c.types.insert(cp.to_owned(), t);
        }
    }
    Ok(Some(c))
}

/// The ending a picture's file takes in a saved file.
fn ext(kind: &str) -> &'static str {
    match kind {
        "jpeg" => "jpg",
        "png" => "png",
        _ => "webp",
    }
}

/// The file being written and sent.
struct Out {
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    buf: Vec<u8>,
    zip: Zip,
}

impl Out {
    /// Sends what is written once a piece is full, or all of it: false when
    /// the page stopped taking it (gone, or nothing taken for [`TAKE_MS`]).
    async fn send(&mut self, all: bool) -> bool {
        if self.buf.len() < PIECE && !(all && !self.buf.is_empty()) {
            return true;
        }
        let piece = Bytes::from(std::mem::replace(
            &mut self.buf,
            Vec::with_capacity(PIECE + PIECE / 2),
        ));
        matches!(
            tokio::time::timeout(Duration::from_millis(TAKE_MS), self.tx.send(Ok(piece))).await,
            Ok(Ok(()))
        )
    }

    fn write(&mut self, data: &[u8]) {
        self.zip.write(data, &mut self.buf);
    }

    /// A read failed: the saving ends without waiting for the page, whose
    /// download then fails ([`body`]) rather than end as a file that seems
    /// whole.
    fn fail(self, why: String) {
        tracing::warn!("chat: a saved file was not made whole: {why}");
    }
}

/// A saving under way: who asks, and what it reads with.
struct Job {
    core: Arc<Core>,
    a: Asker,
    r: Arc<Roster>,
    tz: TimeZone,
    now: i64,
    /// Set once the file's last piece is sent: an end without it fails the
    /// download.
    whole: Arc<AtomicBool>,
}

/// What a conversation's pass found that the next one needs.
#[derive(Debug, Default)]
struct Found {
    /// The pictures the asker may see, their ids and endings.
    pictures: Vec<(String, &'static str)>,
    /// Writers no longer here, by id.
    gone: BTreeMap<String, Json>,
}

/// How a pass goes on.
enum Pass {
    Go,
    /// The page stopped taking the file.
    Stopped,
    Failed(String),
}

impl Job {
    async fn run(self, convs: &[Conv], tx: mpsc::Sender<Result<Bytes, std::io::Error>>) {
        let mut out = Out {
            tx,
            buf: Vec::with_capacity(PIECE + PIECE / 2),
            zip: Zip::new(&self.tz.civil(self.now)),
        };
        for c in convs {
            match self.conversation(c, &mut out).await {
                Pass::Go => {}
                Pass::Stopped => return,
                Pass::Failed(why) => return out.fail(why),
            }
        }
        let Out { tx, mut buf, zip } = out;
        zip.finish(&mut buf);
        if let Ok(Ok(())) =
            tokio::time::timeout(Duration::from_millis(TAKE_MS), tx.send(Ok(Bytes::from(buf)))).await
        {
            self.whole.store(true, Ordering::SeqCst);
        }
    }

    /// One read off the writer: none when the file or the asker's place in
    /// the conversation is gone.
    async fn read(&self, cv: &str, after: i64) -> Result<Option<Chunk>, String> {
        let (cv, me) = (cv.to_owned(), self.a.person.clone());
        let c = super::read::read(&self.core, &self.a.home, move |conn| chunk(conn, &cv, &me, after))
            .await
            .map(Option::flatten)
            .map_err(|e| e.message)?;
        if let Some(c) = &c {
            let rows = c.rows.iter().chain(c.replies.values());
            super::events::ready(&self.core, &self.a.home, rows.filter_map(|x| x.parts.as_ref())).await;
        }
        Ok(c)
    }

    /// A conversation's folder: its messages as JSON, then as text, then its
    /// pictures.
    async fn conversation(&self, c: &Conv, out: &mut Out) -> Pass {
        let mut found = Found::default();
        if out
            .zip
            .begin(&format!("{}/messages.json", c.folder), &mut out.buf)
            .is_err()
        {
            return Pass::Go;
        }
        let head = format!(
            r#"{{"epoch":{},"conversation":{},"expired_before":{},"more":false,"messages":["#,
            json!(c.epoch),
            c.header,
            c.expired_before
        );
        out.write(head.as_bytes());
        match self.pass(c, out, &mut found, true).await {
            Pass::Go => {}
            other => return other,
        }
        let gone: Vec<&Json> = found.gone.values().take(MAX_GONE).collect();
        out.write(format!(r#"],"gone":{}}}"#, json!(gone)).as_bytes());
        if out
            .zip
            .begin(&format!("{}/messages.txt", c.folder), &mut out.buf)
            .is_err()
        {
            return Pass::Go;
        }
        out.write(format!("{}\n\n", c.title).as_bytes());
        match self.pass(c, out, &mut found, false).await {
            Pass::Go => {}
            other => return other,
        }
        self.pictures(c, out, &found.pictures).await
    }

    /// One walk of a conversation's messages from the asker's start: as
    /// JSON (`json`), finding its pictures and the writers no longer here,
    /// or as text.
    async fn pass(&self, c: &Conv, out: &mut Out, found: &mut Found, json: bool) -> Pass {
        let mut after = c.start.max(c.expired_before) - 1;
        let mut first = true;
        // The pictures the JSON pass found, which the text names.
        let inside: BTreeMap<String, &'static str> = found.pictures.iter().cloned().collect();
        loop {
            let ch = match self.read(&c.id, after).await {
                Ok(Some(ch)) if !ch.rows.is_empty() => ch,
                Ok(_) => return Pass::Go,
                Err(e) => return Pass::Failed(e),
            };
            if let Some(last) = ch.rows.last() {
                after = last.place;
            }
            for row in &ch.rows {
                // Each message made under the model's lock and let go before
                // it is sent, so that a piece leaves as soon as it is full.
                let made = {
                    let m = lock(&self.core.model);
                    let w = words::of(&m, &self.a.person);
                    let rd = Reader {
                        m: &m,
                        r: &self.r,
                        home: &self.a.home,
                        person: &self.a.person,
                        start: c.start,
                        now: self.now,
                    };
                    let reply = row.reply_to.and_then(|p| ch.replies.get(&p));
                    let hidden = ch.hidden.contains(&row.place);
                    let v = message::view(&rd, row, reply, hidden);
                    if json {
                        self.found(&m, &ch, row, &v, found, out.zip.entries());
                        let sep = if first { "" } else { "," };
                        Some(format!("{sep}{v}"))
                    } else {
                        self.text(&m, &w, &ch, row, reply, hidden, &v, &inside)
                    }
                };
                first = false;
                if let Some(s) = made {
                    out.write(s.as_bytes());
                }
                if !out.send(false).await {
                    return Pass::Stopped;
                }
            }
        }
    }

    /// What the JSON pass keeps of a message: its picture when the asker may
    /// see it and the file has room for it, its writer when no longer here.
    fn found(&self, m: &Model, ch: &Chunk, row: &Row, v: &Json, found: &mut Found, entries: usize) {
        let a = &v["attachment"];
        if let Some(cp) = a["id"].as_str()
            && a.get("gone").is_none()
            && a.get("hidden").is_none()
            && a.get("state").is_none()
            && let Some(t) = ch.types.get(cp)
            && super::pictures::id_ok(cp)
            && entries + found.pictures.len() + 2 < MAX_ENTRIES
        {
            found.pictures.push((cp.to_owned(), ext(t)));
        }
        if row.author_kind == store::PERSON
            && let Some(id) = row.author_id.as_deref()
            && !found.gone.contains_key(id)
            && found.gone.len() < MAX_GONE
            && let Some(g) = super::gone::writer(m, &self.a.home, id, &ch.names)
        {
            found.gone.insert(id.to_owned(), g);
        }
    }

    /// A writer's name as the message shows it: the home's in the asker's
    /// language, at a wall panel the person chosen there, else the person,
    /// under the name the file kept when they are no longer here.
    fn writer(m: &Model, w: &Words, row: &Row, names: &BTreeMap<String, Json>) -> String {
        if row.author_kind == store::HOME {
            return w.home.trim_start_matches('@').to_owned();
        }
        let chosen = row.via.as_ref().and_then(|v| v.get("as")).and_then(Json::as_str);
        let id = chosen.or(row.author_id.as_deref()).unwrap_or_default();
        let name = m
            .people
            .get(id)
            .map(|p| p.name.clone())
            .or_else(|| names.get(id).and_then(|x| x["name"].as_str()).map(str::to_owned))
            .unwrap_or_else(|| w.someone.to_owned());
        match row
            .via
            .as_ref()
            .and_then(|v| v.get("panel_name"))
            .and_then(Json::as_str)
        {
            Some(panel) => format!("{name} ({panel})"),
            None => name,
        }
    }

    /// A message as text, its continuation lines indented; none for one the
    /// asker removed for themselves, a removed one and a line of the
    /// conversation's own.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        m: &Model,
        w: &Words,
        ch: &Chunk,
        row: &Row,
        reply: Option<&Row>,
        hidden: bool,
        v: &Json,
        inside: &BTreeMap<String, &'static str>,
    ) -> Option<String> {
        if hidden || row.is_removed() || row.is_line() {
            return None;
        }
        let mut s = format!(
            "{} {}",
            words::instant(&self.tz, row.at),
            Self::writer(m, w, row, &ch.names)
        );
        // A reply to a removed message says nothing of it.
        if let Some(q) = reply.filter(|q| !q.is_removed()) {
            let line = v["reply"]["line"].as_str().unwrap_or_default();
            s.push_str(&format!(" (↩ {}: {line})", Self::writer(m, w, q, &ch.names)));
        }
        s.push(':');
        let said = row
            .parts
            .as_ref()
            .map(|p| super::body::words(m, &self.r, &self.a.home, &self.a.person, p))
            .unwrap_or_default();
        if !said.trim().is_empty() {
            s.push(' ');
            s.push_str(&said.trim_end().replace('\n', "\n    "));
        }
        let a = &v["attachment"];
        if a.is_object() {
            let shown = match a["id"].as_str().and_then(|cp| inside.get(cp).map(|e| (cp, e))) {
                Some((cp, e)) => format!("pictures/{cp}.{e}"),
                None if a.get("hidden").is_some() => w.camera_hidden.to_owned(),
                None => w.picture.to_owned(),
            };
            s.push_str(&format!(" [{shown}]"));
        }
        s.push('\n');
        Some(s)
    }

    /// The pictures of a conversation the JSON pass found, each a file of
    /// the folder `pictures/`, read a piece at a time; one gone meanwhile is
    /// left out.
    async fn pictures(&self, c: &Conv, out: &mut Out, list: &[(String, &'static str)]) -> Pass {
        let folder = match super::pictures::folder(&self.core.cfg.data_dir, &self.a.home) {
            Ok(f) => f,
            Err(e) => return Pass::Failed(e),
        };
        for (cp, e) in list {
            let path = super::pictures::file(&folder, cp, false);
            let Ok(mut f) = tokio::fs::File::open(&path).await else {
                continue;
            };
            let size = f.metadata().await.map(|x| x.len()).unwrap_or(0);
            let name = format!("{}/pictures/{cp}.{e}", c.folder);
            if !out.zip.room(&name, size) || out.zip.begin(&name, &mut out.buf).is_err() {
                return Pass::Go;
            }
            let mut piece = vec![0u8; PIECE];
            loop {
                match f.read(&mut piece).await {
                    Ok(0) => break,
                    Ok(n) if out.zip.fits(n as u64) => out.write(&piece[..n]),
                    Ok(_) => return Pass::Failed(format!("{name} grew past what a file holds")),
                    Err(x) => return Pass::Failed(format!("{name}: {x}")),
                }
                if !out.send(false).await {
                    return Pass::Stopped;
                }
            }
        }
        Pass::Go
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversations_folder_is_named_as_it_is_read_and_once() {
        let mut used = BTreeSet::new();
        assert_eq!(folder_name("Family", "cv_a", &mut used), "Family");
        assert_eq!(folder_name("family", "cv_b", &mut used), "family (2)");
        assert_eq!(folder_name("Trip: 2026/27?", "cv_c", &mut used), "Trip  2026 27");
        assert_eq!(folder_name(" .. ", "cv_d", &mut used), "cv_d");
        assert_eq!(folder_name("\u{1}\u{2}", "cv_e", &mut used), "cv_e");
        let long = "Ж".repeat(100);
        assert_eq!(folder_name(&long, "cv_f", &mut used).chars().count(), FOLDER);
        // A name of Windows's devices, in any letter case, with or without
        // an extension, gets a `_` before it.
        for (name, folder) in [
            ("CON", "_CON"),
            ("nul", "_nul"),
            ("Aux.txt", "_Aux.txt"),
            ("com1", "_com1"),
            ("LPT9 .x", "_LPT9 .x"),
            ("prn", "_prn"),
        ] {
            assert_eq!(folder_name(name, "cv_g", &mut used), folder, "{name}");
        }
        for name in ["CONS", "COM0", "com10", "LPT", "Connie", "auxiliary"] {
            assert_eq!(folder_name(name, "cv_h", &mut used), name);
        }
        let device = format!("con.{}", "x".repeat(100));
        let f = folder_name(&device, "cv_i", &mut used);
        assert!(f.starts_with("_con.") && f.chars().count() == FOLDER, "{f}");
        assert_eq!(ext("jpeg"), "jpg");
        assert_eq!(ext("png"), "png");
        assert_eq!(ext("webp"), "webp");
    }

    /// The pieces a body gives, each an `Ok` length or an error.
    async fn taken(whole: bool, pieces: &[&'static [u8]]) -> Vec<Result<usize, String>> {
        let (tx, rx) = mpsc::channel(WAITING);
        let flag = Arc::new(AtomicBool::new(false));
        let stream = body(rx, flag.clone());
        for p in pieces {
            tx.send(Ok(Bytes::from_static(p))).await.unwrap();
        }
        if whole {
            flag.store(true, Ordering::SeqCst);
        }
        drop(tx);
        futures_util::StreamExt::collect::<Vec<_>>(stream)
            .await
            .into_iter()
            .map(|x| x.map(|b| b.len()).map_err(|e| e.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_saving_that_ends_before_its_file_is_whole_fails_the_download() {
        // Made whole: its pieces, then its end.
        assert_eq!(taken(true, &[b"ab", b"c"]).await, [Ok(2), Ok(1)]);
        // Ended before (a read failed, or the page took nothing for
        // TAKE_MS): the pieces sent, then an error, never a clean end.
        assert_eq!(
            taken(false, &[b"ab"]).await,
            [Ok(2), Err("the saved file was not made whole".to_owned())]
        );
        assert_eq!(
            taken(false, &[]).await,
            [Err("the saved file was not made whole".to_owned())]
        );
    }
}
