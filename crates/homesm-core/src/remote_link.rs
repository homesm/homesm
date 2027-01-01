//! Remote Link in the core (the link itself is the crate
//! `homesm-remote-link`): where it is started, what it keeps in `secrets.db`,
//! the API of the Remote Link page (docs/contracts/api.md, "Remote
//! Link"), and the visitors it brings.
//!
//! A visitor's connection arrives through a relay and a tunnel, decrypted by
//! the link. The core serves it with the same service as its own listener
//! ([`crate::app`]), with one difference: the request carries
//! [`access::Relayed`], the visitor's address as the relay named it, and no
//! address of the home's listener. Whoever asks where a request came from
//! (`api::peer_of`) is answered "no address of the home's network", so a
//! relay's visitor is away whatever address the relay names.
//!
//! Such a visitor is away for everything: [`crate::api::peer_of`] names no
//! address of the home's network for it, and the MCP endpoint and the OAuth
//! addresses for AI assistants read the same mark ([`crate::mcp::Via`]). The
//! setting that lets assistants connect from away is an administrator's
//! alone: linking the home does not turn it on, and it is turned off when
//! the home is linked no more ([`Follow`]).
//!
//! Limits: a visitor's connection that has not sent its first request
//! within [`VISITOR_FIRST_REQUEST`] is closed, and so is one that sends no
//! further request for [`VISITOR_IDLE`]; a request's body is given up when
//! no part of it arrives for [`BODY_IDLE`], as on the core's own listeners
//! (serving.rs). How many connections
//! are open at once, and how many of them from one address, is the link's
//! (`homesm_remote_link::limits`). Nothing here stops the home (A23): without the
//! link, without the network or without a licence only [`state_json`] says
//! something else.
//!
//! **The switch "From outside: post-quantum connections only"**
//! (`post_quantum_only`, off unless an administrator turns it on): kept in
//! `secrets.db` beside the link's own documents, as the part
//! `post_quantum_only`, and changed with `PATCH /remote-link`. With it on, a
//! visitor's TLS takes the hybrid key exchange alone, so any other
//! handshake fails before a request is sent (the link's
//! `Link::set_post_quantum_only`, called when the link starts and whenever
//! the switch changes), every signed-in browser that was used from outside
//! on a connection that was not post-quantum is signed out
//! ([`sign_out_classical`]), and a visitor's connection that is not
//! post-quantum is closed before a request of it is served, and when the
//! switch is turned on, once the request it is answering has had its
//! answer ([`serve_with`]); an event connection on one closes then too
//! (ws.rs, [`refused_classical`]).
//!
//! **The switch "From outside: paired apps only"** (`paired_apps_only`,
//! off unless an administrator turns it on): kept beside the other, as the
//! part `paired_apps_only`, and changed with `PATCH /remote-link`. With it
//! on, a browser through the relay gets one plain page
//! ([`PAIRED_APPS_ONLY_PAGE`]) for every request and nothing else; the
//! app's link, which the relay passes the same way, is served as before
//! (app_link.rs).
//!
//! Every answer of the router on a visitor's connection carries
//! `X-Robots-Tag`, and so does the one the HTTP library gives by itself when
//! what a connection sends first is no request ([`marked`]), since the relay
//! passes bytes and can add no header. Once a request of a connection has
//! reached the router nothing is added to what leaves on it.

mod marked;

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json as AxJson;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::format_rfc3339;
use homesm_remote_link::state::{Phase, Status};
use homesm_remote_link::{Host, Link, LinkError, Part, Stored, Visitor};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::Notify;

use crate::access::Relayed;
use crate::api::{ApiError, Auth, Body, R};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::serving::{BODY_IDLE, Paced};

/// A visitor's connection that has not sent the whole head of its first
/// request this long after its TLS handshake is closed: a connection that
/// was opened to say nothing does not keep a place among the visitors'.
pub const VISITOR_FIRST_REQUEST: Duration = Duration::from_secs(10);
/// A visitor's connection that sends no further request for this long is
/// closed, and so is one whose next request's head takes longer.
pub const VISITOR_IDLE: Duration = Duration::from_secs(60);

/// The connector gateway for AI assistants when the program names no other
/// (docs/contracts/mcp.md, "Through the connector gateway").
pub const DEFAULT_GATEWAY: &str = "https://mcp.home-sm.com";

