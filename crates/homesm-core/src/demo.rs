//! Demo mode, `homesm --demo` (architecture.md, A59; docs/running.md, "A
//! public demo"): a simulated home anyone may look at and no one may change.
//!
//! - Every request is a guest's, with no sign-in: it is judged as the demo
//!   home's first person, or as another of the people its story lets
//!   visitors look as, whom the cookie [`SEEN_AS`] names ([`Demo::visitor`]).
//! - A door stands in front of all of it: only a browser that did some work,
//!   and in a preview knows the shared password, gets further (door.rs).
//! - One rule says what the demo refuses ([`refusal`], [`tool_refusal`]),
//!   with one problem code, [`CODE`]. It is asked where requests come in:
//!   by [`guard`], a layer over every route of the core's listener, and by
//!   the MCP server before a tool runs, whose transport is one `POST`.
//! - In the home of a story a visitor tries its lights, blinds, scenes and
//!   the like, by a short list (tried.rs), and the home is put back after.
//! - Only the simulated module starts, and the core reaches nothing outside
//!   this machine (host.rs, maps.rs, radar.rs).
//! - The home is made when the data folder is empty ([`start`]), in the
//!   API's own requests: from a story, a folder of files beside the program
//!   (story.rs, maker.rs), or, where there is none, from the small home
//!   built in (home.rs). The folder is marked before anything else is
//!   written there, and `--demo` opens no other; a home whose making did not
//!   finish is made again (folder.rs).
//! - The story is told in English. What it is in other languages stands in
//!   files beside it, which the core only hands out (texts.rs).
//! - Visitors together have a limit of requests and of event connections,
//!   and each address a part of it.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use homesm_base::time::now_ms;
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Limit};
use crate::core::{Core, TokenRec, lock};
use crate::model::{Model, Rights};
use crate::ws::{Counted, Open};

mod anew;
mod cities;
pub mod days;
pub mod door;
mod folder;
mod home;
mod maker;
mod past;
mod story;
mod texts;
mod tried;
mod when;

pub(crate) use folder::kept;
use folder::mark;
pub use folder::prepare_folder;
pub use maker::{Making, to_make};

/// The problem code of everything the demo refuses.
pub const CODE: &str = "not_in_demo";
/// The one module that starts in a demo.
pub const MODULE: &str = "sim";
/// The cookie that names the person a visitor looks as, by id. It proves
/// nothing and gives nothing but the view of one of the story's `visitors`.
pub const SEEN_AS: &str = "homesm_demo_as";
/// Event connections open at once, all visitors' together.
pub const MAX_CONNECTIONS: usize = 200;
/// Those of one address: a family or an office behind it, some ten people
/// with three or four pages open each. A hidden page keeps its own.
pub const EACH_CONNECTIONS: usize = 40;
/// Files of the energy's hours made at once (energy/export.rs), each of
/// which may hold a thread while its reader is slow.
pub const MAX_EXPORTS: usize = 2;
/// Requests to the API, the event connection and the MCP server, all
/// visitors' together: so many at once, then one more in so long.
const REQUESTS: door::Rate = (1200, Duration::from_millis(10));
/// Those of one address, a fifth of them in the long run. A page that opens
/// makes some 60, and one more looked at some three: ten people behind one
/// address who open the demo together are within it.
const REQUESTS_EACH: door::Rate = (600, Duration::from_millis(50));
/// The work one replay of a rule may take (replay.rs), and how many of an
/// address's requests it counts for: six at once, then one in five seconds.
/// One runs at a time.
pub const REPLAY_MS: u128 = 2_000;
const REPLAY_REQUESTS: u32 = 100;
/// What one address may say on its event connections, together: so many
/// messages and topics at once, then one more in so long. A page that opens
/// sends some 8 messages that name 18 topics, and whoever looks at every
/// page of the app after it some 80 of both: thirty pages of one family
/// opened together, and ten people who then go through all of them, are
/// within it. All together have no limit: strangers would use it up, and
/// everyone's connections would end.
const SAID_EACH: door::Rate = (1500, Duration::from_millis(20));
/// What must be left of it for another connection to open: a page's first
/// subscriptions. One that ended because too much was said is not opened
/// again before, and a page that is refused waits longer each time.
const SAID_TO_OPEN: u32 = 100;
/// How long the simulated module may take to start and to list its devices
/// while the home is made.
const MODULE_WAIT: Duration = Duration::from_secs(60);

