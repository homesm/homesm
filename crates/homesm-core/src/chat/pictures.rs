//! Pictures in chat (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Pictures"): one for a message,
//! from a person or a camera's still that a message of the home carries.
//!
//! - **An upload** (`POST /chat/pictures`): the picture as the page made it
//!   anew and its small form, read as a stream ([`super::form`]), each part
//!   written into a file of its own as it arrives and scanned on the way
//!   ([`super::scan`]): its kind by its first bytes, its size in pixels, no
//!   location or device data. At most [`UPLOADS`] at once in the
//!   installation; at most [`MAX_UNUSED`] unused for a person, each deleted
//!   after [`UNUSED_MS`] unused at the core's minute ([`sweep`]). A message
//!   takes one into it (`attach::take`).
//! - **A camera's still** ([`still`], [`follow`]): the message of the home is
//!   stored at once with its attachment `coming`; the camera's module takes
//!   the still (`camera.snapshot`), which the core fetches from the address
//!   on this machine the module protocol gives, at most [`STILL_BYTES`], a
//!   JPEG copied as a stream without its location or device data; its
//!   arrival, or `no_answer` after [`STILL_MS`], is a change of the message
//!   with its own number. A still left `coming` by a stop, or by arriving
//!   while chat was off (it opens no file then), says `no_answer` at
//!   the next start or when chat is turned on again ([`settle_coming`]).
//! - **Served** (`GET /chat/pictures/{cp}` and `.../small`) only to a member
//!   who may read its message, a camera's still only to one who may see that
//!   camera now (at a wall panel, only when the camera's card is on the
//!   screen the panel shows), with a fixed type, `nosniff`, a policy
//!   that allows nothing and no stored copy; `410` once the keeping time
//!   took it ([`take_away`]), except the small form a still never has.
//!
//! The files are `pictures/<cp>` and `pictures/<cp>.small` in the home's
//! chat folder, each picture's row in the chat file's `picture` table; one
//! being written is `.<cp>.up` (or `.<cp>.small.up`) until it is whole.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, BodyDataStream};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use homesm_base::Cause;
use homesm_base::time::{MINUTE, now_ms};
use http_body_util::{BodyExt, Empty};
use hyper_util::rt::TokioIo;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::api::{ApiError, Auth, Limit, Principal, R, St, created};
use crate::core::{Core, lock};
use crate::db::Dbs;

use super::form::{Ev, Form};
use super::held::Held;
use super::may::{self, Act, Asker, View};
use super::members::{self, Want};
use super::message::{self, Row};
use super::route::{Path as UrlPath, Route, route};
use super::scan::{Copying, Found, Kind, Patch, Refused, Scan};
use super::store;
use super::sync::Changed;

/// A picture from a person, as the page made it anew: at most 512 KiB.
pub const PICTURE_BYTES: u64 = 512 * 1024;
/// ... and 1,600 px on its longer side.
pub const PICTURE_SIDE: u32 = 1600;
/// Its small form: at most 16 KiB ...
pub const SMALL_BYTES: u64 = 16 * 1024;
/// ... and 320 px on its longer side.
pub const SMALL_SIDE: u32 = 320;
/// A camera's still, as its module gave it: at most 2 MiB.
pub const STILL_BYTES: u64 = 2 * 1024 * 1024;
/// An upload's own bytes beside its two pictures: the boundaries and each
/// part's headers.
const FORM_SLACK: u64 = 8 * 1024;
/// The most an upload's body may hold.
pub const MAX_FORM: u64 = PICTURE_BYTES + SMALL_BYTES + FORM_SLACK;
/// Uploads read at once in the installation: each holds two files being
/// written and a connection.
pub const UPLOADS: usize = 2;
/// When they are all taken, the next tries again after this.
pub const UPLOAD_RETRY_S: i64 = 3;
/// Uploads one person keeps unused.
pub const MAX_UNUSED: i64 = 5;
/// An upload unused for this long is deleted.
pub const UNUSED_MS: i64 = 10 * MINUTE;
/// An upload that has not arrived whole by then is refused: an upload
/// holds one of the installation's [`UPLOADS`].
pub const UPLOAD_MS: u64 = 60_000;
/// A camera's still arrives at most this long after its message is
/// stored; then the message says that the camera did not answer.
pub const STILL_MS: u64 = 11_000;
/// Stills taken at once in the installation, each a file being written
/// and a connection to its module; one more says that its camera did not
/// answer.
pub const STILLS: usize = 4;
/// Unused uploads one file deletes at one minute; more go at the next.
pub const SWEEP: i64 = 256;
/// Stills left `coming` by a stop that one file settles at start.
pub const MAX_AT_START: i64 = 1_000;
/// The pieces a picture is served in.
const CHUNK: usize = 64 * 1024;
/// A still that follows its message, until it arrives.
pub const COMING: &str = "coming";
/// A still its camera did not give.
pub const NO_ANSWER: &str = "no_answer";

/// The installation's gates of pictures (`Core::chat_readers.pictures`):
/// uploads and stills taken at once.
#[derive(Debug)]
pub struct Gates {
    uploads: Semaphore,
    stills: Semaphore,
}

impl Default for Gates {
    fn default() -> Self {
        Gates {
            uploads: Semaphore::new(UPLOADS),
            stills: Semaphore::new(STILLS),
        }
    }
}

impl Gates {
    /// Uploads that may begin now, for tests.
    pub fn uploads_free(&self) -> usize {
        self.uploads.available_permits()
    }
    /// Every upload's place, held by a test.
    #[cfg(test)]
    pub fn hold_uploads(&self) -> Vec<tokio::sync::SemaphorePermit<'_>> {
        (0..UPLOADS)
            .filter_map(|_| self.uploads.try_acquire().ok())
            .collect()
    }
    /// Every still's place, held by a test.
    #[cfg(test)]
    pub fn hold_stills(&self) -> Vec<tokio::sync::SemaphorePermit<'_>> {
        (0..STILLS)
            .filter_map(|_| self.stills.try_acquire().ok())
            .collect()
    }
}

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Post, "/chat/pictures", upload),
    route!(Get, "/chat/pictures/{cp}", picture),
    route!(Get, "/chat/pictures/{cp}/small", small),
];

/// A picture's id as chat makes it (`cp_`, docs/contracts/api.md,
/// "Conventions").
pub fn id_ok(s: &str) -> bool {
    s.strip_prefix("cp_").is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A home's pictures: `chat/<home>/pictures/`.
pub fn folder(dir: &Path, home: &str) -> Result<PathBuf, String> {
    Ok(crate::db::chat_dir(dir, home)?.join("pictures"))
}

/// A picture's file, or its small form's.
pub fn file(folder: &Path, cp: &str, small: bool) -> PathBuf {
    folder.join(if small {
        format!("{cp}.small")
    } else {
        cp.to_owned()
    })
}

/// A picture's file while it is written.
fn temp(folder: &Path, cp: &str, small: bool) -> PathBuf {
    folder.join(if small {
        format!(".{cp}.small.up")
    } else {
        format!(".{cp}.up")
    })
}

/// Deletes the files of pictures that went (removed with their message,
/// taken by the keeping time), once the step that let them go is on the
/// disk.
pub fn unlink(folder: &Path, cps: &[String]) {
    for cp in cps {
        for small in [false, true] {
            let p = file(folder, cp, small);
            if let Err(e) = std::fs::remove_file(&p)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("chat: a picture's file was not deleted: {}: {e}", p.display());
            }
        }
    }
}

/// Files that go when it is dropped: what an upload or a still wrote, when
/// it does not end as a picture kept.
struct Unlink(Vec<PathBuf>);

impl Unlink {
    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Unlink {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn too_large(field: &str, msg: impl Into<String>) -> ApiError {
    let mut e = ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", msg);
    e.field = Some(field.to_owned());
    e
}

fn refused(field: &str, r: Refused) -> ApiError {
    ApiError::invalid(field, r.why())
}

/// A picture that is not there, or not the asker's to see: never whether
/// it exists.
fn not_found() -> ApiError {
    ApiError::not_found("picture")
}

/// The room all of chat may take on the disk (a tenth of the
/// disk and 1 GiB, new pictures refused first, `storage_low`), counted by
/// the night ([`super::night::room`]).
fn room(core: &Arc<Core>, home: &str, bytes: u64) -> Result<(), ApiError> {
    super::night::room(core, home, bytes, true, now_ms())
}

// ------------------------------------------------------------------ an upload

/// The two parts of an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Picture,
    Small,
}

impl Which {
    fn field(self) -> &'static str {
        match self {
            Which::Picture => "/picture",
            Which::Small => "/small",
        }
    }
    fn bytes(self) -> u64 {
        match self {
            Which::Picture => PICTURE_BYTES,
            Which::Small => SMALL_BYTES,
        }
    }
    fn side(self) -> u32 {
        match self {
            Which::Picture => PICTURE_SIDE,
            Which::Small => SMALL_SIDE,
        }
    }
}