/// Where Remote Link is (`--remote-link`, `--extra-roots`, `--gateway`).
#[derive(Debug, Clone)]
pub struct Options {
    /// The account service's address: `https://api.home-sm.com/v1`.
    pub address: String,
    /// The connector gateway's address, `https://` and a host without a
    /// path: with `/mcp/v1` the resource of a connection made through it.
    pub gateway: String,
    /// Further root certificates (DER) for the account service and the
    /// certificate authority it names: what `--extra-roots` named, as
    /// [`crate::roots::read`] read it.
    pub roots: Vec<Vec<u8>>,
    /// The link's times: the protocol's own, unless a test shortens them.
    pub timing: homesm_remote_link::Timing,
    /// The service root's public keys, which sign the list of the account
    /// service's keys: those built into the program, unless a test names
    /// others.
    pub service_roots: Vec<homesm_remote_link::RootKey>,
}

impl Options {
    /// From the program's options: the default address where none is given.
    /// An address the link cannot call is not refused here: the home starts
    /// all the same, and the Remote Link page says why linking fails (A23).
    pub fn new(address: Option<&str>, roots: Vec<Vec<u8>>) -> Options {
        Options {
            address: address
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .unwrap_or(homesm_remote_link::DEFAULT_REMOTE_LINK)
                .to_owned(),
            gateway: DEFAULT_GATEWAY.to_owned(),
            roots,
            timing: homesm_remote_link::Timing::default(),
            service_roots: homesm_remote_link::builtin_roots(),
        }
    }

    /// With the connector gateway's address the program was given
    /// (`--gateway`), or the default where it was given none.
    ///
    /// # Errors
    /// An address that is not `https://` and a host, with a port or without,
    /// and nothing after it: the home compares it to the last character
    /// with what a client names, so the program does not start with one it
    /// cannot use.
    pub fn with_gateway(mut self, address: Option<&str>) -> Result<Options, String> {
        if let Some(given) = address.map(str::trim).filter(|a| !a.is_empty()) {
            self.gateway = gateway_address(given).ok_or_else(|| {
                format!("--gateway takes https:// and a host, without a path, not {given:?}")
            })?;
        }
        Ok(self)
    }
}

/// A gateway's address as it is compared: scheme and host in lower case,
/// without the default port. None for anything but `https://` and a host.
fn gateway_address(given: &str) -> Option<String> {
    let given = given.to_ascii_lowercase();
    let host = given.strip_prefix("https://")?;
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port.parse::<u16>().ok().filter(|p| *p != 0)?)),
        None => (host, None),
    };
    if name.is_empty()
        || name.len() > 253
        || name.starts_with(['.', '-'])
        || name.ends_with(['.', '-'])
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some(match port {
        Some(port) if port != 443 => format!("https://{name}:{port}"),
        _ => format!("https://{name}"),
    })
}

impl Default for Options {
    fn default() -> Self {
        Options::new(None, Vec::new())
    }
}

// ------------------------------------------------------------ the hooks

/// What follows the link: the setting that lets AI assistants connect from
/// away (architecture.md, A73). It is turned off when the home is linked no
/// more (it left its account, or the account service no longer knows it),
/// because the address is gone. Linking the home turns nothing on: only an
/// administrator does. One task carries it out: one slot, so nothing queues.
struct Follow {
    /// How often the home stopped being linked since the start.
    unlinked: tokio::sync::watch::Sender<u64>,
}

impl Follow {
    fn start(core: &Arc<Core>) -> Follow {
        let (unlinked, mut said) = tokio::sync::watch::channel(0);
        let core = core.clone();
        tokio::spawn(async move {
            while said.changed().await.is_ok() {
                if let Err(e) = crate::mcp::oauth::set_away(&core, false, None).await {
                    tracing::warn!(
                        "Remote Link: the setting for AI assistants from away could not be turned off: {}",
                        e.message
                    );
                }
            }
        });
        Follow { unlinked }
    }
}

// ------------------------------------------------------------ starting