/// What a demo made from a story keeps of it (`home.db`, `meta`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// Whom a visitor may look as, by id; the first when they choose nobody.
    pub visitors: Vec<String>,
    /// The scene that puts each home back after visitors tried things: the
    /// home and the scene's id.
    pub rest: Vec<(String, String)>,
    /// How long after the last thing they tried, in seconds.
    pub rest_after_s: u32,
    /// When each person last did something in the story, by id.
    pub acted: BTreeMap<String, i64>,
    /// When the home was made, and visitors came: what the activity holds of
    /// people from then on is theirs ([`anew`]).
    pub opened: i64,
}

/// The people a request may be judged as, each with the token it is.
#[derive(Default)]
struct People {
    first: String,
    tokens: BTreeMap<String, TokenRec>,
}

/// What a core in demo mode keeps.
#[derive(Default)]
pub struct Demo {
    /// What stands in front of it; none with `--demo-open`.
    door: Option<door::Door>,
    people: Mutex<People>,
    /// The demo home was made from a story, which has chat to read; the
    /// small home built in has none.
    story: AtomicBool,
    /// A story is being told: the home is made in its past ([`maker`]).
    making: AtomicBool,
    /// The home is not there yet for visitors: it is being opened or made
    /// ([`start`]).
    not_there: AtomicBool,
    kept: Mutex<Kept>,
    /// The event connections open now, by whom they are counted for
    /// ([`tried::counted_for`]).
    open: Arc<Open>,
    /// The files of the energy's hours being made now.
    exports: Arc<Open>,
    /// What visitors may still ask and say.
    limits: Mutex<Limits>,
    /// What visitors tried in the home of a story ([`tried`]).
    tried: tried::Tried,
    /// Since when the home is there for visitors, in this run of the program.
    since: AtomicI64,
    /// The story in other languages, once read ([`Demo::told_in`]).
    texts: std::sync::OnceLock<texts::Texts>,
    /// The cities a visitor can choose, when the story's folder has them.
    cities: std::sync::OnceLock<cities::Cities>,
    /// When a visitor last asked for anything.
    asked: Mutex<Option<tokio::time::Instant>>,
}

/// What visitors may still ask of a demo.
struct Limits {
    /// Requests to the API, the event connection and the MCP server.
    requests: door::Counted,
    /// Messages on event connections, and the topics they name.
    said: door::Counted,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            requests: door::Counted::new(REQUESTS_EACH, Some(REQUESTS)),
            said: door::Counted::new(SAID_EACH, None),
        }
    }
}

/// The place of a visitor's event connection among all, theirs until it is
/// dropped, and whom what is said on it is counted for.
pub(crate) struct Place {
    who: u64,
    _open: Counted,
}

/// What may still pass now, `per_second` more each second and at most
/// `at_once`; full before the first.
#[derive(Debug)]
struct Budget {
    per_second: f64,
    at_once: f64,
    /// What was left, and when that was counted.
    left: Option<(f64, i64)>,
}

impl Budget {
    fn new(per_second: f64, at_once: u32) -> Budget {
        Budget {
            per_second,
            at_once: f64::from(at_once),
            left: None,
        }
    }

    /// After how many seconds `n` are there; none when they are now.
    fn wait(&mut self, now: i64, n: u32) -> Option<i64> {
        let (left, at) = self.left.unwrap_or((self.at_once, now));
        let left = (left + (now - at).max(0) as f64 * self.per_second / 1000.0).min(self.at_once);
        self.left = Some((left, now));
        let missing = f64::from(n) - left;
        (missing > 0.0).then(|| ((missing / self.per_second).ceil() as i64).max(1))
    }

    /// Takes `n`, which are there.
    fn take(&mut self, n: u32) {
        if let Some((left, _)) = &mut self.left {
            *left = (*left - f64::from(n)).max(0.0);
        }
    }
}

/// The values of a request's cookies of this name.
fn cookies<'a>(headers: &'a HeaderMap, name: &'a str) -> impl Iterator<Item = &'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(move |kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name).then_some(v)
        })
}

/// The person a request's cookies name to be looked as.
fn seen_as(headers: &HeaderMap) -> Option<&str> {
    cookies(headers, SEEN_AS).next()
}