/// One part being written.
struct Writing {
    which: Which,
    file: tokio::fs::File,
    scan: Scan,
    bytes: u64,
}

/// One part written whole.
#[derive(Debug, Clone, Copy)]
struct Part {
    found: Found,
    bytes: u64,
}

/// An upload received: its two parts in their places, deleted unless kept.
struct Received {
    picture: Part,
    small: Part,
    files: Unlink,
}

/// What an upload's door let in, before its body is read: the asker, its
/// form's boundary, one of the installation's [`UPLOADS`], held while the
/// body is read, the time it came and its home's pictures folder.
struct Door<'a> {
    a: Asker,
    boundary: String,
    _gate: tokio::sync::SemaphorePermit<'a>,
    now: i64,
    folder: PathBuf,
}

/// The judgements an upload meets on its headers, before its body is
/// read: the person's rights there (a wall panel's among them), the form,
/// its announced length, two at once in the installation, the disk's room
/// and a person's five unused, with chat on.
async fn door<'a>(
    core: &'a Arc<Core>,
    p: &Principal,
    headers: &HeaderMap,
    announced: Option<u64>,
) -> Result<Door<'a>, ApiError> {
    let a = Asker::of(core, p)?;
    may::may(&a, &Act::Upload, None)?;
    let boundary = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(super::form::boundary)
        .ok_or_else(|| ApiError::invalid("", "a multipart/form-data body with `picture` and `small`"))?;
    if past_bound(announced) {
        return Err(too_large(
            "",
            "a picture is at most 512 KiB and its small form 16 KiB",
        ));
    }
    let Ok(gate) = core.chat_readers.pictures.uploads.try_acquire() else {
        let mut e = ApiError::limit_reached(Limit::ChatUploads, "2 pictures are uploaded at once already");
        e.retry_after_s = Some(UPLOAD_RETRY_S);
        return Err(e);
    };
    room(core, &a.home, MAX_FORM)?;
    let now = now_ms();
    let person = a.person.clone();
    // Before its bytes are kept: a person at the limit keeps nothing more.
    members::on_file(core, &a.home, Want::Make, move |on| {
        unused_room(&on.file.conn, &person, now)
    })
    .await?
    .ok_or_else(ApiError::chat_off)?;
    let folder = folder(&core.cfg.data_dir, &a.home).map_err(ApiError::internal)?;
    Ok(Door {
        a,
        boundary,
        _gate: gate,
        now,
        folder,
    })
}

/// Whether an upload's announced length passes [`MAX_FORM`]: it is
/// refused on its headers alone, its body left unread.
fn past_bound(announced: Option<u64>) -> bool {
    announced.is_some_and(|n| n > MAX_FORM)
}