/// What the link keeps is written by one task, the latest of each document:
/// two slots, so nothing queues.
#[derive(Default)]
struct Saver {
    /// By part: a document to write (`Some(Some)`), to erase (`Some(None)`).
    waiting: Mutex<[Option<Option<String>>; 2]>,
    wake: Notify,
}

fn part_name(part: usize) -> &'static str {
    if part == 0 { "state" } else { "secret" }
}

/// The part of `remote_link` that keeps the switch "From outside:
/// post-quantum connections only": `true` or `false`.
const POST_QUANTUM_ONLY: &str = "post_quantum_only";
/// The part that keeps the switch "From outside: paired apps only".
const PAIRED_APPS_ONLY: &str = "paired_apps_only";

/// What a browser through the relay gets with "From outside: paired apps
/// only" on, for every request: `403`, this page, nothing else.
pub const PAIRED_APPS_ONLY_PAGE: &str = "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><meta name=\"robots\" content=\"noindex\"><title>HomeSM</title></head>\n<body><p>This home accepts only its paired HomeSM apps from outside.</p></body></html>\n";

async fn save(core: Arc<Core>, saver: Arc<Saver>) {
    loop {
        saver.wake.notified().await;
        let waiting = std::mem::take(&mut *lock(&saver.waiting));
        for (part, document) in waiting.into_iter().enumerate() {
            let Some(document) = document else { continue };
            let written = core
                .db
                .call(move |dbs| {
                    // The secret part holds keys: what it leaves behind in
                    // the file is overwritten.
                    let done = match &document {
                        Some(text) => dbs.secrets.execute(
                            "INSERT INTO remote_link (part, document) VALUES (?1, ?2)
                             ON CONFLICT(part) DO UPDATE SET document = excluded.document",
                            params![part_name(part), text],
                        ),
                        None => dbs.secrets.execute(
                            "DELETE FROM remote_link WHERE part = ?1",
                            params![part_name(part)],
                        ),
                    };
                    done.map(|_| ()).map_err(|e| e.to_string())
                })
                .await;
            if let Err(e) = written {
                tracing::error!("Remote Link: what it keeps could not be written: {e}");
            }
        }
    }
}

/// Takes Remote Link's keys out of a backup's copy of `secrets.db`: the
/// hub key, the licence token, the certificate with its key and the
/// accounts at the certificate authorities. What the home is to its account
/// stays in the copy (the installation's id, its name, the switch). A home
/// that is restored from the backup, here or on another machine, is linked
/// again; its installation's id tells the account pages which home it is
/// (architecture.md, A70).
pub fn strip_backup(copy: &std::path::Path) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("secrets.db: {e}");
    let conn = rusqlite::Connection::open(copy).map_err(failed)?;
    // Erased and overwritten, then the file written anew without the freed pages.
    conn.execute_batch(
        "PRAGMA secure_delete = ON;
         DELETE FROM remote_link WHERE part = 'secret';
         VACUUM;",
    )
    .map_err(failed)
}

/// The core as the link sees it.
struct CoreHost<S> {
    core: Arc<Core>,
    /// The core's own service, a copy for each visitor's connection.
    app: Mutex<S>,
    saver: Arc<Saver>,
    /// `System.licence` as it was last sent, so that `system` is sent again
    /// only when it changes.
    licence: Mutex<Json>,
    follow: Follow,
}

impl<S> Host for CoreHost<S>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    fn home_name(&self) -> String {
        lock(&self.core.model).meta.name.clone()
    }

    fn save(&self, part: Part, document: Option<String>) {
        let slot = match part {
            Part::State => 0,
            Part::Secret => 1,
        };
        lock(&self.saver.waiting)[slot] = Some(document);
        self.saver.wake.notify_one();
    }

    fn changed(&self, status: &Status) {
        self.core
            .bus
            .send(Topic::RemoteLink, state_of(&self.core, status));
        let licence = licence_of(Some(status));
        let mut last = lock(&self.licence);
        if *last != licence {
            *last = licence;
            drop(last);
            self.core.bus.send(Topic::System, Json::Null);
        }
    }

    fn serve(&self, visitor: Visitor) {
        // The app's link: its inside layer, then the links' own server.
        if visitor.link.is_some() {
            tokio::spawn(crate::app_link::from_relay(self.core.clone(), visitor));
            return;
        }
        let app = lock(&self.app).clone();
        tokio::spawn(serve(self.core.clone(), app, visitor));
    }

    /// Nothing follows by itself: what a linked home opens to the outside is
    /// an administrator's choice.
    fn linked(&self) {}

    fn unlinked(&self) {
        self.follow.unlinked.send_modify(|times| *times += 1);
    }
}