impl Demo {
    /// A demo as the core opens it, behind `door`: `kept` of a home made
    /// from a story.
    pub(crate) fn of(kept: Option<Kept>, door: Option<door::Door>) -> Demo {
        Demo {
            door,
            story: AtomicBool::new(kept.is_some()),
            kept: Mutex::new(kept.unwrap_or_default()),
            ..Demo::default()
        }
    }

    /// The session a visitor has: the person their cookie names, when the
    /// story lets visitors look as them, else the first. No credential is
    /// asked or read. While the home is made every request is the maker's
    /// own, which names whoever asks in the story.
    pub fn visitor(&self, headers: &HeaderMap) -> Option<TokenRec> {
        let people = lock(&self.people);
        seen_as(headers)
            .and_then(|p| people.tokens.get(p))
            .or_else(|| people.tokens.get(&people.first))
            .cloned()
    }

    /// The person a visitor is by default, once there is one.
    fn first(&self) -> Option<String> {
        Some(lock(&self.people).first.clone()).filter(|p| !p.is_empty())
    }

    /// Whether the home has chat, to read: one made from a story.
    pub fn has_chat(&self) -> bool {
        self.story.load(Ordering::Relaxed)
    }

    /// Whether a story is being told now.
    pub fn making(&self) -> bool {
        self.making.load(Ordering::Relaxed)
    }

    /// Since when the home is there for visitors: `System`'s `demo_since`.
    pub fn since(&self) -> i64 {
        self.since.load(Ordering::Relaxed)
    }

    /// Reads what stands beside the story in its folder, its other languages
    /// and the cities of its visitors: of `given` (`--demo-story`), else
    /// beside the program, as the story itself.
    pub fn told_in(&self, exe: &Path, given: Option<&Path>) {
        if let Some(folder) = maker::folder_of(exe, given) {
            let _ = self.texts.set(texts::Texts::read(&folder));
            if let Some(cities) = cities::Cities::beside(&folder) {
                let _ = self.cities.set(cities);
            }
        }
    }

    /// Whether a visitor can choose a city: `System`'s `demo_cities`.
    pub fn has_cities(&self) -> bool {
        self.cities.get().is_some()
    }

    /// The other languages of the story the home was made from.
    fn texts(&self) -> Option<&texts::Texts> {
        self.texts.get().filter(|_| self.has_chat())
    }

    /// `System`'s `demo_texts`.
    pub fn languages(&self) -> Option<Json> {
        self.texts()?.named()
    }

    /// Counts a request of `who` at `now`, which counts for `n`, or says
    /// after how many seconds it is within their limit and the visitors'
    /// together.
    fn admit(&self, now: i64, who: u64, n: u32) -> Result<(), i64> {
        let requests = &mut lock(&self.limits).requests;
        if let Some(wait) = requests.wait(now, who, n) {
            return Err(wait);
        }
        requests.count(now, who, n);
        Ok(())
    }

    /// A place for an event connection of whoever asks from `peer` with
    /// these headers, theirs until it is dropped. It is taken before the
    /// connection is opened, so that of many asked for at once no more pass.
    pub(crate) fn place(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Result<Place, ApiError> {
        let who = tried::counted_from(peer, headers);
        if let Some(wait) = lock(&self.limits).said.wait_own(now_ms(), who, SAID_TO_OPEN) {
            return Err(too_many("too much was said on event connections", wait));
        }
        let open = Counted::within(&self.open, &who.to_string(), EACH_CONNECTIONS, MAX_CONNECTIONS)
            .ok_or_else(|| ApiError::limit_reached(Limit::Connections, "too many open connections"))?;
        Ok(Place { who, _open: open })
    }

    /// A place for one more file of the energy's hours, held while it is
    /// made.
    pub(crate) fn export(&self) -> Result<Counted, ApiError> {
        Counted::within(&self.exports, "", MAX_EXPORTS, MAX_EXPORTS)
            .ok_or_else(|| too_many("other visitors save the energy's hours now", 10))
    }

    /// Counts `n` messages and topics on a visitor's event connection;
    /// whether they were within the limit. What is beyond it takes all that
    /// is left.
    pub(crate) fn says(&self, place: &Place, n: usize) -> bool {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        let (mut limits, now) = (lock(&self.limits), now_ms());
        let within = limits.said.wait_own(now, place.who, n).is_none();
        limits.said.count(now, place.who, n);
        within
    }

    /// When a person last used the home, in its story.
    pub fn last_act(&self, person: &str) -> Option<i64> {
        lock(&self.kept).acted.get(person).copied()
    }

    /// Whom a visitor may look as, the one they come as first: `System`'s
    /// `demo_visitors`. None in the small home built in, which has one.
    pub fn visitors(&self, m: &Model) -> Vec<Json> {
        lock(&self.kept)
            .visitors
            .iter()
            .filter_map(|id| Some(json!({ "person": id, "name": m.people.get(id)?.name })))
            .collect()
    }
}

/// The moment a person's hours are judged at, for a request at `now`: in a
/// demo, where a visitor looks as someone whose rights are closed now (a
/// cleaner's Thursday mornings), the next moment they open; `now` for
/// anyone else, and in every other home. Only the hours move: what the
/// person may see and do stays theirs.
pub fn judged_at(core: &Core, rights: &Rights, tz: &TimeZone, now: i64) -> i64 {
    match (&core.demo, &rights.valid) {
        (Some(_), Some(v)) if !v.open_at(tz, now) => v.opens_after(tz, now).unwrap_or(now),
        _ => now,
    }
}

/// More than the visitors' limit: to be asked again after `wait` seconds.
fn too_many(what: &str, wait: i64) -> ApiError {
    let mut e = ApiError::limit_reached(Limit::DemoRequests, what);
    e.retry_after_s = Some(wait);
    e
}

// ------------------------------------------------------------------ the rule

/// The answer to everything the demo refuses.
pub fn not_in_demo() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        CODE,
        "this is a demo: it shows a simulated home and changes nothing",
    )
}