/// `POST /chat/pictures`. A refusal made at its door, before the body is
/// read, is answered once the rest of the body is read, as one made
/// while it is read is ([`received`]), so that the page reads the answer
/// whole (a `429` with its `retry_after_s` among them): only a body
/// announced past [`MAX_FORM`] is left unread. [`Auth`]'s refusals of a
/// session (the person's hours, the home network, a browser's changing
/// request without its header) are such refusals too; a request with no
/// session (`401`) is refused on its headers alone.
async fn upload(State(core): St, auth: Result<Auth, ApiError>, headers: HeaderMap, body: Body) -> R {
    let announced = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let at_door = match auth {
        Ok(Auth(p)) => door(&core, &p, &headers, announced).await,
        Err(e) if e.status == StatusCode::UNAUTHORIZED => return Err(e),
        Err(e) => Err(e),
    };
    let d = match at_door {
        Ok(d) => d,
        Err(e) => {
            if !past_bound(announced) {
                read_out(body, UPLOAD_MS).await;
            }
            return Err(e);
        }
    };
    let (a, now) = (d.a, d.now);
    let cp = super::ids::picture();
    let got = received(body, &d.boundary, &d.folder, &cp, UPLOAD_MS).await?;
    let (person, cp2, pic, sm) = (a.person.clone(), cp.clone(), got.picture, got.small);
    members::on_file(&core, &a.home, Want::Make, move |on| {
        let conn = &on.file.conn;
        if let Err(e) = unused_room(conn, &person, now)? {
            return Ok(Err(e));
        }
        conn.execute(
            "INSERT INTO picture (id, kind, type, by, at, bytes, width, height, small, small_type)
             VALUES (?1, 'person', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                cp2,
                pic.found.kind.as_str(),
                person,
                now,
                pic.bytes as i64,
                pic.found.width,
                pic.found.height,
                sm.bytes as i64,
                sm.found.kind.as_str()
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(Ok(()))
    })
    .await?
    .ok_or_else(ApiError::chat_off)?;
    got.files.keep();
    super::night::added(&core, &a.home, pic.bytes.saturating_add(sm.bytes));
    created(json!({ "id": cp, "width": pic.found.width, "height": pic.found.height }))
}

/// Whether a person may keep one more unused upload at `now`.
fn unused_room(conn: &Connection, person: &str, now: i64) -> Result<Result<(), ApiError>, String> {
    let n: i64 = conn
        .prepare_cached("SELECT count(*) FROM picture WHERE conversation IS NULL AND by = ?1 AND at > ?2")
        .map_err(|e| e.to_string())?
        .query_row(params![person, now - UNUSED_MS], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if n >= MAX_UNUSED {
        return Ok(Err(ApiError::limit_reached(
            Limit::ChatUploads,
            "you keep 5 pictures uploaded and not yet sent: send one, or wait 10 minutes",
        )));
    }
    Ok(Ok(()))
}

/// [`receive`] within `within_ms` ([`UPLOAD_MS`]): an upload not whole by
/// then is refused, and what it wrote goes. A refusal of what came is
/// answered once the rest of the body is read, within [`MAX_FORM`] and the
/// same time, and kept nowhere, so that the page reads the answer whole:
/// only a body past the bound is left unread, as one
/// announced past it is refused on its headers alone. A body that stopped
/// arriving ([`crate::serving::BODY_IDLE`] without a part, as the core's
/// listeners and the relay give it up) is answered `408 body_stopped` at
/// once, as every body of the API is: nothing more of it is waited for.
async fn received(
    body: Body,
    boundary: &str,
    folder: &Path,
    cp: &str,
    within_ms: u64,
) -> Result<Received, ApiError> {
    let until = tokio::time::Instant::now() + Duration::from_millis(within_ms);
    let mut stream = body.into_data_stream();
    let mut total: u64 = 0;
    let got = tokio::time::timeout_at(until, receive(&mut stream, &mut total, boundary, folder, cp))
        .await
        .map_err(|_| ApiError::bad_request("the upload did not arrive whole within a minute"))?;
    if let Err(e) = &got
        && e.code != STOPPED
    {
        let _ = tokio::time::timeout_at(until, rest(&mut stream, total)).await;
    }
    got
}

/// The body of an upload refused at its door, read and kept nowhere within
/// `within_ms` ([`UPLOAD_MS`]) and [`MAX_FORM`]: one that stops arriving
/// ends it as the core's listeners give it up
/// ([`crate::serving::BODY_IDLE`] without a part).
async fn read_out(body: Body, within_ms: u64) {
    let mut stream = body.into_data_stream();
    let _ = tokio::time::timeout(Duration::from_millis(within_ms), rest(&mut stream, 0)).await;
}

/// The code of a refusal of a body that stopped arriving ([`ApiError::body`]).
const STOPPED: &str = "body_stopped";

/// Reads what is left of a refused upload's body without keeping it, while
/// it stays within [`MAX_FORM`] with the `total` read before.
async fn rest(stream: &mut BodyDataStream, mut total: u64) {
    while total <= MAX_FORM {
        match stream.next().await {
            Some(Ok(chunk)) => total += chunk.len() as u64,
            _ => return,
        }
    }
}

/// Reads an upload's body, each part into its file as it arrives, scanned
/// on the way; both in their places once whole. `total` is what it read.
async fn receive(
    stream: &mut BodyDataStream,
    total: &mut u64,
    boundary: &str,
    folder: &Path,
    cp: &str,
) -> Result<Received, ApiError> {
    let io = |e: std::io::Error| ApiError::internal(format!("chat: a picture's file: {e}"));
    tokio::fs::create_dir_all(folder).await.map_err(io)?;
    let mut files = Unlink(Vec::new());
    let mut form = Form::new(boundary);
    let mut cur: Option<Writing> = None;
    let (mut picture, mut small): (Option<Part>, Option<Part>) = (None, None);
    'read: while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ApiError::body(&e, format!("the upload broke off: {e}")))?;
        *total += chunk.len() as u64;
        if *total > MAX_FORM {
            return Err(too_large(
                cur.as_ref().map_or("", |w| w.which.field()),
                "a picture is at most 512 KiB and its small form 16 KiB",
            ));
        }
        for ev in form.feed(&chunk).map_err(|e| ApiError::invalid("", e))? {
            match ev {
                Ev::Part(name) => {
                    let which = match name.as_str() {
                        "picture" => Which::Picture,
                        "small" => Which::Small,
                        _ => return Err(ApiError::invalid("", "only the parts picture and small")),
                    };
                    let had = match which {
                        Which::Picture => picture.is_some(),
                        Which::Small => small.is_some(),
                    };
                    if had || cur.as_ref().is_some_and(|w| w.which == which) {
                        return Err(ApiError::invalid(which.field(), "one of each"));
                    }
                    let path = temp(folder, cp, which == Which::Small);
                    files.0.push(path.clone());
                    let file = tokio::fs::File::create(&path).await.map_err(io)?;
                    cur = Some(Writing {
                        which,
                        file,
                        scan: Scan::new(),
                        bytes: 0,
                    });
                }
                Ev::Data(d) => {
                    let Some(w) = cur.as_mut() else {
                        return Err(ApiError::internal("chat: a form's data outside a part"));
                    };
                    w.bytes += d.len() as u64;
                    if w.bytes > w.which.bytes() {
                        return Err(too_large(
                            w.which.field(),
                            match w.which {
                                Which::Picture => "a picture is at most 512 KiB",
                                Which::Small => "a picture's small form is at most 16 KiB",
                            },
                        ));
                    }
                    w.scan.feed(&d).map_err(|r| refused(w.which.field(), r))?;
                    w.file.write_all(&d).await.map_err(io)?;
                }
                Ev::PartEnd => {
                    let Some(mut w) = cur.take() else {
                        return Err(ApiError::internal("chat: a form's part ended twice"));
                    };
                    let field = w.which.field();
                    let found = std::mem::take(&mut w.scan)
                        .finish()
                        .map_err(|r| refused(field, r))?;
                    if found.side() > w.which.side() {
                        return Err(too_large(
                            field,
                            match w.which {
                                Which::Picture => "a picture is at most 1,600 px on its longer side",
                                Which::Small => "a picture's small form is at most 320 px on its longer side",
                            },
                        ));
                    }
                    w.file.sync_all().await.map_err(io)?;
                    let part = Some(Part {
                        found,
                        bytes: w.bytes,
                    });
                    match w.which {
                        Which::Picture => picture = part,
                        Which::Small => small = part,
                    }
                }
                Ev::End => break 'read,
            }
        }
    }
    if !form.done() {
        return Err(ApiError::invalid("", "the form ends before its last boundary"));
    }
    let picture = picture.ok_or_else(|| ApiError::invalid("/picture", "the picture is missing"))?;
    let small = small.ok_or_else(|| ApiError::invalid("/small", "its small form is missing"))?;
    // Into their places: a picture's file is whole or not there.
    let mut kept = Unlink(Vec::new());
    for s in [false, true] {
        let to = file(folder, cp, s);
        tokio::fs::rename(temp(folder, cp, s), &to).await.map_err(io)?;
        kept.0.push(to);
    }
    drop(files);
    Ok(Received {
        picture,
        small,
        files: kept,
    })
}

// ------------------------------------------------------------------ serving

#[derive(Debug, Default, Deserialize)]
struct PanelQ {
    #[serde(default)]
    panel: Option<String>,
}

/// `GET /chat/pictures/{cp}`.
async fn picture(State(core): St, Auth(p): Auth, UrlPath(cp): UrlPath<String>, Query(q): Query<PanelQ>) -> R {
    serve(&core, &p, &cp, q.panel.as_deref(), false).await
}

/// `GET /chat/pictures/{cp}/small`.
async fn small(State(core): St, Auth(p): Auth, UrlPath(cp): UrlPath<String>, Query(q): Query<PanelQ>) -> R {
    serve(&core, &p, &cp, q.panel.as_deref(), true).await
}

/// A picture as its row and its conversation say it is, for one asker.
struct Shown {
    view: View,
    kind: Kind,
    small: Option<Kind>,
    /// A camera's still: the camera (device, part).
    camera: Option<(String, String)>,
    coming: bool,
    gone: bool,
}

/// A picture of a conversation the asker is a member of, from their start
/// on; `not_found` for anything else.
async fn shown(core: &Arc<Core>, a: &Asker, cp: &str) -> Result<Shown, ApiError> {
    let (me, cp) = (a.person.clone(), cp.to_owned());
    members::on_file(core, &a.home, Want::Make, move |on| {
        let conn = &on.file.conn;
        type PicRow = (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            bool,
        );
        let row: Option<PicRow> = conn
            .prepare_cached(
                "SELECT type, small_type, camera, conversation, place, state, coalesce(gone, 0) <> 0
                 FROM picture WHERE id = ?1",
            )
            .map_err(|e| e.to_string())?
            .query_row([&cp], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((kind, small, camera, Some(cv), Some(place), state, gone)) = row else {
            return Ok(Err(not_found()));
        };
        let Some(l) = store::load(conn, &cv)? else {
            return Ok(Err(not_found()));
        };
        let view = View::of(&l, on.roster, &me);
        let start = l.person(&me).and_then(|m| m.start).unwrap_or(0);
        let Some(kind) = Kind::parse(&kind) else {
            return Ok(Err(not_found()));
        };
        if !view.member || place < start {
            return Ok(Err(not_found()));
        }
        Ok(Ok(Shown {
            view,
            kind,
            small: small.as_deref().and_then(Kind::parse),
            camera: camera.as_deref().and_then(camera_of),
            coming: state.as_deref() == Some(COMING),
            gone,
        }))
    })
    .await?
    .ok_or_else(not_found)
}

/// The camera a still's row or attachment names.
fn camera_of(s: &str) -> Option<(String, String)> {
    let v: Json = serde_json::from_str(s).ok()?;
    camera_in(&v)
}

fn camera_in(v: &Json) -> Option<(String, String)> {
    Some((
        v.get("device")?.as_str()?.to_owned(),
        v.get("part")?.as_str()?.to_owned(),
    ))
}

/// The keys under which a layer hides what the layers before it, and it
/// itself, put on the screen: `hide`, of cards and of an order; `hidden`
/// and `hidden_rooms` in a layer of format 1, which is read as stored.
const HIDES: [&str; 3] = ["hide", "hidden", "hidden_rooms"];

/// Whether an id names a device: its first card (`d_x`) or one of its
/// parts' (`d_x/part`).
fn names(id: &str, device: &str) -> bool {
    id == device || id.strip_prefix(device).is_some_and(|rest| rest.starts_with('/'))
}

/// What a layer holds in its layout for a wall panel: its own
/// (`screens.panel`) when it has one, in place of the rest; else the rest,
/// its layouts for other kinds of screen left out.
fn panel_layout(layer: &Json) -> Vec<(&str, &Json)> {
    let l = layer.pointer("/screens/panel").unwrap_or(layer);
    l.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| *k != "screens")
                .map(|(k, v)| (k.as_str(), v))
                .collect()
        })
        .unwrap_or_default()
}

/// What a value holds, each under its key (an array's under none).
fn held(v: &Json) -> Vec<(&str, &Json)> {
    match v {
        Json::Array(a) => a.iter().map(|x| ("", x)).collect(),
        Json::Object(o) => o.iter().map(|(k, x)| (k.as_str(), x)).collect(),
        _ => Vec::new(),
    }
}

/// Every id a layout hides, wherever it hides it (cards, rooms, pages): at
/// most what two saved layers hold, each of at most
/// [`crate::screen::MAX_BYTES`].
fn hidden_in(what: &[(&str, &Json)], out: &mut BTreeSet<String>) {
    for (k, x) in what {
        if HIDES.contains(k) {
            out.extend(
                x.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                    .map(str::to_owned),
            );
        } else {
            hidden_in(&held(x), out);
        }
    }
}

/// Whether what a layout holds names a device's card that is not hidden:
/// a card in its place (`d_x`, `d_x/part`) or a card that names it,
/// anywhere but in what is hidden (a hidden card by its id, a hidden room's
/// or page's changes under its key) and in the lists of what is hidden.
fn names_device(what: &[(&str, &Json)], device: &str, hidden: &BTreeSet<String>) -> bool {
    what.iter().any(|(k, x)| {
        if HIDES.contains(k) || hidden.contains(*k) {
            return false;
        }
        match x {
            Json::String(s) => names(s, device) && !hidden.contains(s),
            // A card hidden by its id.
            _ => {
                !x.get("id")
                    .and_then(Json::as_str)
                    .is_some_and(|id| hidden.contains(id))
                    && names_device(&held(x), device, hidden)
            }
        }
    })
}