/// Serves one visitor's connection with the core's own service, marked as
/// arrived through the relay; a request's body is given up after
/// [`BODY_IDLE`] without a part, as on the core's own listeners.
async fn serve<S>(core: Arc<Core>, app: S, visitor: Visitor)
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    serve_with(core, app, visitor, BODY_IDLE).await;
}

/// [`serve`], with `body_idle` in place of [`BODY_IDLE`]: a test does not
/// wait 30 s.
async fn serve_with<S>(core: Arc<Core>, app: S, visitor: Visitor, body_idle: Duration)
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let mark = Relayed {
        remote: visitor.remote,
        post_quantum: visitor.post_quantum,
    };
    // With the switch on, a connection that is not post-quantum is not
    // served, and one open when it is turned on is closed once the request
    // it is answering, if any, has had its answer.
    if !visitor.post_quantum && *core.post_quantum_only.borrow() {
        return;
    }
    // With "From outside: paired apps only" on, a browser gets the one page.
    if *core.paired_apps_only.borrow() {
        serve_refusal(visitor).await;
        return;
    }
    // Closed, once the request under way has had its answer, when either
    // switch is turned on.
    let classical = refused_classical(&core, visitor.post_quantum);
    let browser = refused_browser(&core, true);
    let refused = async move {
        tokio::select! {
            () = classical => {}
            () = browser => {}
        }
    };
    // Set once the head of the connection's first request has arrived.
    let asked = Arc::new(AtomicBool::new(false));
    let first = asked.clone();
    let service = hyper::service::service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
        first.store(true, Ordering::Relaxed);
        request.extensions_mut().insert(mark);
        tower::ServiceExt::oneshot(
            app.clone(),
            request.map(|body| axum::body::Body::new(Paced::new(body, body_idle))),
        )
    });
    // What the HTTP library answers by itself when the connection's first
    // bytes are no request leaves with the header that keeps crawlers out,
    // like every answer of the router. From the first request on nothing is
    // added to what leaves ([`marked`]).
    let io = marked::Marked::new(visitor.io, asked.clone());
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(VISITOR_IDLE)
        .serve_connection(hyper_util::rt::TokioIo::new(io), service)
        .with_upgrades();
    tokio::pin!(connection);
    // No first request in time: the connection is closed. With one, the
    // wait is over for good.
    let silent = async {
        tokio::time::sleep(VISITOR_FIRST_REQUEST).await;
        if asked.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        _ = connection.as_mut() => {}
        _ = silent => {}
        () = refused => {
            // The request under way (the very one that turned the switch on)
            // is answered; then the connection closes. One that never asked
            // anything closes at once.
            if asked.load(Ordering::Relaxed) {
                connection.as_mut().graceful_shutdown();
                let _ = tokio::time::timeout(VISITOR_IDLE, connection).await;
            }
        }
        _ = core.stop.notified() => {}
    }
}