/// What a visitor does not read: this machine's network addresses, and the
/// home's data as a file (backups, a home's package, a flat's export, chat's).
const CLOSED: [&str; 5] = [
    "system/interfaces",
    "system/backups",
    "package",
    "export",
    "chat/export",
];

/// The rule of the demo for a request (its path as routed: a home named in
/// it is taken out already). Reading passes, but for what [`CLOSED`] names.
/// Everything else is refused, but for requests that change nothing: the
/// MCP server's transport, whose tools [`tool_refusal`] judges one by one,
/// and the check of a rule document, which keeps nothing. `story`: the home
/// was made from a story ([`Demo::has_chat`]). There the rule editor also
/// says when a draft would run and what it would have done, which keep
/// nothing either, and what visitors may try is judged before ([`tried`]);
/// without a story, chat is off whatever the method.
pub fn refusal(method: &Method, path: &str, story: bool) -> Option<ApiError> {
    let api = path.strip_prefix("/api/v1/");
    if !story && api.is_some_and(is_chat) {
        return Some(ApiError::chat_off());
    }
    let passes = if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        !api.is_some_and(|p| {
            CLOSED.iter().any(|c| {
                p.strip_prefix(c)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            }) || (is_chat(p) && p.ends_with("/export"))
        })
    } else {
        path == crate::mcp::PATH
            || (*method == Method::POST
                && match api {
                    Some("automation/check") => true,
                    Some("automation/moments" | "automation/replay") => story,
                    _ => false,
                })
    };
    (!passes).then(not_in_demo)
}