/// Whether a camera's card is on the screen a wall panel shows (A59):
/// the panel's own layer (`own`) or the home's layer saved for
/// everyone names it, each by its layout for a wall panel, less what the
/// panel's layer, or the home's layer itself, hides: the panel's hides
/// count against both, the home's against what the home's names, since
/// the panel's layer goes over it. A card of the camera hidden by its id is
/// hidden wherever it stands. `None` where neither layer is saved: the page
/// makes the screen. No screen is made or merged.
fn on_screen(own: Option<&Json>, home: Option<&Json>, device: &str) -> Option<bool> {
    if own.is_none() && home.is_none() {
        return None;
    }
    // A panel's layer that cannot be read may hide anything: none shows.
    if own.is_some_and(|l| !l.is_object()) {
        return Some(false);
    }
    let own = own.map(panel_layout);
    let mut hidden = BTreeSet::new();
    if let Some(l) = &own {
        hidden_in(l, &mut hidden);
    }
    let named = |l: &[(&str, &Json)], hidden: &BTreeSet<String>| {
        !hidden.iter().any(|h| names(h, device)) && names_device(l, device, hidden)
    };
    if own.as_deref().is_some_and(|l| named(l, &hidden)) {
        return Some(true);
    }
    Some(home.map(panel_layout).is_some_and(|l| {
        hidden_in(&l, &mut hidden);
        named(&l, &hidden)
    }))
}

/// Whether a camera's card is on the screen a wall panel of the home shows
/// ([`on_screen`]); `None` when no layer makes that screen. A panel that is
/// no panel of the home shows none. The core reads the saved layers; a
/// home's layer that cannot be read counts as one that names nothing, a
/// panel's as one that hides everything.
pub(crate) fn on_panel_screen(
    dbs: &Dbs,
    home: &str,
    panel: &str,
    device: &str,
) -> Result<Option<bool>, String> {
    if crate::panels::read(&dbs.home, panel)?.is_none_or(|x| x.home != home) {
        return Ok(Some(false));
    }
    let layer = |owner: &str| -> Result<Option<Json>, String> {
        let doc: Option<String> = dbs
            .home
            .query_row(
                "SELECT document FROM screen WHERE home = ?1 AND owner = ?2",
                params![home, owner],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(doc.map(|d| serde_json::from_str::<Json>(&d).unwrap_or(Json::Null)))
    };
    let own = layer(&format!("panel:{panel}"))?;
    let everyone = layer("home")?;
    Ok(on_screen(own.as_ref(), everyone.as_ref(), device))
}

/// Whether the asker may see a camera's still now: they may see the
/// camera, and at a wall panel the camera's card is on the screen the panel
/// shows ([`on_panel_screen`]); where no layer makes that screen, every
/// camera the sign-in may see.
async fn sees(
    core: &Arc<Core>,
    a: &Asker,
    camera: &(String, String),
    panel: Option<&str>,
) -> Result<bool, ApiError> {
    let (device, part) = camera;
    if !may::sees_camera(&lock(&core.model), &a.home, &a.person, device, part) {
        return Ok(false);
    }
    let Some(panel) = panel else {
        return Ok(true);
    };
    let (home, panel, device) = (a.home.clone(), panel.to_owned(), device.clone());
    let shown = core
        .db
        .call(move |dbs| on_panel_screen(dbs, &home, &panel, &device))
        .await?;
    Ok(shown.unwrap_or(true))
}

async fn serve(core: &Arc<Core>, p: &Principal, cp: &str, panel: Option<&str>, small: bool) -> R {
    let a = Asker::of(core, p)?;
    may::before(&a, &Act::Open)?;
    if !id_ok(cp) {
        return Err(not_found());
    }
    let s = shown(core, &a, cp).await?;
    let seen = match &s.camera {
        Some(c) => Some(sees(core, &a, c, panel).await?),
        None => None,
    };
    // A conversation one is not in is a picture not found, never that it
    // exists.
    may::may(&a, &Act::Picture { seen }, Some(&s.view))
        .map_err(|e| if e.code == "not_member" { not_found() } else { e })?;
    // The small form of a camera's still, which has none, is not there
    // whether or not the keeping time took the still.
    if small && s.camera.is_some() {
        return Err(ApiError::not_found("small form: a camera's still has none"));
    }
    if s.gone {
        return Err(ApiError::new(
            StatusCode::GONE,
            "not_found",
            "picture no longer kept",
        ));
    }
    if s.coming {
        return Err(not_found());
    }
    let kind = if small {
        s.small
            .ok_or_else(|| ApiError::not_found("small form: a camera's still has none"))?
    } else {
        s.kind
    };
    let folder = folder(&core.cfg.data_dir, &a.home).map_err(ApiError::internal)?;
    let path = file(&folder, cp, small);
    let f = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("chat: a picture's file is not there: {}: {e}", path.display());
            return Err(not_found());
        }
    };
    let len = f
        .metadata()
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .len();
    let body = futures_util::stream::unfold(Some(f), |f| async move {
        let mut f = f?;
        let mut buf = vec![0u8; CHUNK];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(Bytes::from(buf)), Some(f)))
            }
            Err(e) => Some((Err(e), None)),
        }
    });
    Ok(served(Body::from_stream(body), kind.mime(), len))
}

/// A picture as an answer: a download with its fixed type that a browser
/// never runs, and that nothing on its way keeps.
pub(crate) fn served(body: Body, mime: &'static str, len: u64) -> Response {
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    // No stored copy: a picture removed or taken away leaves none in a
    // browser.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    r
}

// ------------------------------------------------------------------ a camera's still

/// A camera's still that follows a message of the home
/// (`write::HomeDraft::still`): the camera part it is taken from, and the
/// cause its command is sent with, the run's.
#[derive(Debug, Clone, PartialEq)]
pub struct Still {
    pub device: String,
    pub part: String,
    pub cause: Cause,
}

/// What a step's message of the home needs for its camera's picture
/// (`homesm_rules::Output::Message`: its `picture` and its `cause`), as
/// `HomeDraft::still` holds it. The message's key is the draft's own: a
/// step a restart runs again finds the message it stored and takes no
/// second still.
pub fn still(camera: Option<(String, String)>, cause: &Cause) -> Option<Still> {
    camera.map(|(device, part)| Still {
        device,
        part,
        cause: cause.clone(),
    })
}

/// In the step that stores a message of the home with a still: the still's
/// row, `coming`, and the message's attachment that says so.
pub fn coming(conn: &Connection, cv: &str, place: i64, s: &Still, now: i64) -> Result<Json, String> {
    let cp = super::ids::picture();
    let camera = json!({ "device": s.device, "part": s.part });
    conn.execute(
        "INSERT INTO picture (id, kind, type, at, bytes, camera, conversation, place, state)
         VALUES (?1, 'camera', 'jpeg', ?2, 0, ?3, ?4, ?5, ?6)",
        params![cp, now, camera.to_string(), cv, place, COMING],
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({ "kind": "picture", "from": "camera", "state": COMING, "id": cp, "camera": camera }))
}

/// A message of the home was stored with a still `coming`: the camera
/// takes it, and its arrival (or its camera not answering within
/// [`STILL_MS`]) is a change of the message with its own number. Returns at
/// once.
pub fn follow(core: &Arc<Core>, home: &str, row: &Row, still: Still) {
    follow_within(core, home, row, still, STILL_MS);
}

/// [`follow`], the still given `within_ms` from now (a test's shorter
/// deadline).
pub fn follow_within(core: &Arc<Core>, home: &str, row: &Row, still: Still, within_ms: u64) {
    let Some(cp) = row
        .attachment
        .as_ref()
        .filter(|a| a.get("state").and_then(Json::as_str) == Some(COMING))
        .and_then(|a| a.get("id"))
        .and_then(Json::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let (core, home, cv, place) = (core.clone(), home.to_owned(), row.conversation.clone(), row.place);
    tokio::spawn(async move {
        let (got, files) = take_still(&core, &home, &cp, &still, within_ms).await;
        if let Err(why) = &got {
            tracing::info!("chat: a camera's still did not come: {why}");
        }
        let bytes = got.as_ref().map_or(0, |(_, b)| *b);
        match arrived(&core, &home, &cv, place, &cp, got.ok()).await {
            // Only a still that is kept takes chat's share of the disk: not
            // one whose message went, nor one that came while chat was off.
            Ok(true) => super::night::added(&core, &home, bytes),
            Ok(false) => {}
            Err(e) => tracing::warn!("chat: a camera's still was not settled: {}", e.message),
        }
        drop(files);
    });
}

/// The still's address on this machine, as the module protocol gives it
/// (`http://127.0.0.1:<port>/p/<token>.jpg`, the token 32 characters): its
/// port and path; nothing else is fetched.
pub fn address_of(a: &str) -> Option<(u16, String)> {
    let rest = a.strip_prefix("http://127.0.0.1:")?;
    let (port, path) = rest.split_once('/')?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|p| *p != 0)?;
    let token = path.strip_prefix("p/")?.strip_suffix(".jpg")?;
    (token.len() == 32 && token.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| (port, format!("/{path}")))
}