/// Answers every request of a browser's connection with
/// [`PAIRED_APPS_ONLY_PAGE`], until the visitor closes it or it is idle for
/// [`VISITOR_IDLE`].
async fn serve_refusal(visitor: Visitor) {
    let service = hyper::service::service_fn(|_request: hyper::Request<hyper::body::Incoming>| async {
        let page = Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header("x-robots-tag", "noindex, nofollow")
            .body(axum::body::Body::from(PAIRED_APPS_ONLY_PAGE))
            .unwrap_or_else(|_| StatusCode::FORBIDDEN.into_response());
        Ok::<_, Infallible>(page)
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(VISITOR_IDLE)
        .serve_connection(hyper_util::rt::TokioIo::new(visitor.io), service);
    let _ = tokio::time::timeout(VISITOR_IDLE, connection).await;
}

/// Resolves when the switch "Through Remote Link: paired apps only" is on
/// and `browser`: a browser's connection through the relay, or its event
/// connection; never for anything else. The visitors' connections
/// ([`serve_with`]) and their event connections (ws.rs) end with it.
pub(crate) fn refused_browser(
    core: &Core,
    browser: bool,
) -> impl std::future::Future<Output = ()> + Send + 'static {
    let mut only = core.paired_apps_only.subscribe();
    async move {
        if !browser {
            std::future::pending::<()>().await;
        }
        loop {
            if *only.borrow_and_update() {
                return;
            }
            if only.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// Resolves when the switch "From outside: post-quantum connections only"
/// is on and a connection from outside was not post-quantum: at once when
/// it is on already, else when it is turned on. Never for a post-quantum
/// connection. The visitors' connections ([`serve_with`]) and their event
/// connections (ws.rs) end with it.
pub(crate) fn refused_classical(
    core: &Core,
    post_quantum: bool,
) -> impl std::future::Future<Output = ()> + Send + 'static {
    let mut only = core.post_quantum_only.subscribe();
    async move {
        if post_quantum {
            std::future::pending::<()>().await;
        }
        loop {
            if *only.borrow_and_update() {
                return;
            }
            if only.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// Starts Remote Link with what `secrets.db` holds of it, serving its
/// visitors with the core's own service `app`: a clone of the router the
/// home's listener and the tunnel door share ([`crate::app`]), since each
/// request through the relay carries its mark ([`Relayed`]) and nothing in
/// the router differs. It is started linked or not, so a router of its own
/// would cost every home 0.41 MiB of anonymous memory (measured idle, a
/// fresh core, x86-64 Linux, profile `dev-fast`). A demo has none. A
/// failure here is logged and leaves the home without the link.
pub async fn start<S>(core: &Arc<Core>, app: S)
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    if core.is_demo() || core.remote_link.get().is_some() {
        return;
    }
    let stored = core
        .db
        .call(|dbs| {
            let read = |part: &str| -> Option<String> {
                dbs.secrets
                    .query_row(
                        "SELECT document FROM remote_link WHERE part = ?1",
                        params![part],
                        |r| r.get(0),
                    )
                    .ok()
            };
            Ok((
                Stored {
                    state: read(part_name(0)),
                    secret: read(part_name(1)),
                },
                read(POST_QUANTUM_ONLY).as_deref() == Some("true"),
                read(PAIRED_APPS_ONLY).as_deref() == Some("true"),
            ))
        })
        .await;
    let stored = match stored {
        Ok((stored, post_quantum_only, paired_apps_only)) => {
            core.post_quantum_only.send_replace(post_quantum_only);
            core.paired_apps_only.send_replace(paired_apps_only);
            stored
        }
        Err(e) => {
            tracing::error!("Remote Link: not started, what it keeps cannot be read: {e}");
            return;
        }
    };
    let saver = Arc::new(Saver::default());
    tokio::spawn(save(core.clone(), saver.clone()));
    let host = Arc::new(CoreHost {
        core: core.clone(),
        app: Mutex::new(app),
        saver,
        licence: Mutex::new(licence_of(None)),
        follow: Follow::start(core),
    });
    let remote_link = &core.cfg.remote_link;
    if let Err(why) = homesm_remote_link::http::check_address(&remote_link.address) {
        tracing::warn!(
            "Remote Link: the account service's address {} cannot be called ({why}); linking will fail until --remote-link names another",
            remote_link.address
        );
    }
    let mut options = homesm_remote_link::Options::new(
        &remote_link.address,
        crate::this_build::version(),
        &crate::api::machine_model(),
    );
    options.extra_roots = remote_link.roots.clone();
    options.timing = remote_link.timing;
    options.roots = remote_link.service_roots.clone();
    let link = Link::start(options, host, stored);
    // The switch as it is kept: a visitor's handshake follows it from the start.
    link.set_post_quantum_only(*core.post_quantum_only.borrow());
    // The app's link through the relay, when the home has a link key.
    link.set_app_link(core.app_link.config());
    let _ = core.remote_link.set(link);
}

// ------------------------------------------------------------ the state

fn time(seconds: u64) -> String {
    format_rfc3339(
        i64::try_from(seconds)
            .unwrap_or(i64::MAX / 1000)
            .saturating_mul(1000),
    )
}

/// The link's state as `GET /remote-link` answers it (`RemoteLinkState`).
pub fn state_json(s: &Status) -> Json {
    let mut v = json!({ "state": s.state.as_str(), "linked": s.linked, "on": s.on });
    if let Some(reason) = s.reason {
        v["reason"] = json!(reason.as_str());
    }
    if let Some(link) = &s.link {
        v["link"] = json!({ "code": link.code, "url": link.url, "ends": time(link.ends) });
    }
    for (name, value) in [
        ("name", &s.name),
        ("address", &s.address),
        ("account", &s.account),
        ("hub_key", &s.hub_key),
    ] {
        if let Some(value) = value {
            v[name] = json!(value);
        }
    }
    if s.linked {
        v["relays"] = s
            .relays
            .iter()
            .map(|r| {
                let mut relay = json!({ "id": r.id, "host": r.host, "state": r.state.as_str() });
                if let Some(since) = r.since {
                    relay["since"] = json!(time(since));
                }
                if let Some(reason) = &r.reason {
                    relay["reason"] = json!(reason);
                }
                relay
            })
            .collect();
    }
    if let Some(c) = &s.certificate {
        let mut certificate = json!({});
        if let Some(expires) = c.expires {
            certificate["expires"] = json!(time(expires));
        }
        if let Some(renews) = c.renews {
            certificate["renews"] = json!(time(renews));
        }
        if let Some(error) = &c.error {
            certificate["error"] = json!(error);
        }
        v["certificate"] = certificate;
    }
    if let Some(expires) = s.token_expires {
        v["token_expires"] = json!(time(expires));
    }
    if let Some(since) = s.service_unreachable_since {
        v["service_unreachable_since"] = json!(time(since));
    }
    if let Some(l) = &s.licence {
        let mut licence = json!({ "state": licence_state(&l.state), "features": l.features });
        if let Some(paid) = l.paid_until {
            licence["paid_until"] = json!(time(paid));
        }
        if let Some(grace) = l.grace_until {
            licence["grace_until"] = json!(time(grace));
        }
        v["licence"] = licence;
    }
    if let Some(d) = &s.data {
        let mut data = json!({ "month": d.month, "used_bytes": d.used_bytes });
        if let Some(limit) = d.limit_bytes {
            data["limit_bytes"] = json!(limit);
        }
        v["data"] = data;
    }
    if !s.notices.is_empty() {
        v["notices"] = json!(s.notices);
    }
    v
}

/// A token's state as the API names it. A state this program does not know
/// comes from a token that was issued, so the licence gives what it lists.
fn licence_state(state: &str) -> &str {
    match state {
        "trial" | "grace" | "ended" => state,
        _ => "active",
    }
}

/// `System.licence`: the licence as the link last learnt it.
fn licence_of(status: Option<&Status>) -> Json {
    let Some(status) = status.filter(|s| s.linked) else {
        return json!({ "features": [], "state": "none" });
    };
    let mut v = match &status.licence {
        Some(l) => {
            let mut v = json!({ "features": l.features, "state": licence_state(&l.state) });
            if let Some(paid) = l.paid_until {
                v["paid_until"] = json!(time(paid));
            }
            v
        }
        None => json!({ "features": [], "state": "none" }),
    };
    if let Some(address) = &status.address {
        v["address"] = json!(address);
    }
    v
}

/// `System.licence` now, for a person who is signed in. Anyone else is
/// answered as by a home without a licence: whether a home pays for a
/// service, and until when, is not said to a stranger at its public address.
pub fn licence_json(core: &Core, signed_in: bool) -> Json {
    if !signed_in {
        return licence_of(None);
    }
    licence_of(core.remote_link.get().map(Link::status).as_ref())
}

/// The link's state with the switch the core keeps (`post_quantum_only`).
fn state_of(core: &Core, status: &Status) -> Json {
    let mut v = state_json(status);
    v["post_quantum_only"] = json!(*core.post_quantum_only.borrow());
    v["paired_apps_only"] = json!(*core.paired_apps_only.borrow());
    v
}

/// The state now: `off` where the link is not started (a demo).
pub fn state_now(core: &Core) -> Json {
    match core.remote_link.get() {
        Some(link) => state_of(core, &link.status()),
        None => state_of(
            core,
            &Status {
                state: Phase::Off,
                on: true,
                ..Status::default()
            },
        ),
    }
}

// ------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/remote-link", get(state).patch(turn))
        .route("/remote-link/link", post(begin).delete(cancel))
        .route("/remote-link/leave", post(leave))
}

fn administrator(p: &crate::api::Principal) -> Result<(), ApiError> {
    if p.administers_installation() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "Remote Link is for an administrator of the installation",
        ))
    }
}

fn link(core: &Core) -> Result<&Link, ApiError> {
    core.remote_link.get().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            "Remote Link is not started",
        )
    })
}