/// Whether a path within `/api/v1/` is chat's: `/chat` and below, and a
/// person's own chat settings (`/people/{id}/chat`).
fn is_chat(api: &str) -> bool {
    let under = |p: &str, c: &str| {
        p.strip_prefix(c)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    under(api, "chat")
        || api
            .strip_prefix("people/")
            .and_then(|r| r.split_once('/'))
            .is_some_and(|(id, rest)| !id.is_empty() && rest == "chat")
}

/// The rule for a tool of the MCP server, by its definition in
/// `contracts/mcp/tools.json`: only a tool marked as reading runs.
pub fn tool_refusal(def: &Json) -> Option<ApiError> {
    (def["annotations"]["readOnlyHint"] != json!(true)).then(not_in_demo)
}

/// Over every route of the listener: in a demo, a request beyond the
/// visitors' limit waits, and one the rule refuses is answered here, before
/// any route sees it.
pub async fn guard(State(core): State<Arc<Core>>, req: Request, next: Next) -> Response {
    let Some(demo) = &core.demo else {
        return next.run(req).await;
    };
    // The core's own requests that make the demo home are no visitor's.
    if req.extensions().get::<TheMaker>().is_some() {
        return next.run(req).await;
    }
    // The entry page asks for these before anyone is let in: a list that is there
    // before the home is, with limits of its own.
    if req.uri().path() == cities::PATH
        && let Some(cities) = demo.cities.get()
        && matches!(*req.method(), Method::GET | Method::HEAD)
    {
        return cities.answer(req);
    }
    let path = req.uri().path();
    // The web UI's files cost a read of a small file and are kept by browsers.
    let counted = path.starts_with("/api/") || path.starts_with("/ws/") || path.starts_with("/mcp/");
    // A home in the middle of its past is no home to look at. A page that was
    // open shows that it waits, and one that is opened is loaded and waits.
    if counted && demo.not_there.load(Ordering::Relaxed) {
        let mut e = ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            "the demo starts anew, a moment please",
        );
        e.retry_after_s = Some(2);
        return e.into_response();
    }
    // Whoever only asks whether it lives, as a service manager does, is no
    // visitor: it takes nothing from them, and they cannot keep it from its
    // answer.
    if counted && path != "/api/v1/health" {
        *lock(&demo.asked) = Some(tokio::time::Instant::now());
        let who = tried::counted_from(crate::api::peer_of(req.extensions()), req.headers());
        let replays = *req.method() == Method::POST && path == "/api/v1/automation/replay";
        let n = if replays { REPLAY_REQUESTS } else { 1 };
        if let Err(wait) = demo.admit(now_ms(), who, n) {
            return too_many("the demo has too many visitors now", wait).into_response();
        }
    }
    if matches!(*req.method(), Method::GET | Method::HEAD)
        && let Some(tag) = path.strip_prefix(texts::PATH)
        && let Some(texts) = demo.texts()
    {
        return texts.answer(tag, &req);
    }
    if demo.has_chat()
        && let Some(what) = tried::asked(req.method(), path)
    {
        return tried::pass(&core, demo, what, req, next).await;
    }
    if let Some(e) = refusal(req.method(), path, demo.has_chat()) {
        return e.into_response();
    }
    next.run(req).await
}

/// Starts demo mode on an open core, by the folder's mark: makes the home
/// when the folder was just taken, from `story` or else the small one built
/// in, its requests sent through `app`, the program's one service
/// ([`crate::app`]), as an undo's are, so that no router is built for it;
/// and lets every visitor in as its people. Until then they are told that it
/// is not there yet ([`guard`]).
pub async fn start<S>(core: &Arc<Core>, app: &S, story: Option<Making>) -> Result<(), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    let Some(demo) = &core.demo else {
        return Ok(());
    };
    demo.not_there.store(true, Ordering::Relaxed);
    let mark = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT value FROM meta WHERE key = 'demo'", [], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| format!("the data folder is not a demo's: {e}"))
        })
        .await?;
    if mark != folder::MAKING {
        adopt(core, demo, &mark).await?;
        for p in lock(&demo.kept).visitors.clone() {
            let_in(core, demo, &p)?;
        }
        #[cfg(debug_assertions)]
        maker::live_in_the_trial(&core.home_time_zone(crate::model::FIRST_HOME));
    } else {
        match story {
            Some(s) => maker::make(core, demo, app, s).await?,
            None => home::make_home(core, demo, app).await?,
        }
    }
    if demo.has_chat() {
        tokio::spawn(tried::rest(core.clone()));
        let made = anew::size_of(&core.cfg.data_dir);
        tokio::spawn(anew::watch(core.clone(), made));
    }
    demo.since.store(now_ms(), Ordering::Relaxed);
    demo.not_there.store(false, Ordering::Relaxed);
    Ok(())
}