/// Ends the connection's task when the fetch is over.
struct Drive(tokio::task::JoinHandle<()>);

impl Drop for Drive {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Takes a camera's still within `within_ms` ([`STILL_MS`]): its file
/// `.<cp>.up` whole, and the guard that deletes it unless it is moved into
/// its place.
async fn take_still(
    core: &Arc<Core>,
    home: &str,
    cp: &str,
    s: &Still,
    within_ms: u64,
) -> (Result<(Found, u64), String>, Unlink) {
    let folder = match folder(&core.cfg.data_dir, home) {
        Ok(f) => f,
        Err(e) => return (Err(e), Unlink(Vec::new())),
    };
    let tmp = temp(&folder, cp, false);
    let files = Unlink(vec![tmp.clone()]);
    let Ok(_gate) = core.chat_readers.pictures.stills.try_acquire() else {
        return (Err(format!("{STILLS} stills are taken at once already")), files);
    };
    // At the installation's cap new pictures are refused first, a still
    // among them.
    if room(core, home, STILL_BYTES).is_err() {
        return (Err("chat's share of the disk is full".to_owned()), files);
    }
    let r = tokio::time::timeout(Duration::from_millis(within_ms), async {
        let address = crate::messaging::take_picture(core, home, &s.device, &s.part, &s.cause)
            .await
            .ok_or_else(|| "the camera gave no picture".to_owned())?;
        let (port, path) =
            address_of(&address).ok_or_else(|| "not a still's address on this machine".to_owned())?;
        fetch(port, &path, &tmp).await
    })
    .await
    .unwrap_or_else(|_| Err(format!("the camera did not answer within {within_ms} ms")));
    (r, files)
}

/// A still on its way from its module ([`open`]): read piece by piece, a
/// JPEG of at most [`STILL_BYTES`], without its location or device data (its
/// APP1 blocks of Exif and XMP, `scan::Copying`), no other byte changed. The
/// one way the core reads a still: a conversation's into its file
/// ([`fetch`]), a camera card's into memory ([`crate::stills`]).
pub(crate) struct Coming {
    body: hyper::body::Incoming,
    copy: Copying,
    /// The bytes read.
    n: u64,
    /// The length the module gave, at most [`STILL_BYTES`].
    pub(crate) announced: Option<u64>,
    _drive: Drive,
}

/// A request to a module's address of a still ([`address_of`]), on a
/// connection of its own.
async fn request(
    port: u16,
    path: &str,
    method: hyper::Method,
) -> Result<(hyper::Response<hyper::body::Incoming>, Drive), String> {
    let stream = tokio::net::TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|e| format!("the camera's module cannot be reached: {e}"))?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    let drive = Drive(tokio::spawn(async move {
        let _ = conn.await;
    }));
    let request = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, format!("127.0.0.1:{port}"))
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(|e| e.to_string())?;
    let res = sender.send_request(request).await.map_err(|e| e.to_string())?;
    Ok((res, drive))
}

/// Asks a still's module for it, once: its answer must be a JPEG of at most
/// [`STILL_BYTES`], by what it says of itself.
pub(crate) async fn open(port: u16, path: &str) -> Result<Coming, String> {
    let (res, drive) = request(port, path, hyper::Method::GET).await?;
    if res.status() != StatusCode::OK {
        return Err(format!("the module answered {}", res.status()));
    }
    let jpeg = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"image/jpeg"));
    if !jpeg {
        return Err("the module's answer is no JPEG".into());
    }
    let announced = res
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if announced.is_some_and(|n| n > STILL_BYTES) {
        return Err("the still is larger than 2 MiB".into());
    }
    Ok(Coming {
        body: res.into_body(),
        copy: Copying::new(),
        n: 0,
        announced,
        _drive: drive,
    })
}

/// Lets a module's still go now that it was read (`DELETE`): one that
/// does not know this keeps it for its ten minutes.
pub(crate) async fn let_go(port: u16, path: &str) {
    if let Err(e) = request(port, path, hyper::Method::DELETE).await {
        tracing::debug!("a still was not let go at its module: {e}");
    }
}