fn failed(e: LinkError) -> ApiError {
    match e {
        LinkError::Linked => ApiError::conflict("the home is linked already"),
        LinkError::NotLinked => ApiError::conflict("the home is not linked"),
        LinkError::Service { why, retry_after_s } => {
            let mut e = ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable", why);
            e.retry_after_s = retry_after_s.map(|s| i64::try_from(s).unwrap_or(i64::MAX));
            e
        }
        LinkError::NoServiceRoot => ApiError::conflict(
            "this build of HomeSM holds no key of the service root, so it cannot use Remote Link",
        ),
        LinkError::Stopped => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            "Remote Link has stopped",
        ),
    }
}

fn answer(core: &Core, status: Result<Status, LinkError>) -> R {
    Ok(AxJson(state_of(core, &status.map_err(failed)?)).into_response())
}

/// `GET /remote-link`. Reading it is opening the page: the link asks the account
/// service again, at most once a minute and never before a wait the
/// service named is over, without making the answer wait. A read that
/// comes sooner than the minute is not lost, whether the home can connect
/// or not: the link asks once when the minute is over, or when such a wait
/// is over if that is later, and what it learns is sent on the topic
/// `remote_link` (the `changed` of [`CoreHost`]), so the page of a person who has
/// just paid shows the home connecting by itself, and the page of one who
/// has just ended the licence at the account pages shows that remote
/// access has ended.
async fn state(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    administrator(&p)?;
    if let Some(link) = core.remote_link.get() {
        link.looked();
    }
    Ok(AxJson(state_now(&core)).into_response())
}