/// Every visitor is `person` from now on. Sessions and tokens kept in the
/// home are forgotten: a demo reads no credential.
async fn adopt(core: &Core, demo: &Demo, person: &str) -> Result<(), String> {
    core.db
        .call(|dbs| {
            dbs.home
                .execute("DELETE FROM token", [])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.tokens).clear();
    lock(&demo.people).first = person.to_owned();
    let_in(core, demo, person)
}

/// A request may be judged as `person` from now on, by a session of theirs
/// that no one signed in to and nothing outside the program names.
fn let_in(core: &Core, demo: &Demo, person: &str) -> Result<(), String> {
    if lock(&demo.people).tokens.contains_key(person) {
        return Ok(());
    }
    if !lock(&core.model).people.contains_key(person) {
        return Err(format!("the demo home has no person {person}"));
    }
    let (_, hash) = crate::access::new_secret();
    let tok = TokenRec {
        id: homesm_base::ids::new("t_"),
        person: person.to_owned(),
        kind: "signed_in_device".into(),
        name: "Demo visitor".into(),
        hash: hash.clone(),
        rights: Rights::default(),
        read_all: false,
        created: now_ms(),
        last_used: None,
        expires: None,
        home: None,
        pq: None,
    };
    lock(&core.tokens).insert(hash, tok.clone());
    lock(&demo.people).tokens.insert(person.to_owned(), tok);
    Ok(())
}

/// Only `visitors` may be looked as from now on: the story is told.
fn only(core: &Core, demo: &Demo, visitors: &[String]) {
    let mut people = lock(&demo.people);
    let mut tokens = lock(&core.tokens);
    people.tokens.retain(|p, t| {
        let stays = visitors.contains(p);
        if !stays {
            tokens.remove(&t.hash);
        }
        stays
    });
    if let Some(first) = visitors.first() {
        people.first = first.clone();
    }
}

/// Marks the core's own requests that make the demo home ([`home`],
/// [`maker`]): [`guard`] neither counts nor refuses them. Only the core sets
/// it: a request's extensions never come from outside.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TheMaker(());

/// One request to the core's own API through the program's service `app`, as
/// the first run and then the resident make it; its answer.
async fn ask<S>(app: &S, method: &str, path: &str, body: &Json) -> Result<Json, String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    let json = "application/json".to_owned();
    let (status, bytes) = send(
        app,
        method,
        path,
        Some((json, body.to_string().into_bytes())),
        None,
    )
    .await?;
    if !status.is_success() {
        return Err(format!(
            "the demo home's {method} {path} was answered {status}: {}",
            String::from_utf8_lossy(&bytes)
        ));
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

/// As [`ask`], with a body of any type and its content type, as the person
/// `who` of the home (else the first): the answer as it came.
async fn send<S>(
    app: &S,
    method: &str,
    path: &str,
    body: Option<(String, Vec<u8>)>,
    who: Option<&str>,
) -> Result<(StatusCode, axum::body::Bytes), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone,
{
    let failed = |e: &dyn std::fmt::Display| format!("{method} {path}: {e}");
    let mut req = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).map_err(|e| failed(&e))?)
        .uri(format!("/api/v1{path}"))
        .extension(TheMaker(()));
    if let Some(p) = who {
        let cookie = HeaderValue::from_str(&format!("{SEEN_AS}={p}")).map_err(|e| failed(&e))?;
        req = req.header(header::COOKIE, cookie);
    }
    let body = match body {
        Some((kind, data)) => {
            req = req
                .header(header::CONTENT_TYPE, kind)
                .header(header::CONTENT_LENGTH, data.len());
            Body::from(data)
        }
        None => Body::empty(),
    };
    let req = req.body(body).map_err(|e| failed(&e))?;
    let resp = tower::ServiceExt::oneshot(app.clone(), req)
        .await
        .unwrap_or_else(|e| match e {});
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), crate::MAX_BODY)
        .await
        .map_err(|e| failed(&e))?;
    Ok((status, bytes))
}

async fn wait(what: &str, max: Duration, done: impl Fn() -> bool) -> Result<(), String> {
    let since = tokio::time::Instant::now();
    while !done() {
        if since.elapsed() > max {
            return Err(what.to_owned());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

/// The core's id of a device the simulated module calls `id`.
fn device(core: &Core, id: &str) -> Option<String> {
    lock(&core.model).device_id_for(MODULE, id).cloned()
}

/// The core's id of the device a description names: `sim:<id>`, one of the
/// simulated module's, or `machine:this`, the machine HomeSM runs on. Any
/// other text is itself.
fn named(core: &Core, s: &str) -> Result<Option<String>, String> {
    let Some((module, id)) = s.split_once(':') else {
        return Ok(None);
    };
    if module != MODULE && module != crate::machine::MODULE {
        return Ok(None);
    }
    lock(&core.model)
        .device_id_for(module, id)
        .cloned()
        .map(Some)
        .ok_or_else(|| format!("the demo home has no device {s}"))
}

/// Puts the core's device ids where a body names a device ([`named`]).
fn resolve(core: &Core, v: &mut Json) -> Result<(), String> {
    match v {
        Json::String(s) => {
            if let Some(id) = named(core, s)? {
                *s = id;
            }
            Ok(())
        }
        Json::Array(a) => a.iter_mut().try_for_each(|x| resolve(core, x)),
        Json::Object(o) => o.values_mut().try_for_each(|x| resolve(core, x)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