impl Coming {
    /// The next bytes of the still, put at the end of `out`: at most a piece
    /// and the few bytes held back before. False once all of it was read.
    pub(crate) async fn next(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        while let Some(frame) = self.body.frame().await {
            let frame = frame.map_err(|e| format!("the still broke off: {e}"))?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            self.n += data.len() as u64;
            if self.n > STILL_BYTES {
                return Err("the still is larger than 2 MiB".into());
            }
            self.copy.feed(&data, out).map_err(Refused::why)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// The end of the still, put at the end of `out`: what the picture is,
    /// and the bytes to write again, each at its place in the whole.
    pub(crate) fn finish(self, out: &mut Vec<u8>) -> Result<(Found, Vec<Patch>), String> {
        let (found, patches) = self.copy.finish(out).map_err(Refused::why)?;
        if found.kind != Kind::Jpeg {
            return Err("the still is no JPEG".into());
        }
        Ok((found, patches))
    }
}

/// Fetches a still from its module once, into the file `into`, as a stream
/// ([`Coming`]). Answers what it is and the bytes kept.
async fn fetch(port: u16, path: &str, into: &Path) -> Result<(Found, u64), String> {
    let mut coming = open(port, path).await?;
    let io = |e: std::io::Error| e.to_string();
    let mut file = tokio::fs::File::create(into).await.map_err(io)?;
    // What goes into the file of each piece.
    let mut out: Vec<u8> = Vec::new();
    let mut kept: u64 = 0;
    while coming.next(&mut out).await? {
        file.write_all(&out).await.map_err(io)?;
        kept += out.len() as u64;
        out.clear();
    }
    let (found, patches) = coming.finish(&mut out)?;
    file.write_all(&out).await.map_err(io)?;
    kept += out.len() as u64;
    for (at, bytes) in patches {
        file.seek(std::io::SeekFrom::Start(at)).await.map_err(io)?;
        file.write_all(&bytes).await.map_err(io)?;
    }
    file.sync_all().await.map_err(io)?;
    Ok((found, kept))
}

/// A still that came, or did not: its row and its message's attachment, in
/// the step that changes the message.
fn settled(conn: &Connection, cp: &str, was: &Json, got: Option<(Found, u64)>) -> Result<Json, String> {
    let mut att = was.clone();
    let Some(o) = att.as_object_mut() else {
        return Err("chat: an attachment that is no object".into());
    };
    o.remove("state");
    match got {
        Some((found, bytes)) => {
            conn.execute(
                "UPDATE picture SET state = NULL, bytes = ?2, width = ?3, height = ?4 WHERE id = ?1",
                params![cp, bytes as i64, found.width, found.height],
            )
            .map_err(|e| e.to_string())?;
            o.insert("width".into(), json!(found.width));
            o.insert("height".into(), json!(found.height));
        }
        None => {
            conn.execute("DELETE FROM picture WHERE id = ?1", [cp])
                .map_err(|e| e.to_string())?;
            o.remove("id");
            o.insert("state".into(), json!(NO_ANSWER));
        }
    }
    Ok(att)
}

/// Changes a message whose still is `coming`: the still in its place, or
/// `no_answer`; one change with its own number. A message removed
/// meanwhile, or no longer waiting for this still, is left as it is. After
/// chat was turned off it opens no chat file: the still stays `coming`
/// (its file goes with the caller's guard), and is settled `no_answer` when
/// chat is turned on again ([`settle_coming`]). Answers whether the
/// still is kept: only then do its bytes count in chat's share of the disk.
async fn arrived(
    core: &Arc<Core>,
    home: &str,
    cv: &str,
    place: i64,
    cp: &str,
    got: Option<(Found, u64)>,
) -> Result<bool, ApiError> {
    let folder = folder(&core.cfg.data_dir, home).map_err(ApiError::internal)?;
    let (cv, cp) = (cv.to_owned(), cp.to_owned());
    let kept = members::on_file(core, home, Want::WhileOn, move |on| {
        let Some(row) = message::at_place(&on.file.conn, &cv, place)? else {
            return Ok(Ok(false));
        };
        let Some(was) = row.attachment.filter(|a| {
            row.removed.is_none()
                && a.get("state").and_then(Json::as_str) == Some(COMING)
                && a.get("id").and_then(Json::as_str) == Some(cp.as_str())
        }) else {
            return Ok(Ok(false));
        };
        let to = file(&folder, &cp, false);
        let got = got.filter(|_| std::fs::rename(temp(&folder, &cp, false), &to).is_ok());
        let r = members::step(&mut *on.file, &cv, |conn, held| {
            let att = settled(conn, &cp, &was, got)?;
            message::set_json(conn, &cv, place, "attachment", Some(&att))?;
            message::touch(conn, held, &cv, place).map(Ok)
        });
        if !matches!(r, Ok(Ok(_))) && got.is_some() {
            let _ = std::fs::remove_file(&to);
        }
        let Ok(n) = r? else {
            return Ok(Ok(false));
        };
        on.notes.messages.push(Changed {
            conversation: cv.clone(),
            seq: n,
            place,
            only: None,
        });
        Ok(Ok(got.is_some()))
    })
    .await?;
    Ok(kept.unwrap_or(false))
}

/// At start (`started`, the clock before the core answers anything, or
/// the end of time while the clock was never set): a still a stop left
/// `coming` before it will not come; each says `no_answer` as a change of
/// its message, in every home with chat on.
pub async fn at_start(core: &Arc<Core>, started: i64) {
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.chat
            .homes
            .iter()
            .filter(|(_, h)| h.settings.on)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for home in homes {
        settle_coming(core, &home, started).await;
    }
}

/// The stills of a home's chat file left `coming` that were stored before
/// `before` will not come: each says `no_answer`, a change of its message
/// with its own number, at most [`MAX_AT_START`] at a time (the rest at the
/// next start or turn-on), in one step for each conversation. Run at a
/// start ([`at_start`]), and when chat is turned on again in the home, for
/// the stills that arrived while it was off and opened no file. Only
/// while chat is on: no file is opened when chat was turned off meanwhile.
/// Answers how many were settled.
pub async fn settle_coming(core: &Arc<Core>, home: &str, before: i64) -> usize {
    let Ok(folder) = folder(&core.cfg.data_dir, home) else {
        return 0;
    };
    let r = members::on_file(core, home, Want::WhileOn, move |on| {
        let list: Vec<(String, String, i64)> = {
            let mut st = on
                .file
                .conn
                .prepare(
                    "SELECT id, conversation, place FROM picture
                     WHERE state = ?1 AND at < ?2 AND conversation IS NOT NULL LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![COMING, before, MAX_AT_START], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
        };
        let n = list.len();
        let mut by_cv: std::collections::BTreeMap<String, Vec<(String, i64)>> = Default::default();
        for (cp, cv, place) in list {
            by_cv.entry(cv).or_default().push((cp, place));
        }
        for (cv, stills) in by_cv {
            let mut was = Vec::with_capacity(stills.len());
            for (_, place) in &stills {
                was.push(
                    message::at_place(&on.file.conn, &cv, *place)?
                        .filter(|r| r.removed.is_none())
                        .and_then(|r| r.attachment),
                );
            }
            let r = members::step(&mut *on.file, &cv, |conn, held| {
                let mut seqs = Vec::new();
                for ((cp, place), was) in stills.iter().zip(&was) {
                    match was {
                        Some(was) => {
                            let att = settled(conn, cp, was, None)?;
                            message::set_json(conn, &cv, *place, "attachment", Some(&att))?;
                            seqs.push((message::touch(conn, held, &cv, *place)?, *place));
                        }
                        None => {
                            conn.execute("DELETE FROM picture WHERE id = ?1", [cp])
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                Ok(Ok(seqs))
            })?;
            if let Ok(seqs) = r {
                for (seq, place) in seqs {
                    on.notes.messages.push(Changed {
                        conversation: cv.clone(),
                        seq,
                        place,
                        only: None,
                    });
                }
            }
            // Its file being written, and one a stop left in its place
            // before the step that keeps it was on the disk.
            for (cp, _) in &stills {
                let _ = std::fs::remove_file(temp(&folder, cp, false));
                unlink(&folder, std::slice::from_ref(cp));
            }
        }
        Ok(Ok(n))
    })
    .await;
    match r {
        Ok(Some(n)) => {
            if n > 0 {
                tracing::info!(
                    "chat: {n} camera stills left coming in {home} say that the camera did not answer"
                );
            }
            n
        }
        Ok(None) => 0,
        Err(e) => {
            tracing::warn!(
                "chat: the stills left coming in {home} were not settled: {}",
                e.message
            );
            0
        }
    }
}

// ------------------------------------------------------------------ the core's minute

/// At the core's minute, at `now`: in every open chat file, the uploads
/// unused for [`UNUSED_MS`] are deleted with their files, at most [`SWEEP`]
/// in a file. Answers the homes whose file still holds an unused upload: it
/// stays open until that goes, so that an upload is deleted on time.
pub fn sweep(dbs: &mut Dbs, now: i64) -> BTreeSet<String> {
    let dir = dbs.dir.clone();
    let mut keep = BTreeSet::new();
    for (home, f) in dbs.chat_files() {
        let r = (|| -> Result<bool, String> {
            let e = |x: rusqlite::Error| x.to_string();
            let gone: Vec<String> = {
                let mut st = f
                    .conn
                    .prepare_cached("SELECT id FROM picture WHERE conversation IS NULL AND at <= ?1 LIMIT ?2")
                    .map_err(e)?;
                let rows = st
                    .query_map(params![now - UNUSED_MS, SWEEP], |r| r.get(0))
                    .map_err(e)?;
                rows.collect::<rusqlite::Result<_>>().map_err(e)?
            };
            if !gone.is_empty() {
                // One step for the file, its pictures' files once it is on
                // the disk.
                let tx = f.conn.unchecked_transaction().map_err(e)?;
                for cp in &gone {
                    tx.execute("DELETE FROM picture WHERE id = ?1", [cp]).map_err(e)?;
                }
                tx.commit().map_err(e)?;
                unlink(&folder(&dir, home)?, &gone);
            }
            let left: Option<i64> = f
                .conn
                .prepare_cached("SELECT 1 FROM picture WHERE conversation IS NULL LIMIT 1")
                .map_err(e)?
                .query_row([], |r| r.get(0))
                .optional()
                .map_err(e)?;
            Ok(left.is_some())
        })();
        match r {
            Ok(true) => {
                keep.insert(home.clone());
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("chat: {home}'s unused uploads were not deleted: {e}"),
        }
    }
    keep
}

/// Chat is turned off in a home: its uploads not yet used, which nothing
/// can use while it is off, are deleted with their files, before its file
/// closes.
pub fn drop_unused(dbs: &mut Dbs, home: &str, now: i64) {
    let Ok(folder) = folder(&dbs.dir, home) else {
        return;
    };
    let r = (|| -> Result<(), String> {
        let Some(f) = dbs.chat(home, crate::db::ChatOpen::Existing, now)? else {
            return Ok(());
        };
        let e = |x: rusqlite::Error| x.to_string();
        let gone: Vec<String> = {
            let mut st = f
                .conn
                .prepare_cached("SELECT id FROM picture WHERE conversation IS NULL")
                .map_err(e)?;
            let rows = st.query_map([], |r| r.get(0)).map_err(e)?;
            rows.collect::<rusqlite::Result<_>>().map_err(e)?
        };
        f.conn
            .execute("DELETE FROM picture WHERE conversation IS NULL", [])
            .map_err(e)?;
        unlink(&folder, &gone);
        Ok(())
    })();
    if let Err(e) = r {
        tracing::warn!("chat: {home}'s unused uploads were not deleted: {e}");
    }
}

// ------------------------------------------------------------------ the keeping time

/// A picture the keeping time takes away (the night's part), in
/// a step of the night: its row stays, marked gone, so that it answers
/// `410`; its message says "picture no longer kept" (`ChatAttachment.gone`)
/// as a change with its own number, which the caller puts into
/// `Notes::messages`. Its files are deleted with [`unlink`] once the step
/// is on the disk. `None` for a picture that is no message's (an unused
/// upload, which the minute deletes), still `coming`, or gone already.
pub fn take_away(conn: &Connection, held: &mut Held, cp: &str) -> Result<Option<Changed>, String> {
    let e = |x: rusqlite::Error| x.to_string();
    /// Its conversation, place, state and whether it is gone.
    type Kept = (Option<String>, Option<i64>, Option<String>, bool);
    let row: Option<Kept> = conn
        .query_row(
            "SELECT conversation, place, state, coalesce(gone, 0) <> 0 FROM picture WHERE id = ?1",
            [cp],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(e)?;
    let Some((Some(cv), Some(place), None, false)) = row else {
        return Ok(None);
    };
    conn.execute(
        "UPDATE picture SET gone = 1, bytes = 0, small = NULL WHERE id = ?1",
        [cp],
    )
    .map_err(e)?;
    let Some(m) = message::at_place(conn, &cv, place)? else {
        return Ok(None);
    };
    let Some(mut att) = m.attachment.filter(|_| m.removed.is_none()) else {
        return Ok(None);
    };
    if let Some(o) = att.as_object_mut() {
        for k in ["small", "width", "height"] {
            o.remove(k);
        }
        o.insert("gone".into(), json!(true));
    }
    message::set_json(conn, &cv, place, "attachment", Some(&att))?;
    let seq = message::touch(conn, held, &cv, place)?;
    Ok(Some(Changed {
        conversation: cv,
        seq,
        place,
        only: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::scan::tests::{jpeg, png};
    use homesm_base::CauseBy;

    /// The head of a module's answer of `ct`, with its length when given;
    /// without one the body ends with the connection.
    fn ok(ct: &str, len: Option<u64>) -> String {
        let len = len
            .map(|n| format!("Content-Length: {n}\r\n"))
            .unwrap_or_default();
        format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\n{len}Connection: close\r\n\r\n")
    }

    /// Answers the first request on this machine's loopback address with
    /// `head` and `body`, as a module serves its still: the port.
    async fn answer_once(head: String, body: Vec<u8>) -> u16 {
        let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let (mut got, mut buf) = (Vec::new(), [0u8; 1024]);
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&body).await;
            let _ = s.shutdown().await;
        });
        port
    }

    /// A JPEG of more than 2 MiB whose structure holds: comments of 64 KiB
    /// after its start.
    fn big_jpeg() -> Vec<u8> {
        let j = jpeg(10, 10, None);
        let mut out = j[..2].to_vec();
        while out.len() as u64 <= STILL_BYTES {
            out.extend_from_slice(&[0xFF, 0xFE, 0xFF, 0xFF]);
            out.extend_from_slice(&[b'c'; 65_533]);
        }
        out.extend_from_slice(&j[2..]);
        out
    }

    #[tokio::test]
    async fn a_still_is_kept_without_its_location_or_device_data_and_checked_as_an_upload_is() {
        let dir = std::env::temp_dir().join(format!("homesm-still-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let into = dir.join(".cp_x.up");
        let path = format!("/p/{}.jpg", "a".repeat(32));
        let good = jpeg(160, 120, None);
        let port = answer_once(ok("image/jpeg", Some(good.len() as u64)), good.clone()).await;
        let (found, n) = fetch(port, &path, &into).await.unwrap();
        assert_eq!(
            (found.kind, found.width, found.height, n),
            (Kind::Jpeg, 160, 120, good.len() as u64)
        );
        assert_eq!(std::fs::read(&into).unwrap(), good, "no byte changed");
        // A camera's Exif and XMP are left out as it is copied, every other
        // byte as the module gave it, with or without a length.
        let exif = jpeg(160, 120, Some(b"Exif\0\0MM\0*\0\0\0\x08GPS 51.51 -0.13"));
        let xmp = jpeg(
            160,
            120,
            Some(b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>Cam 3</x:xmpmeta>"),
        );
        for (what, still, len) in [
            ("Exif", &exif, Some(exif.len() as u64)),
            ("XMP", &xmp, Some(xmp.len() as u64)),
            ("Exif, no length", &exif, None),
        ] {
            let port = answer_once(ok("image/jpeg", len), still.clone()).await;
            let (found, n) = fetch(port, &path, &into).await.unwrap();
            assert_eq!(
                (found.width, found.height, n),
                (160, 120, good.len() as u64),
                "{what}"
            );
            assert_eq!(
                std::fs::read(&into).unwrap(),
                good,
                "{what}: the block alone left out"
            );
        }
        let big = big_jpeg();
        let png = png(10, 10, &[]);
        let not_there = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        // What is not kept, and why.
        let cases: Vec<(&str, String, Vec<u8>, &str)> = vec![
            (
                "over 2 MiB as announced",
                ok("image/jpeg", Some(STILL_BYTES + 1)),
                Vec::new(),
                "larger than 2 MiB",
            ),
            (
                "over 2 MiB as it comes",
                ok("image/jpeg", None),
                big,
                "larger than 2 MiB",
            ),
            (
                "a PNG called a JPEG",
                ok("image/jpeg", Some(png.len() as u64)),
                png.clone(),
                "no JPEG",
            ),
            (
                "another type",
                ok("image/png", Some(png.len() as u64)),
                png,
                "no JPEG",
            ),
            ("a still no longer there", not_there.to_owned(), Vec::new(), "404"),
        ];
        for (what, head, body, why) in cases {
            let port = answer_once(head, body).await;
            let e = fetch(port, &path, &into).await.unwrap_err();
            assert!(e.contains(why), "{what}: {e}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_upload_not_whole_within_its_time_is_refused_and_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("homesm-upload-{}", homesm_base::ids::random(8)));
        let folder = dir.join("pictures");
        let (boundary, whole) =
            crate::chat::form::tests::body(&[("picture", &jpeg(10, 10, None)), ("small", &jpeg(5, 5, None))]);
        // Half of it comes, then nothing more: a page that stalls.
        let half = Bytes::from(whole[..whole.len() / 2].to_vec());
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(half)])
            .chain(futures_util::stream::pending());
        let t0 = std::time::Instant::now();
        let r = received(Body::from_stream(stream), &boundary, &folder, "cp_slow", 200).await;
        let e = r.err().unwrap();
        assert_eq!(e.code, "bad_request", "{}", e.message);
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
        // Whole within its time: kept in its place.
        let r = received(Body::from(whole), &boundary, &folder, "cp_fast", 2_000).await;
        let got = r.unwrap();
        assert_eq!((got.picture.found.width, got.small.found.width), (10, 5));
        assert!(file(&folder, "cp_fast", false).exists() && file(&folder, "cp_fast", true).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A body that stops arriving, as the core's listeners and the relay give
    /// it up ([`crate::serving::Paced`], its time set short as the serving
    /// tests set it): `408 body_stopped` once nothing came for that time,
    /// well within the upload's minute, with nothing more of the body waited
    /// for (reading the rest would wait the same time again), and nothing
    /// left behind.
    #[tokio::test]
    async fn an_upload_whose_body_stops_is_answered_body_stopped_at_once() {
        const IDLE: Duration = Duration::from_secs(2);
        let dir = std::env::temp_dir().join(format!("homesm-upload-{}", homesm_base::ids::random(8)));
        let folder = dir.join("pictures");
        let (boundary, whole) =
            crate::chat::form::tests::body(&[("picture", &jpeg(10, 10, None)), ("small", &jpeg(5, 5, None))]);
        let half = Bytes::from(whole[..whole.len() / 2].to_vec());
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(half)])
            .chain(futures_util::stream::pending());
        let paced = Body::new(crate::serving::Paced::new(Body::from_stream(stream), IDLE));
        let t0 = std::time::Instant::now();
        let e = received(paced, &boundary, &folder, "cp_stopped", UPLOAD_MS)
            .await
            .err()
            .unwrap();
        let took = t0.elapsed();
        assert_eq!(
            (e.status, e.code),
            (StatusCode::REQUEST_TIMEOUT, "body_stopped"),
            "{}",
            e.message
        );
        assert!(
            e.message.starts_with("the request's body stopped arriving"),
            "{}",
            e.message
        );
        assert!(took >= IDLE && took < IDLE + IDLE * 3 / 4, "{took:?}");
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A body given in pieces of 4 KiB, counting the bytes taken from it.
    fn counted(whole: Vec<u8>) -> (Body, Arc<std::sync::atomic::AtomicUsize>) {
        let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = taken.clone();
        let pieces: Vec<Bytes> = whole.chunks(4 * 1024).map(Bytes::copy_from_slice).collect();
        let stream = futures_util::stream::iter(pieces).map(move |b| {
            t.fetch_add(b.len(), std::sync::atomic::Ordering::Relaxed);
            Ok::<_, std::io::Error>(b)
        });
        (Body::from_stream(stream), taken)
    }

    #[tokio::test]
    async fn a_refused_upload_is_answered_once_its_body_is_read_and_one_past_the_bound_is_left() {
        let dir = std::env::temp_dir().join(format!("homesm-upload-{}", homesm_base::ids::random(8)));
        let folder = dir.join("pictures");
        let taken = std::sync::atomic::Ordering::Relaxed;
        // A picture of 520 KiB beside its small form: a form within the
        // bound, refused once the picture passes its 512 KiB, its rest read.
        let data = vec![0u8; 520 * 1024];
        let big = png(10, 10, &[(b"IDAT", data.as_slice())]);
        let (boundary, whole) =
            crate::chat::form::tests::body(&[("picture", &big), ("small", &png(10, 10, &[]))]);
        assert!(whole.len() as u64 <= MAX_FORM);
        let n = whole.len();
        let (body, read) = counted(whole);
        let e = received(body, &boundary, &folder, "cp_big", 2_000)
            .await
            .err()
            .unwrap();
        assert_eq!((e.code, e.field.as_deref()), ("too_large", Some("/picture")));
        assert_eq!(read.load(taken), n, "the whole body was read before the answer");
        // Another type, refused at its first bytes: the rest read as well.
        let (boundary, whole) =
            crate::chat::form::tests::body(&[("picture", &[b'G'; 64 * 1024]), ("small", &png(10, 10, &[]))]);
        let n = whole.len();
        let (body, read) = counted(whole);
        let e = received(body, &boundary, &folder, "cp_gif", 2_000)
            .await
            .err()
            .unwrap();
        assert_eq!((e.code, e.field.as_deref()), ("invalid", Some("/picture")));
        assert_eq!(read.load(taken), n);
        // A form past the bound as it comes (no length announced): read no
        // further than the bound and one piece.
        let data = vec![0u8; 2 * 1024 * 1024];
        let huge = png(10, 10, &[(b"IDAT", data.as_slice())]);
        let (boundary, whole) =
            crate::chat::form::tests::body(&[("small", &png(10, 10, &[])), ("picture", &huge)]);
        let (body, read) = counted(whole);
        let e = received(body, &boundary, &folder, "cp_huge", 2_000)
            .await
            .err()
            .unwrap();
        assert_eq!(e.code, "too_large");
        let r = read.load(taken) as u64;
        assert!(r > MAX_FORM && r <= MAX_FORM + 4 * 1024, "{r}");
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_still_beyond_those_taken_at_once_is_not_taken() {
        let h = crate::api::tests::home().await;
        let core = &h.core;
        let held = core.chat_readers.pictures.hold_stills();
        assert_eq!(held.len(), STILLS);
        let s = still(
            Some(("d_door".into(), "main".into())),
            &Cause::new(CauseBy::Rule, "op_run_x"),
        )
        .unwrap();
        let (r, _files) = take_still(core, "p_home", "cp_x", &s, STILL_MS).await;
        assert!(r.unwrap_err().contains("at once"));
        drop(held);
    }

    #[test]
    fn a_panel_layer_shows_a_camera_only_where_a_card_names_it() {
        for (layer, shown) in [
            (
                json!({ "places": { "p_home": { "add": [{ "id": "d_door/main" }] } } }),
                true,
            ),
            (
                json!({ "places": { "p_home": { "add": [{ "id": "c_cam", "type": "camera", "device": "d_door", "part": "main" }] } } }),
                true,
            ),
            (
                json!({ "places": { "p_home": { "change": { "d_door/main": { "type": "camera", "device": "d_door", "part": "main" } } } } }),
                true,
            ),
            // Hidden is not on its screen, nor another device whose id
            // begins the same.
            (
                json!({ "places": { "p_home": { "hide": ["d_door/main"] } } }),
                false,
            ),
            (json!({ "pages": { "hide": ["d_door"] } }), false),
            (
                json!({ "places": { "p_home": { "add": [{ "id": "d_doorbell/main" }] } } }),
                false,
            ),
            (json!({}), false),
        ] {
            assert_eq!(on_screen(Some(&layer), None, "d_door"), Some(shown), "{layer}");
            assert_eq!(on_screen(None, Some(&layer), "d_door"), Some(shown), "{layer}");
        }
    }

    #[test]
    fn a_camera_is_on_a_panels_screen_where_either_layer_names_it_less_what_the_panel_hides() {
        let door = json!({ "favourites": ["d_door/main"] });
        let clock = json!({ "places": { "p_home": { "add": [{ "id": "c_clock1", "type": "clock" }] } } });
        let card = json!({ "places": { "p_hall": { "add": [{ "id": "c_cam", "type": "camera", "device": "d_door", "part": "main" }] } } });
        let shown = |own: Option<&Json>, home: Option<&Json>| on_screen(own, home, "d_door");
        // Neither layer saved: the page makes the screen.
        assert_eq!(shown(None, None), None);
        // Either layer naming it is enough: the panel's own layer
        // holding only a clock does not take the home's doorbell away.
        assert_eq!(shown(None, Some(&door)), Some(true));
        assert_eq!(shown(Some(&door), None), Some(true));
        assert_eq!(shown(Some(&clock), Some(&door)), Some(true));
        assert_eq!(shown(Some(&door), Some(&clock)), Some(true));
        assert_eq!(
            shown(Some(&clock), None),
            Some(false),
            "a saved layer that names it not"
        );
        assert_eq!(shown(Some(&clock), Some(&clock)), Some(false));
        // Less what the panel's layer hides: the camera's card by its id
        // (wherever it stands), a card of the home's by its id, or the room
        // the home's puts it in.
        let hides = |what: Json| json!({ "places": { "p_home": { "hide": what } } });
        assert_eq!(
            shown(Some(&hides(json!(["d_door/main"]))), Some(&door)),
            Some(false)
        );
        assert_eq!(shown(Some(&hides(json!(["d_door"]))), Some(&door)), Some(false));
        assert_eq!(
            shown(Some(&hides(json!(["d_doorbell"]))), Some(&door)),
            Some(true),
            "another device"
        );
        assert_eq!(shown(Some(&hides(json!(["c_cam"]))), Some(&card)), Some(false));
        assert_eq!(
            shown(Some(&json!({ "rooms": { "hide": ["p_hall"] } })), Some(&card)),
            Some(false)
        );
        assert_eq!(
            shown(Some(&json!({ "rooms": { "hide": ["p_kitchen"] } })), Some(&card)),
            Some(true)
        );
        // What the home's layer hides itself is not on the screen either:
        // its card by its id, the camera's card or its room, also
        // beside a panel's layer that names it not.
        let mut hidden_card = card.clone();
        hidden_card["places"]["p_hall"]["hide"] = json!(["c_cam"]);
        assert_eq!(shown(None, Some(&hidden_card)), Some(false));
        assert_eq!(shown(Some(&clock), Some(&hidden_card)), Some(false));
        let mut hidden_door = door.clone();
        hidden_door["places"] = json!({ "p_home": { "hide": ["d_door/main"] } });
        assert_eq!(shown(None, Some(&hidden_door)), Some(false));
        assert_eq!(shown(Some(&clock), Some(&hidden_door)), Some(false));
        let mut hidden_room = card.clone();
        hidden_room["rooms"] = json!({ "hide": ["p_hall"] });
        assert_eq!(shown(Some(&clock), Some(&hidden_room)), Some(false));
        // The panel's own layer goes over the home's: a card it names is on
        // its screen whatever the home's hides.
        assert_eq!(shown(Some(&door), Some(&hidden_door)), Some(true));
        // Each by its layout for a wall panel: in place of the rest when it
        // has one; another kind's layout is not the panel's.
        let panel_only = json!({ "screens": { "panel": { "favourites": ["d_door/main"] } } });
        let phone_only = json!({ "screens": { "phone": { "favourites": ["d_door/main"] } } });
        let rest_only =
            json!({ "favourites": ["d_door/main"], "screens": { "panel": { "favourites": [] } } });
        for (layer, on) in [(&panel_only, true), (&phone_only, false), (&rest_only, false)] {
            assert_eq!(shown(Some(layer), None), Some(on), "own {layer}");
            assert_eq!(shown(None, Some(layer)), Some(on), "home's {layer}");
            assert_eq!(
                shown(Some(&clock), Some(layer)),
                Some(on),
                "home's beside the panel's {layer}"
            );
        }
        // What the panel hides in its layout for a wall panel counts; what
        // it hides only for a phone does not.
        let hides_on_panel =
            json!({ "screens": { "panel": { "places": { "p_home": { "hide": ["d_door/main"] } } } } });
        let hides_on_phone =
            json!({ "screens": { "phone": { "places": { "p_home": { "hide": ["d_door/main"] } } } } });
        assert_eq!(shown(Some(&hides_on_panel), Some(&door)), Some(false));
        assert_eq!(shown(Some(&hides_on_phone), Some(&door)), Some(true));
        // A layer that cannot be read names nothing; the panel's, whose
        // hides are not known, takes the home's doorbell away too.
        assert_eq!(shown(Some(&Json::Null), None), Some(false));
        assert_eq!(shown(None, Some(&Json::Null)), Some(false));
        assert_eq!(shown(Some(&Json::Null), Some(&door)), Some(false));
        assert_eq!(shown(Some(&door), Some(&Json::Null)), Some(true));
    }
}