async fn begin(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    administrator(&p)?;
    answer(&core, link(&core)?.begin().await)
}

async fn cancel(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    administrator(&p)?;
    answer(&core, link(&core)?.cancel().await)
}

/// `PATCH /remote-link`: the administrator's switches, one or both.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    on: Option<bool>,
    post_quantum_only: Option<bool>,
    paired_apps_only: Option<bool>,
}

async fn turn(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Turn>) -> R {
    administrator(&p)?;
    if b.on.is_none() && b.post_quantum_only.is_none() && b.paired_apps_only.is_none() {
        return Err(ApiError::invalid(
            "/on",
            "name `on`, `post_quantum_only`, `paired_apps_only` or more than one",
        ));
    }
    // The link is asked to turn only when it is started; the switch for
    // post-quantum connections is the core's, linked or not.
    let link = match b.on {
        Some(_) => Some(link(&core)?),
        None => None,
    };
    // The link turns first, so that a request that also turns the switch on
    // over a classical connection has both done before that connection
    // closes; it closes after this answer has gone ([`serve_with`]).
    let turned = match (link, b.on) {
        (Some(link), Some(on)) => Some(link.turn(on).await.map_err(failed)?),
        _ => None,
    };
    if let Some(only) = b.post_quantum_only {
        set_post_quantum_only(&core, only).await?;
    }
    if let Some(only) = b.paired_apps_only {
        set_paired_apps_only(&core, only).await?;
    }
    match turned {
        Some(status) => Ok(AxJson(state_of(&core, &status)).into_response()),
        None => Ok(AxJson(state_now(&core)).into_response()),
    }
}

/// Keeps and applies the switch "From outside: post-quantum connections
/// only". Turned on, it signs out every browser whose latest connection
/// from outside was not post-quantum, and closes the visitors'
/// connections that are not.
async fn set_post_quantum_only(core: &Arc<Core>, on: bool) -> Result<(), ApiError> {
    let document = if on { "true" } else { "false" };
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO remote_link (part, document) VALUES (?1, ?2)
                     ON CONFLICT(part) DO UPDATE SET document = excluded.document",
                    params![POST_QUANTUM_ONLY, document],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    let was = core.post_quantum_only.send_replace(on);
    // The visitors' handshakes from now on; a home without the link holds the
    // switch until the link starts.
    if let Some(link) = core.remote_link.get() {
        link.set_post_quantum_only(on);
    }
    if on && !was {
        sign_out_classical(core).await?;
    }
    if was != on {
        core.bus.send(Topic::RemoteLink, state_now(core));
    }
    Ok(())
}

/// Keeps and applies the switch "From outside: paired apps only": a
/// browser's connection through the relay from now on gets the one page.
async fn set_paired_apps_only(core: &Arc<Core>, on: bool) -> Result<(), ApiError> {
    let document = if on { "true" } else { "false" };
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO remote_link (part, document) VALUES (?1, ?2)
                     ON CONFLICT(part) DO UPDATE SET document = excluded.document",
                    params![PAIRED_APPS_ONLY, document],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    if core.paired_apps_only.send_replace(on) != on {
        core.bus.send(Topic::RemoteLink, state_now(core));
    }
    Ok(())
}

/// Ends every signed-in browser's session that was used from outside on a
/// connection that agreed no post-quantum key exchange (`token.pq` 0). One
/// never used from outside stays, and so does every tool's token.
async fn sign_out_classical(core: &Arc<Core>) -> Result<(), ApiError> {
    let ended: Vec<String> = {
        let mut tokens = lock(&core.tokens);
        let hashes: Vec<String> = tokens
            .iter()
            .filter(|(_, t)| t.kind == "signed_in_device" && t.pq == Some(false))
            .map(|(h, _)| h.clone())
            .collect();
        hashes
            .iter()
            .filter_map(|h| tokens.remove(h))
            .map(|t| t.id)
            .collect()
    };
    if ended.is_empty() {
        return Ok(());
    }
    core.access_changed();
    tracing::info!(
        "Remote Link: post-quantum connections only; {} signed-in browsers were signed out",
        ended.len()
    );
    core.db
        .call(move |dbs| {
            for id in &ended {
                dbs.home
                    .execute("DELETE FROM token WHERE id = ?1", params![id])
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await?;
    Ok(())
}

async fn leave(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    administrator(&p)?;
    answer(&core, link(&core)?.leave().await)
}

// ------------------------------------------------------- through the relay

/// The paths the crawler refusal never covers: `/robots.txt`, which tells a
/// crawler to stay out, and the addresses an AI assistant's own servers call
/// ([`crate::mcp::oauth::for_assistants`]), whose user agent a list of
/// crawlers carries. The page a browser opens to connect an assistant,
/// `/oauth/authorize`, is a page like any other.
pub fn never_refused(path: &str) -> bool {
    path == "/robots.txt" || crate::mcp::oauth::for_assistants(path)
}

/// What holds for a request that arrived through the relay and for no other
/// (a layer of [`crate::app`]): a known search or AI crawler is refused
/// with 403, and a session's cookie is marked `Secure`, since the visitor's
/// connection is HTTPS. A request on the home's own listener passes
/// untouched.
pub async fn relayed(request: Request, next: Next) -> Response {
    if request.extensions().get::<Relayed>().is_none() {
        return next.run(request).await;
    }
    // The list is the one the build was made with (`contracts/crawlers.txt`),
    // read where the page that asks reads it.
    if crate::mcp::oauth::crawler(request.headers()) && !never_refused(request.uri().path()) {
        return ApiError::forbidden("search engines and other crawlers are not served").into_response();
    }
    let mut response = next.run(request).await;
    let cookies: Vec<HeaderValue> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|cookie| {
            let secure = cookie.to_str().ok().filter(|text| {
                !text
                    .split(';')
                    .any(|part| part.trim().eq_ignore_ascii_case("secure"))
            });
            secure
                .and_then(|text| HeaderValue::from_str(&format!("{text}; Secure")).ok())
                .unwrap_or_else(|| cookie.clone())
        })
        .collect();
    if !cookies.is_empty() {
        response.headers_mut().remove(header::SET_COOKIE);
        for cookie in cookies {
            response.headers_mut().append(header::SET_COOKIE, cookie);
        }
    }
    response
}

#[cfg(test)]
mod tests;
