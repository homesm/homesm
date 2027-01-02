//! The app's link in the core (docs/contracts/app-link.md; both ends of its
//! protocol are the crate `homesm-link`): the link key, pairing, the phones
//! and their secrets, the link's listener at home, and the links that come
//! through the relay.
//!
//! These are phones with the HomeSM app paired to this home: Settings ›
//! Phones. They have nothing to do with the presence module's phones on the
//! Wi-Fi (`homesm-phones`).
//!
//! **What is kept, in `secrets.db`, outside every backup**
//! ([`strip_backup`]): the link key (`link_key`: its self-signed
//! certificate and its PKCS#8), and each phone's entry (`phone`: its id,
//! its person, the name and model it gave, when it was paired, when it was
//! last seen, the generation of its secret, the secret, and while a move
//! forward is not confirmed the one before). Each phone is also a token of
//! the kind [`KIND`] in `home.db` (its id is the phone's), so that it is in
//! its person's list of devices, where removing it removes the phone. A
//! restore on another machine has no link key and no phones: phones are
//! paired again; tokens of the kind `phone` without an entry are removed at
//! the start.
//!
//! **A link** is served by the core's own server ([`crate::serving`]) with
//! the core's service, each request carrying the mark
//! [`access::Linked`] as its connection's information. The links at home
//! (the listener `--link-listen`, open only while the home has a link key)
//! and through the relay (`homesm_remote_link::Visitor::link`) are handed to
//! one server, through one queue. A link ends at once when its phone is
//! removed ([`watch_phone`]).
//!
//! **Pairing** (`/phones/pairing`): the code's secret is kept in memory
//! only, for its five minutes, and wiped when the pairing ends; nothing of
//! it is written. A pairing connection serves the two lines of pairing and
//! nothing else; the phone opens its first link afterwards.
//!
//! **Limits:** [`HANDSHAKE_WAIT`] for the TLS handshake at home, the first
//! line and the inside layer's handshake together (a pairing's hello too);
//! [`ATTEMPTS`] failed inside handshakes for one phone or one code within
//! [`ATTEMPTS_WINDOW_MS`], after which it is closed unanswered until the
//! window has passed; [`MAX_HANDSHAKES`] handshakes at once, one more is
//! closed at once; [`MAX_LINKS`] links open at once (a pairing connection
//! counts); [`QUEUE`] links waiting for the server; [`MAX_PHONES`] phones,
//! [`MAX_PHONES_OF_ONE`] of one person, [`MAX_PAIRINGS`] pairings under
//! way, one a person.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json as AxJson, Router};
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use homesm_link::code::Code;
use homesm_link::framed::Framed;
use homesm_link::inside::{self, Hello, Preface, Welcome};
use homesm_link::key::LinkKey;
use homesm_link::{Exporter, Secret};
use homesm_remote_link::Io;
use rusqlite::params;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

use crate::access::{self, Linked, LinkedFrom, Relayed};
use crate::api::{ApiError, Auth, FromAway, Peer, R};
use crate::core::{Core, TokenRec, lock};
use crate::cutoff::{Cut, Cutoff, STOP_WAIT};
use crate::events::Topic;
use crate::serving::{SendAtOnce, Waits};

/// The token kind of a paired phone.
pub const KIND: &str = "phone";
/// A pairing code is good this long.
pub const PAIRING_MS: i64 = 5 * MINUTE;
/// The TLS handshake at home, the first line and the inside layer's
/// handshake, together; a pairing's hello after them.
pub const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);
/// The first line, from the moment the TLS handshake is done.
pub const FIRST_LINE_WAIT: Duration = Duration::from_secs(2);
/// Failed inside handshakes for one phone or one code from one source (an
/// IPv4 address, the first 64 bits of an IPv6 address: the peer's at home,
/// the one the relay names from outside) within the window: then that
/// source is closed unanswered for that id until the window has passed.
pub const ATTEMPTS: u32 = 5;
/// Failed inside handshakes for one phone or one code from every source
/// together within the window: the second line, against many sources.
pub const ATTEMPTS_OF_ONE: u32 = 60;
pub const ATTEMPTS_WINDOW_MS: i64 = MINUTE;
/// Entries of the count of failures at most; a full table lets entries
/// whose window has passed go first, then the oldest.
pub const MAX_FAILURE_ENTRIES: usize = 1000;
/// Handshakes under way at once at home, and through the relay: a pool of
/// each, of which one source takes at most [`SHARE`].
pub const HOME_HANDSHAKES: usize = 16;
pub const RELAY_HANDSHAKES: usize = 16;
/// A source's share of a pool of handshakes: a quarter.
pub const SHARE: usize = 4;
/// Links open at once, and of one phone.
pub const MAX_LINKS: usize = 64;
pub const MAX_LINKS_OF_ONE: usize = 8;
/// Links whose handshake is done and that the server has not taken yet.
pub const QUEUE: usize = 16;
/// Phones a home holds, and one person.
pub const MAX_PHONES: usize = 100;
pub const MAX_PHONES_OF_ONE: usize = 10;
/// Pairings under way at once (one a person).
pub const MAX_PAIRINGS: usize = 16;
/// What a phone's token's hash is: no hash of a secret looks like it, so
/// no bearer token or cookie finds it; only a link does.
const TOKEN_HASH: &str = "phone:";

/// The token hash of a phone (`core.tokens`' key).
pub(crate) fn token_hash(phone: &str) -> String {
    format!("{TOKEN_HASH}{phone}")
}

/// A phone's entry.
struct PhoneRec {
    id: String,
    person: String,
    name: String,
    model: String,
    paired: i64,
    last_seen: Option<i64>,
    generation: u64,
    secret: Secret,
    /// The secret of `generation - 1`, until a link with `generation` is
    /// completed.
    previous: Option<Secret>,
}

impl PhoneRec {
    fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "name": self.name, "model": self.model,
            "paired": format_rfc3339(self.paired),
        });
        if let Some(t) = self.last_seen {
            v["last_seen"] = json!(format_rfc3339(t));
        }
        v
    }
}

enum Stage {
    /// The code is shown; no phone used it yet.
    Waiting,
    /// A phone completed the inside layer with the code, which no other
    /// connection takes now, and has not said its name yet: shown as
    /// waiting.
    Claimed,
    /// A phone used it and waits for the person, who compares the six
    /// digits it shows with `compare`.
    Connected {
        name: String,
        model: String,
        compare: String,
    },
    /// A second device tried a code already claimed: the pairing ended for
    /// everyone, and the page says so until the person starts again or
    /// closes it.
    Collided,
}

/// What the person, or the home, decided about a phone that connected.
enum Decision {
    /// Pair it; the pairing's connection tells how it ended.
    Pair(oneshot::Sender<Result<Json, ApiError>>),
    /// Refuse it.
    Refuse(oneshot::Sender<Result<Json, ApiError>>),
    /// Another device tried the code: the pairing ends for everyone.
    Taken,
}

/// A pairing under way, one a person.
struct Pairing {
    /// The id the phone will have (the code's `p`).
    phone: String,
    person: String,
    /// The code's secret: in memory only, wiped when the pairing ends (or
    /// at once when another device tried the code).
    secret: Option<Secret>,
    /// The home network's address the code names: where the browser reached
    /// the home, with the link's port.
    home: String,
    expires: i64,
    stage: Stage,
    /// Taken by the pairing's connection once it claimed the code.
    decide: Option<oneshot::Receiver<Decision>>,
    /// The person's answer, given by `/phones/pairing/confirm` or `DELETE
    /// /phones/pairing`, or the end by a second device.
    answer: Option<oneshot::Sender<Decision>>,
}

impl Pairing {
    fn json(&self) -> Json {
        let mut v = json!({ "expires": format_rfc3339(self.expires) });
        match &self.stage {
            Stage::Waiting | Stage::Claimed => v["state"] = json!("waiting"),
            Stage::Connected { name, model, compare } => {
                v["state"] = json!("connected");
                v["name"] = json!(name);
                v["model"] = json!(model);
                v["compare"] = json!(compare);
            }
            Stage::Collided => v["state"] = json!("taken"),
        }
        v
    }
}

struct Keyed {
    config: Arc<rustls::ServerConfig>,
    fingerprint: String,
}

#[derive(Default)]
struct Inner {
    key: Option<Keyed>,
    phones: HashMap<String, PhoneRec>,
    /// By person.
    pairings: HashMap<String, Pairing>,
    /// Failed inside handshakes: by `<id>@<source>` and by `<id>` (ids are
    /// `phone:<id>`, `pair:<id>`): how many, and when the window began. At
    /// most [`MAX_FAILURE_ENTRIES`].
    failures: HashMap<String, (u32, i64)>,
}

/// A pool of handshakes, with a share for each source.
struct Pool {
    places: Arc<Semaphore>,
    from: Arc<Mutex<HashMap<access::Net, usize>>>,
}

impl Pool {
    fn new(n: usize) -> Pool {
        Pool {
            places: Arc::new(Semaphore::new(n)),
            from: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// A place for a handshake from `ip`, unless the pool is full or that
    /// source holds its share.
    fn take(&self, ip: std::net::IpAddr) -> Option<Place> {
        let net = access::Net::of(ip);
        let mut from = lock(&self.from);
        if from.get(&net).is_some_and(|held| *held >= SHARE) {
            return None;
        }
        // A source is in the table only while it holds a place: one refused
        // because the pool is full leaves nothing there.
        let permit = self.places.clone().try_acquire_owned().ok()?;
        *from.entry(net).or_insert(0) += 1;
        Some(Place {
            _permit: permit,
            from: self.from.clone(),
            net,
        })
    }
}

/// A handshake's place in its pool; given back when dropped.
struct Place {
    _permit: OwnedSemaphorePermit,
    from: Arc<Mutex<HashMap<access::Net, usize>>>,
    net: access::Net,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut from = lock(&self.from);
        if let Some(n) = from.get_mut(&self.net) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                from.remove(&self.net);
            }
        }
    }
}

/// One of a phone's open links; given back when the link ends.
struct PhonePlace {
    open: Arc<Mutex<HashMap<String, usize>>>,
    phone: String,
}

impl Drop for PhonePlace {
    fn drop(&mut self) {
        let mut open = lock(&self.open);
        if let Some(n) = open.get_mut(&self.phone) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.phone);
            }
        }
    }
}

/// The app's link of a core (a field of [`Core`]).
pub struct AppLink {
    inner: Mutex<Inner>,
    /// The server's queue, once it is started.
    queue: OnceLock<mpsc::Sender<(LinkConn, Linked)>>,
    at_home_pool: Pool,
    relay_pool: Pool,
    links: Arc<Semaphore>,
    /// Each phone's open links.
    open: Arc<Mutex<HashMap<String, usize>>>,
    /// Where the listener at home answers, once it is open.
    at_home: OnceLock<SocketAddr>,
    /// Whether the listener at home was asked to open.
    opening: std::sync::atomic::AtomicBool,
    /// Making the link key: one at a time, from the look to the store.
    making_key: tokio::sync::Mutex<()>,
    /// Moving a secret forward: one at a time, from the look to the answer.
    advancing: tokio::sync::Mutex<()>,
    /// The handshake's time: [`HANDSHAKE_WAIT`] unless a test shortens it.
    wait: Mutex<Duration>,
    /// How long a code is good: [`PAIRING_MS`] unless a test shortens it.
    pairing_ms: Mutex<i64>,
    /// Tests: the next write of a move forward fails, as at a crash before it.
    #[cfg(test)]
    fail_next_write: std::sync::atomic::AtomicBool,
}

impl Default for AppLink {
    fn default() -> Self {
        AppLink {
            inner: Mutex::new(Inner::default()),
            queue: OnceLock::new(),
            at_home_pool: Pool::new(HOME_HANDSHAKES),
            relay_pool: Pool::new(RELAY_HANDSHAKES),
            links: Arc::new(Semaphore::new(MAX_LINKS)),
            open: Arc::new(Mutex::new(HashMap::new())),
            at_home: OnceLock::new(),
            opening: std::sync::atomic::AtomicBool::new(false),
            making_key: tokio::sync::Mutex::new(()),
            advancing: tokio::sync::Mutex::new(()),
            wait: Mutex::new(HANDSHAKE_WAIT),
            pairing_ms: Mutex::new(PAIRING_MS),
            #[cfg(test)]
            fail_next_write: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl AppLink {
    /// The link key's TLS configuration, while the home has one.
    pub fn config(&self) -> Option<Arc<rustls::ServerConfig>> {
        lock(&self.inner).key.as_ref().map(|k| k.config.clone())
    }

    /// Where the listener at home answers, once it is open.
    pub fn at_home(&self) -> Option<SocketAddr> {
        self.at_home.get().copied()
    }

    #[cfg(test)]
    pub(crate) fn set_wait(&self, wait: Duration) {
        *lock(&self.wait) = wait;
    }

    fn wait(&self) -> Duration {
        *lock(&self.wait)
    }

    #[cfg(test)]
    pub(crate) fn set_pairing_ms(&self, ms: i64) {
        *lock(&self.pairing_ms) = ms;
    }

    fn pairing_ms(&self) -> i64 {
        *lock(&self.pairing_ms)
    }

    /// A place for one more link of `phone`, unless it has
    /// [`MAX_LINKS_OF_ONE`] open.
    fn phone_place(&self, phone: &str) -> Option<PhonePlace> {
        let mut open = lock(&self.open);
        let n = open.entry(phone.to_owned()).or_insert(0);
        if *n >= MAX_LINKS_OF_ONE {
            return None;
        }
        *n += 1;
        Some(PhonePlace {
            open: self.open.clone(),
            phone: phone.to_owned(),
        })
    }
}

// ------------------------------------------------------------ storage

/// Takes the link key and the phones out of a backup's copy of
/// `secrets.db`: a restore has neither, and its phones are paired again.
pub fn strip_backup(copy: &std::path::Path) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("secrets.db: {e}");
    let conn = rusqlite::Connection::open(copy).map_err(failed)?;
    conn.execute_batch(
        "PRAGMA secure_delete = ON;
         DELETE FROM link_key;
         DELETE FROM phone;
         VACUUM;",
    )
    .map_err(failed)
}

fn blob(s: &Secret) -> Vec<u8> {
    s.expose().to_vec()
}

/// Writes when a phone was last seen, and wipes the secret before
/// `generation` when a link with `generation` was completed. Never writes
/// a secret: a move forward writes its own, in order.
fn seen(core: &Core, id: &str, now: i64, wipe: Option<u64>) {
    let (id, wipe) = (id.to_owned(), wipe.map(|g| i64::try_from(g).unwrap_or(i64::MAX)));
    core.db.post(move |dbs| {
        let mut done = dbs
            .secrets
            .execute("UPDATE phone SET last_seen = ?2 WHERE id = ?1", params![id, now]);
        if let (Ok(_), Some(g)) = (&done, wipe) {
            done = dbs.secrets.execute(
                "UPDATE phone SET previous = NULL WHERE id = ?1 AND generation = ?2",
                params![id, g],
            );
        }
        if let Err(e) = done {
            tracing::error!("the app's link: a phone's entry could not be written: {e}");
        }
    });
}

/// What `start` reads: the key (certificate, PKCS#8) and the phones.
type Kept = (Option<(Vec<u8>, Vec<u8>)>, Vec<PhoneRec>);

fn read_kept(dbs: &crate::db::Dbs) -> Result<Kept, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let key = dbs
        .secrets
        .query_row("SELECT certificate, key FROM link_key WHERE id = 1", [], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .ok();
    let mut st = dbs
        .secrets
        .prepare("SELECT id, person, name, model, paired, last_seen, generation, secret, previous FROM phone")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Vec<u8>>(7)?,
                r.get::<_, Option<Vec<u8>>>(8)?,
            ))
        })
        .map_err(e)?;
    let mut phones = Vec::new();
    for row in rows {
        let (id, person, name, model, paired, last_seen, generation, secret, previous) = row.map_err(e)?;
        let Some(secret) = Secret::from_slice(&secret) else {
            continue;
        };
        phones.push(PhoneRec {
            id,
            person,
            name,
            model,
            paired,
            last_seen,
            generation: u64::try_from(generation).unwrap_or(0),
            secret,
            previous: previous.as_deref().and_then(Secret::from_slice),
        });
    }
    Ok((key, phones))
}

// ------------------------------------------------------------ starting

/// Starts the app's link with what `secrets.db` holds of it: the server of
/// links, with the core's own service `app` (a clone of the router the
/// home's listener, the tunnel door and Remote Link share, [`crate::app`]),
/// and, when the home has a link key, the listener at home. A phone whose
/// token is gone, and a token of the kind `phone` without a phone, are
/// removed. Never in a demo. A failure is logged and leaves the home
/// without the link.
pub async fn start<S>(core: &Arc<Core>, app: S)
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    if core.is_demo() || core.app_link.queue.get().is_some() {
        return;
    }
    let (key, phones) = match core.db.call(|dbs| read_kept(dbs)).await {
        Ok(k) => k,
        Err(e) => {
            tracing::error!("the app's link: not started, what it keeps cannot be read: {e}");
            return;
        }
    };
    // Each phone has its token and each token of a phone its entry.
    let (phones, orphans, lone_tokens) = {
        let mut tokens = lock(&core.tokens);
        let (kept, orphans): (Vec<PhoneRec>, Vec<PhoneRec>) = phones
            .into_iter()
            .partition(|p| tokens.contains_key(&token_hash(&p.id)));
        let have: std::collections::HashSet<String> = kept.iter().map(|p| p.id.clone()).collect();
        let lone: Vec<String> = tokens
            .iter()
            .filter(|(_, t)| t.kind == KIND && !have.contains(&t.id))
            .map(|(h, _)| h.clone())
            .collect();
        let lone_ids: Vec<String> = lone
            .iter()
            .filter_map(|h| tokens.remove(h))
            .map(|t| t.id)
            .collect();
        (kept, orphans, lone_ids)
    };
    if !orphans.is_empty() || !lone_tokens.is_empty() {
        let gone: Vec<String> = orphans.iter().map(|p| p.id.clone()).collect();
        core.db.post(move |dbs| {
            for id in &gone {
                let _ = dbs
                    .secrets
                    .execute("DELETE FROM phone WHERE id = ?1", params![id]);
            }
            for id in &lone_tokens {
                let _ = dbs.home.execute("DELETE FROM token WHERE id = ?1", params![id]);
            }
        });
    }
    {
        let mut inner = lock(&core.app_link.inner);
        inner.phones = phones.into_iter().map(|p| (p.id.clone(), p)).collect();
        if let Some((certificate, pkcs8)) = key {
            match LinkKey::from_parts(certificate, pkcs8).and_then(|k| keyed(&k)) {
                Ok(k) => inner.key = Some(k),
                Err(e) => tracing::error!(
                    "the app's link: the kept link key cannot be used ({e}); phones are paired again"
                ),
            }
        }
    }
    let (tx, rx) = mpsc::channel(QUEUE);
    let _ = core.app_link.queue.set(tx);
    serve(core, Links { rx }, app, Waits::default());
    if core.app_link.config().is_some() {
        open_at_home(core).await;
    }
}

fn keyed(key: &LinkKey) -> Result<Keyed, homesm_link::Error> {
    Ok(Keyed {
        config: homesm_link::tls::server_config(key)?,
        fingerprint: key.fingerprint()?,
    })
}

/// The home's link key: the one it has, or a new one, kept, then the
/// listener at home opened and the relay told. Made, stored and taken into
/// use inside one critical section, so two first pairings at once cannot
/// leave the stored key another than the one in use.
async fn ensure_key(core: &Arc<Core>) -> Result<String, ApiError> {
    let _one = core.app_link.making_key.lock().await;
    if let Some(k) = &lock(&core.app_link.inner).key {
        return Ok(k.fingerprint.clone());
    }
    let key = LinkKey::generate().map_err(|e| ApiError::internal(e.to_string()))?;
    let k = keyed(&key).map_err(|e| ApiError::internal(e.to_string()))?;
    let (certificate, pkcs8) = (key.certificate.clone(), key.key.to_vec());
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO link_key (id, certificate, key) VALUES (1, ?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET certificate = excluded.certificate, key = excluded.key",
                    params![certificate, pkcs8],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    let fingerprint = k.fingerprint.clone();
    lock(&core.app_link.inner).key = Some(k);
    tracing::info!("the app's link: the home made its link key");
    if let Some(link) = core.remote_link.get() {
        link.set_app_link(core.app_link.config());
    }
    open_at_home(core).await;
    Ok(fingerprint)
}

/// Opens the listener at home (`--link-listen`), once. One that cannot be
/// opened is said, and the link is reached through the relay alone.
async fn open_at_home(core: &Arc<Core>) {
    let Some(at) = core.cfg.link_listen.clone() else {
        return;
    };
    if core
        .app_link
        .opening
        .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let listener = match TcpListener::bind(&at).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(
                "the app's link cannot listen on {at} ({e}); phones reach the home through Remote Link only"
            );
            return;
        }
    };
    if let Ok(local) = listener.local_addr() {
        let _ = core.app_link.at_home.set(local);
        tracing::info!("the app's link answers at home on {local}");
    }
    tokio::spawn(accept_at_home(core.clone(), listener));
}

async fn accept_at_home(core: Arc<Core>, listener: TcpListener) {
    loop {
        let (tcp, peer) = tokio::select! {
            c = listener.accept() => match c {
                Ok(c) => c,
                Err(e) => {
                    tracing::debug!("the app's link: accept: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = core.stop.notified() => return,
        };
        let Some(starting) = core.app_link.at_home_pool.take(peer.ip()) else {
            tracing::debug!("the app's link: no place for a handshake from {peer}; closed");
            continue;
        };
        let _ = tcp.set_nodelay(true);
        let core = core.clone();
        tokio::spawn(async move {
            let Some(config) = core.app_link.config() else {
                return;
            };
            let wait = core.app_link.wait();
            let done = tokio::time::timeout(wait, async {
                let tls = tokio_rustls::TlsAcceptor::from(config).accept(tcp).await.ok()?;
                let exporter = homesm_link::exporter(tls.get_ref().1).ok()?;
                let io: Box<dyn Io> = Box::new(tls);
                handshake(&core, io, exporter, LinkedFrom::Home(peer)).await
            })
            .await;
            drop(starting);
            match done {
                Ok(Some(done)) => finish(&core, done).await,
                Ok(None) => {}
                Err(_) => tracing::debug!("the app's link: a handshake from {peer} did not finish in time"),
            }
        });
    }
}

/// A link that came through the relay: its TLS ended there with the link
/// key (homesm_remote_link's visitor.rs); the inside layer here.
pub(crate) async fn from_relay(core: Arc<Core>, visitor: homesm_remote_link::Visitor) {
    let Some(exporter) = visitor.link else { return };
    let Some(handshake_place) = core.app_link.relay_pool.take(visitor.remote.ip()) else {
        return;
    };
    let from = LinkedFrom::Relay(Relayed {
        remote: visitor.remote,
        post_quantum: visitor.post_quantum,
    });
    let wait = core.app_link.wait();
    let done = tokio::time::timeout(wait, handshake(&core, visitor.io, exporter, from)).await;
    drop(handshake_place);
    if let Ok(Some(done)) = done {
        finish(&core, done).await;
    }
}

// ------------------------------------------------------------ the handshake

/// What a handshake ended with.
enum Done {
    /// A paired phone's link, for the server.
    Link(LinkConn, Linked),
    /// A pairing connection, whose phone has said hello.
    Pair {
        stream: Framed<Box<dyn Io>>,
        claim: Claim,
        secret: Secret,
        exporter: Exporter,
        decide: oneshot::Receiver<Decision>,
        expires: i64,
        _place: OwnedSemaphorePermit,
    },
}

/// A claimed code: the pairing ends when this is dropped, on every way out
/// of the handshake and of the wait for the person's answer, so a claimed
/// code never stays with its secret.
struct Claim {
    core: Arc<Core>,
    person: String,
    phone: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        end_pairing(&self.core, &self.person, &self.phone);
    }
}

/// The source failures are counted by: the relay's address of the visitor
/// from outside, the peer's at home.
fn source(from: &LinkedFrom) -> access::Net {
    match from {
        LinkedFrom::Home(peer) => access::Net::of(peer.ip()),
        LinkedFrom::Relay(r) => access::Net::of(r.remote.ip()),
    }
}

/// Whether `id` may try from `net` now: fewer than [`ATTEMPTS`] failures
/// from that source and fewer than [`ATTEMPTS_OF_ONE`] from all, within
/// the window.
fn may_try(core: &Core, id: &str, net: access::Net, now: i64) -> bool {
    let inner = lock(&core.app_link.inner);
    let under = |key: &str, most: u32| {
        inner
            .failures
            .get(key)
            .is_none_or(|(n, since)| now - since >= ATTEMPTS_WINDOW_MS || *n < most)
    };
    under(&format!("{id}@{net}"), ATTEMPTS) && under(id, ATTEMPTS_OF_ONE)
}

fn failed(core: &Core, id: &str, net: access::Net, now: i64) {
    let mut inner = lock(&core.app_link.inner);
    for (key, _) in [
        (format!("{id}@{net}"), ATTEMPTS),
        (id.to_owned(), ATTEMPTS_OF_ONE),
    ] {
        if !inner.failures.contains_key(&key) && inner.failures.len() >= MAX_FAILURE_ENTRIES {
            inner
                .failures
                .retain(|_, (_, since)| now - *since < ATTEMPTS_WINDOW_MS);
            if inner.failures.len() >= MAX_FAILURE_ENTRIES {
                let oldest = inner
                    .failures
                    .iter()
                    .min_by_key(|(_, (_, since))| *since)
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    inner.failures.remove(&k);
                }
            }
        }
        let entry = inner.failures.entry(key).or_insert((0, now));
        if now - entry.1 >= ATTEMPTS_WINDOW_MS {
            *entry = (0, now);
        }
        entry.0 = entry.0.saturating_add(1);
    }
}

/// A second device tried a code that is claimed: the pairing ends for
/// everyone (its secret wiped), the phone that claimed it is told
/// `taken`, and the page says so.
fn collide(core: &Core, code: &str) {
    let person = {
        let mut inner = lock(&core.app_link.inner);
        let Some(p) = inner.pairings.values_mut().find(|x| x.phone == code) else {
            return;
        };
        p.stage = Stage::Collided;
        p.secret = None;
        p.decide = None;
        if let Some(tell) = p.answer.take() {
            let _ = tell.send(Decision::Taken);
        }
        p.person.clone()
    };
    tracing::warn!("the app's link: a second device tried a pairing code; the pairing ended");
    changed(core, &person);
}

/// The preface, the inside layer, and for a pairing its hello. None when
/// the connection is closed: an unknown phone or code, a generation the
/// home no longer holds, too many failures, a failed handshake, a pairing
/// through the relay.
async fn handshake(
    core: &Arc<Core>,
    mut io: Box<dyn Io>,
    exporter: Exporter,
    from: LinkedFrom,
) -> Option<Done> {
    let place = core.app_link.links.clone().try_acquire_owned().ok()?;
    let preface = tokio::time::timeout(FIRST_LINE_WAIT, inside::read_preface(&mut io))
        .await
        .ok()?
        .ok()?;
    let now = now_ms();
    let net = source(&from);
    // A pairing is at home only.
    if preface.pairing() && !matches!(from, LinkedFrom::Home(_)) {
        return None;
    }
    // The key of the inside layer, and what failures are counted under.
    let (key, counted) = {
        let inner = lock(&core.app_link.inner);
        match &preface {
            Preface::Phone { id, generation } => {
                let p = inner.phones.get(id)?;
                let secret = if *generation == p.generation {
                    &p.secret
                } else if p.generation >= 1 && *generation == p.generation - 1 {
                    p.previous.as_ref()?
                } else {
                    return None;
                };
                (homesm_link::link_key(secret).ok()?, format!("phone:{id}"))
            }
            Preface::Pair { code } => {
                let pairing = inner.pairings.values().find(|x| x.phone == *code)?;
                match pairing.stage {
                    Stage::Waiting if pairing.expires > now => {}
                    Stage::Claimed | Stage::Connected { .. } => {
                        drop(inner);
                        collide(core, code);
                        return None;
                    }
                    _ => return None,
                }
                (pairing.secret.clone()?, format!("pair:{code}"))
            }
        }
    };
    if !may_try(core, &counted, net, now) {
        tracing::debug!("the app's link: {counted} failed too often from {net}; closed");
        return None;
    }
    let prologue = homesm_link::prologue(preface.pairing(), &exporter);
    let mut stream = match inside::respond(io, &key, &prologue).await {
        Ok(s) => s,
        Err(homesm_link::Error::Inside) => {
            failed(core, &counted, net, now);
            tracing::info!("the app's link: a failed handshake for {counted} from {net}");
            return None;
        }
        Err(_) => return None,
    };
    match preface {
        Preface::Phone { id, generation } => {
            let phone_place = core.app_link.phone_place(&id)?;
            // A link with the newest generation: the one before is wiped.
            {
                let mut inner = lock(&core.app_link.inner);
                let p = inner.phones.get_mut(&id)?;
                let wipe = generation == p.generation && p.previous.is_some();
                if wipe {
                    p.previous = None;
                }
                p.last_seen = Some(now);
                seen(core, &id, now, wipe.then_some(generation));
            }
            let (end, ended) = watch::channel(false);
            watch_phone(core, &id, end);
            let mark = Linked {
                phone: id,
                generation,
                exporter: Arc::new(exporter),
                from,
            };
            Some(Done::Link(
                LinkConn {
                    io: Cut::new(stream, &ended),
                    _place: place,
                    _phone: phone_place,
                },
                mark,
            ))
        }
        Preface::Pair { code } => {
            // The code is used: another connection that tries it ends the pairing.
            let (claim, secret, expires, decide) = {
                let mut inner = lock(&core.app_link.inner);
                let pairing = inner
                    .pairings
                    .values_mut()
                    .find(|x| x.phone == code && matches!(x.stage, Stage::Waiting))?;
                let decide = pairing.decide.take()?;
                pairing.stage = Stage::Claimed;
                let claim = Claim {
                    core: core.clone(),
                    person: pairing.person.clone(),
                    phone: code.clone(),
                };
                (claim, pairing.secret.clone()?, pairing.expires, decide)
            };
            let compare = inside::comparison(stream.handshake_hash()).ok()?;
            let hello: Hello = inside::read_json(&mut stream).await.ok()?;
            let name = inside::clean_name(&hello.name)?;
            let model = inside::clean_name(&hello.model)?;
            {
                let mut inner = lock(&core.app_link.inner);
                let p = inner
                    .pairings
                    .get_mut(&claim.person)
                    .filter(|p| p.phone == code && matches!(p.stage, Stage::Claimed))?;
                p.stage = Stage::Connected { name, model, compare };
            }
            changed(core, &claim.person);
            Some(Done::Pair {
                stream,
                claim,
                secret,
                exporter,
                decide,
                expires,
                _place: place,
            })
        }
    }
}

/// Hands a link to the server, or waits for the person's answer to a
/// pairing.
async fn finish(core: &Arc<Core>, done: Done) {
    match done {
        Done::Link(conn, mark) => {
            if let Some(q) = core.app_link.queue.get() {
                let _ = q.send((conn, mark)).await;
            }
        }
        Done::Pair {
            mut stream,
            claim,
            secret,
            exporter,
            decide,
            expires,
            _place,
        } => {
            let left = Duration::from_millis(u64::try_from(expires - now_ms()).unwrap_or(0));
            // The phone hangs up, or anything it sends: the pairing ends.
            let mut probe = [0u8; 1];
            let answer = tokio::select! {
                a = decide => a.ok(),
                _ = stream.read(&mut probe) => None,
                () = tokio::time::sleep(left) => None,
                _ = core.stop.notified() => None,
            };
            let refused = |why: &str| Welcome {
                phone: None,
                generation: None,
                addresses: None,
                refused: Some(why.to_owned()),
            };
            match answer {
                Some(Decision::Pair(told)) => {
                    let made = pair(core, &claim.person, &claim.phone, &secret, &exporter).await;
                    let welcome = match &made {
                        Ok(_) => Welcome {
                            phone: Some(claim.phone.clone()),
                            generation: Some(inside::FIRST_GENERATION),
                            addresses: Some(addresses(core, &claim.person)),
                            refused: None,
                        },
                        Err(_) => refused("refused"),
                    };
                    let _ = inside::write_json(&mut stream, &welcome).await;
                    let _ = told.send(made);
                }
                Some(Decision::Refuse(told)) => {
                    let _ = inside::write_json(&mut stream, &refused("refused")).await;
                    let _ = told.send(Ok(Json::Null));
                }
                Some(Decision::Taken) => {
                    let _ = inside::write_json(&mut stream, &refused("taken")).await;
                }
                None => {
                    let _ = inside::write_json(&mut stream, &refused("expired")).await;
                }
            }
            drop(claim);
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut stream).await;
        }
    }
}

/// Ends a pairing (its secret is wiped as it is dropped) and says so. One
/// that another device ended stays, to be said on the page, until the
/// person starts again or closes it.
fn end_pairing(core: &Core, person: &str, phone: &str) {
    let gone = {
        let mut inner = lock(&core.app_link.inner);
        let mine = inner
            .pairings
            .get(person)
            .is_some_and(|p| p.phone == phone && !matches!(p.stage, Stage::Collided));
        mine && inner.pairings.remove(person).is_some()
    };
    if gone {
        changed(core, person);
    }
}

/// The home's addresses for the link: at home where the pairing's browser
/// reached it, with the link's port; from outside the public name with port
/// 443 when Remote Link gives the home one.
fn addresses(core: &Core, person: &str) -> Vec<String> {
    let mut all: Vec<String> = lock(&core.app_link.inner)
        .pairings
        .get(person)
        .map(|p| vec![p.home.clone()])
        .unwrap_or_default();
    if let Some(public) = public_address(core) {
        all.push(public);
    }
    all
}

/// The home's public name with port 443, when Remote Link gives it one.
fn public_address(core: &Core) -> Option<String> {
    core.remote_link
        .get()
        .and_then(|l| l.status().address)
        .and_then(|a| {
            a.strip_prefix("https://")
                .map(|h| h.trim_end_matches('/').to_owned())
        })
        .map(|name| format!("{name}:443"))
        .filter(|a| homesm_link::code::split_address(a).is_some())
}

/// Pairs the phone: its first secret from the code's secret and the
/// pairing connection's exporter value, its entry and its token.
async fn pair(
    core: &Arc<Core>,
    person: &str,
    id: &str,
    code: &Secret,
    exporter: &Exporter,
) -> Result<Json, ApiError> {
    let secret =
        homesm_link::pairing_secret(code, exporter).map_err(|e| ApiError::internal(e.to_string()))?;
    let (name, model) = {
        let inner = lock(&core.app_link.inner);
        match inner.pairings.get(person).map(|p| &p.stage) {
            Some(Stage::Connected { name, model, .. }) => (name.clone(), model.clone()),
            _ => return Err(ApiError::conflict("the pairing has ended")),
        }
    };
    let now = now_ms();
    let rec = PhoneRec {
        id: id.to_owned(),
        person: person.to_owned(),
        name: name.clone(),
        model,
        paired: now,
        last_seen: None,
        generation: inside::FIRST_GENERATION,
        secret,
        previous: None,
    };
    let token = TokenRec {
        id: id.to_owned(),
        person: person.to_owned(),
        kind: KIND.into(),
        name,
        hash: token_hash(id),
        rights: crate::model::Rights::default(),
        read_all: false,
        created: now,
        last_used: None,
        expires: None,
        pq: None,
        home: None,
    };
    let (r2, secret) = (
        (
            rec.id.clone(),
            rec.person.clone(),
            rec.name.clone(),
            rec.model.clone(),
            rec.paired,
        ),
        blob(&rec.secret),
    );
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO phone (id, person, name, model, paired, generation, secret) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![r2.0, r2.1, r2.2, r2.3, r2.4, inside::FIRST_GENERATION as i64, secret],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    crate::api::save_token(core, &token).await?;
    let json = rec.json();
    lock(&core.tokens).insert(token.hash.clone(), token);
    lock(&core.app_link.inner).phones.insert(rec.id.clone(), rec);
    core.access_changed();
    tracing::info!("the app's link: a phone was paired");
    Ok(json)
}

/// Ends the link of `phone` once its token is gone: the phone was removed,
/// in Settings › Phones or the person's list of devices, or its person.
fn watch_phone(core: &Arc<Core>, phone: &str, end: watch::Sender<bool>) {
    let mut access = core.access.subscribe();
    let (core, hash) = (Arc::downgrade(core), token_hash(phone));
    tokio::spawn(async move {
        // Looked at first, then at every change: a phone removed while its
        // link was being taken is not missed.
        loop {
            {
                let Some(core) = core.upgrade() else { return };
                if !lock(&core.tokens).contains_key(&hash) {
                    end.send_replace(true);
                    return;
                }
            }
            tokio::select! {
                () = end.closed() => return,
                changed = access.changed() => {
                    if changed.is_err() {
                        end.send_replace(true);
                        return;
                    }
                }
            }
        }
    });
}

// ------------------------------------------------------------ the server

/// A link as the server takes it: the connection inside the link, cut off
/// when its phone is removed, holding its place among the links.
pub struct LinkConn {
    io: Cut<Framed<Box<dyn Io>>>,
    _place: OwnedSemaphorePermit,
    _phone: PhonePlace,
}

impl SendAtOnce for LinkConn {
    /// The socket at home was told when it was taken; through the relay the
    /// tunnel's stream sends what it is given.
    fn send_at_once(&self) -> io::Result<()> {
        Ok(())
    }
}

impl AsyncRead for LinkConn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for LinkConn {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// The links whose handshake is done, as the server takes them: each with
/// its mark.
struct Links {
    rx: mpsc::Receiver<(LinkConn, Linked)>,
}

impl axum::serve::Listener for Links {
    type Io = LinkConn;
    type Addr = Linked;

    async fn accept(&mut self) -> (LinkConn, Linked) {
        loop {
            if let Some(c) = self.rx.recv().await {
                return c;
            }
            std::future::pending::<()>().await;
        }
    }

    fn local_addr(&self) -> io::Result<Linked> {
        Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "the links have no address of their own",
        ))
    }
}

/// Serves the links with the core's own service until the core stops, as
/// the tunnel door does (tunnel_door.rs): at the stop no new link is taken,
/// each open one ends when its request is answered, and what is still open
/// [`STOP_WAIT`] later is cut off.
fn serve<S>(core: &Arc<Core>, links: Links, app: S, waits: Waits)
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let core2 = core.clone();
    let cut = Cutoff::default();
    tokio::spawn(async move {
        let cut2 = cut.clone();
        let stop = async move {
            core2.stop.notified().await;
            cut2.after(STOP_WAIT);
        };
        let serving = crate::serving::serve(cut.listener(links), app, waits, stop);
        if let Err(e) = cut.within(serving).await {
            tracing::warn!("the app's link: {e}");
        }
    });
}

/// A layer of [`crate::app`]: a request over the app's link carries, beside
/// its mark, what every other part asks of a request: at home the phone's
/// address (`ConnectInfo<SocketAddr>`, as on the home's listener), from
/// outside the relay's mark ([`Relayed`]), so that everything that asks "at
/// home?" answers as for any visitor from outside.
pub async fn marks(mut request: Request, next: Next) -> Response {
    let from = Linked::of(request.extensions()).map(|l| l.from);
    if from.is_some() {
        // A link is its phone's alone: a cookie or a bearer token sent over
        // it is read nowhere.
        request.headers_mut().remove(header::COOKIE);
        request.headers_mut().remove(header::AUTHORIZATION);
        if refused_to_phone(request.method(), request.uri().path()) {
            return ApiError::forbidden("a phone makes no other credentials").into_response();
        }
    }
    match from {
        Some(LinkedFrom::Home(peer)) => {
            request.extensions_mut().insert(axum::extract::ConnectInfo(peer));
        }
        Some(LinkedFrom::Relay(relayed)) => {
            request.extensions_mut().insert(relayed);
        }
        None => {}
    }
    next.run(request).await
}

/// The routes that make or change a credential, refused to a request over
/// the app's link (a token of the kind `phone`), so that a phone makes no
/// other credentials: `(method, path)` under `/api/v1`, `*` for one segment.
/// Also, in their handlers: a user name or a password in `PATCH
/// /people/{id}` and `POST /people`.
pub const REFUSED_TO_PHONE: &[(&str, &str)] = &[
    ("POST", "/session/sign-in"),
    ("POST", "/tokens"),
    ("POST", "/tokens/assistants"),
    ("POST", "/assistants/authorize"),
    ("POST", "/people/*/second-step"),
    ("DELETE", "/people/*/second-step"),
    ("POST", "/people/*/second-step/confirm"),
    ("POST", "/people/*/calendar-passwords"),
    ("POST", "/calendars/*/feed"),
    ("POST", "/installation/homes/*/invitations"),
    ("POST", "/homes/codes"),
    ("POST", "/phones/pairing"),
    ("DELETE", "/phones/pairing"),
    ("POST", "/phones/pairing/confirm"),
];

/// Whether a request over a link to this path is refused
/// ([`REFUSED_TO_PHONE`]); a home named in the path is looked through.
fn refused_to_phone(method: &axum::http::Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/v1") else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('/').filter(|x| !x.is_empty()).collect();
    // `/api/v1/homes/{home}/api/...` is the same route in that home.
    if parts.len() > 3 && parts[0] == "homes" && parts[2] == "api" {
        parts.drain(..3);
    }
    REFUSED_TO_PHONE.iter().any(|(m, pattern)| {
        let want: Vec<&str> = pattern.split('/').filter(|x| !x.is_empty()).collect();
        *m == method.as_str()
            && want.len() == parts.len()
            && want.iter().zip(&parts).all(|(w, p)| *w == "*" || w == p)
    })
}

// ------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/phones", get(list))
        .route("/phones/pairing", post(begin).delete(end))
        .route("/phones/pairing/confirm", post(confirm))
        .route("/phones/advance", post(advance))
        .route("/phones/{id}", delete(remove))
}

/// What `GET /phones` answers a person, and the topic `phones` sends.
pub fn state_json(core: &Core, person: &str) -> Json {
    let inner = lock(&core.app_link.inner);
    let mut phones: Vec<&PhoneRec> = inner.phones.values().filter(|p| p.person == person).collect();
    phones.sort_by_key(|p| p.paired);
    json!({
        "phones": phones.iter().map(|p| p.json()).collect::<Vec<_>>(),
        "pairing": inner.pairings.get(person).map(Pairing::json),
    })
}

fn changed(core: &Core, person: &str) {
    core.bus.send(
        Topic::Phones {
            person: person.to_owned(),
        },
        state_json(core, person),
    );
}

async fn list(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    Ok(AxJson(state_json(&core, &p.person)).into_response())
}

/// The host a request named in `Host`, without its port.
fn host_of(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?.trim();
    let name = if let Some(rest) = host.strip_prefix('[') {
        format!("[{}]", rest.split(']').next()?)
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h).to_owned()
    };
    (!name.is_empty()).then_some(name)
}

/// `POST /phones/pairing`: a signed-in person at home.
async fn begin(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    FromAway(away): FromAway,
    Peer(peer): Peer,
    headers: HeaderMap,
) -> R {
    if core.is_demo() {
        return Err(ApiError::forbidden("a demo pairs no phone"));
    }
    if p.kind != "signed_in_device" {
        return Err(ApiError::forbidden(
            "a phone is paired by a person signed in at a browser",
        ));
    }
    if away || !peer.is_some_and(access::is_home_network) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "home_network_only",
            "pair a phone at home, on the home network",
        ));
    }
    {
        let inner = lock(&core.app_link.inner);
        let mine = inner.phones.values().filter(|x| x.person == p.person).count();
        if mine >= MAX_PHONES_OF_ONE || inner.phones.len() >= MAX_PHONES {
            return Err(ApiError::limit_reached(
                crate::api::Limit::Phones,
                format!("{MAX_PHONES_OF_ONE} phones a person, {MAX_PHONES} a home"),
            ));
        }
        if !inner.pairings.contains_key(&p.person) && inner.pairings.len() >= MAX_PAIRINGS {
            return Err(ApiError::limit_reached(
                crate::api::Limit::Phones,
                format!("{MAX_PAIRINGS} pairings are under way"),
            ));
        }
    }
    let fingerprint = ensure_key(&core).await?;
    // Its address: where the browser reached the home, on the link's port.
    // A pairing is at home only: the public name is given to the phone in
    // the pairing's answer, for its later links.
    let home = match (host_of(&headers), core.app_link.at_home()) {
        (Some(host), Some(at)) => Some(format!("{host}:{}", at.port())),
        _ => None,
    }
    .filter(|a| homesm_link::code::split_address(a).is_some())
    .ok_or_else(|| ApiError::conflict("the app's link does not answer at home: its listener is not open"))?;
    let phone = homesm_base::ids::new("ph_");
    let secret = Secret::random().map_err(|e| ApiError::internal(e.to_string()))?;
    let code = Code {
        fingerprint,
        secret: secret.clone(),
        phone: phone.clone(),
        addresses: vec![home.clone()],
    }
    .to_text()
    .map_err(|e| ApiError::internal(e.to_string()))?;
    let pairing_ms = core.app_link.pairing_ms();
    let expires = now_ms() + pairing_ms;
    let (answer, decide) = oneshot::channel();
    let pairing = Pairing {
        phone: phone.clone(),
        person: p.person.clone(),
        secret: Some(secret),
        home,
        expires,
        stage: Stage::Waiting,
        decide: Some(decide),
        answer: Some(answer),
    };
    // A new pairing ends the one before.
    let before = lock(&core.app_link.inner)
        .pairings
        .insert(p.person.clone(), pairing);
    if let Some(mut before) = before
        && let Some(tell) = before.answer.take()
    {
        let (told, _) = oneshot::channel();
        let _ = tell.send(Decision::Refuse(told));
    }
    // The code ends by itself after its five minutes.
    {
        let (core, person, phone) = (Arc::downgrade(&core), p.person.clone(), phone.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(u64::try_from(pairing_ms).unwrap_or(0))).await;
            if let Some(core) = core.upgrade() {
                let waiting = lock(&core.app_link.inner)
                    .pairings
                    .get(&person)
                    .is_some_and(|x| x.phone == phone && matches!(x.stage, Stage::Waiting));
                if waiting {
                    end_pairing(&core, &person, &phone);
                }
            }
        });
    }
    changed(&core, &p.person);
    Ok((
        StatusCode::CREATED,
        AxJson(json!({ "state": "waiting", "expires": format_rfc3339(expires), "code": code })),
    )
        .into_response())
}

/// Sends the person's answer to the pairing's connection, and waits for
/// how it ended.
async fn answer(core: &Arc<Core>, person: &str, yes: bool) -> Result<Option<Json>, ApiError> {
    let (tell, connected, phone) = {
        let mut inner = lock(&core.app_link.inner);
        let Some(pairing) = inner.pairings.get_mut(person) else {
            return Ok(None);
        };
        let connected = matches!(pairing.stage, Stage::Connected { .. });
        if yes && !connected {
            return Err(ApiError::conflict("no phone has connected with the code yet"));
        }
        // One another device ended is closed by the person.
        if matches!(pairing.stage, Stage::Collided) {
            inner.pairings.remove(person);
            drop(inner);
            changed(core, person);
            return Ok(Some(Json::Null));
        }
        (pairing.answer.take(), connected, pairing.phone.clone())
    };
    if !connected {
        end_pairing(core, person, &phone);
        return Ok(Some(Json::Null));
    }
    let Some(tell) = tell else {
        return Err(ApiError::conflict("the pairing is being answered already"));
    };
    let (told, outcome) = oneshot::channel();
    let decision = if yes {
        Decision::Pair(told)
    } else {
        Decision::Refuse(told)
    };
    if tell.send(decision).is_err() {
        end_pairing(core, person, &phone);
        return Err(ApiError::conflict("the phone is gone; pair it again"));
    }
    match tokio::time::timeout(HANDSHAKE_WAIT, outcome).await {
        Ok(Ok(made)) => made.map(Some),
        _ => Err(ApiError::conflict("the phone is gone; pair it again")),
    }
}

async fn confirm(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    match answer(&core, &p.person, true).await? {
        Some(phone) => {
            changed(&core, &p.person);
            Ok(AxJson(phone).into_response())
        }
        None => Err(ApiError::not_found("pairing")),
    }
}

async fn end(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    answer(&core, &p.person, false).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /phones/advance`, on a link only: the secret moves forward from
/// the one this link used, which must be the newest the home holds (a link
/// of an older generation is answered `409`, and the phone links again).
/// One move at a time; the answer goes only once the new secret is written.
async fn advance(State(core): State<Arc<Core>>, Auth(p): Auth, request_link: LinkMark) -> R {
    let Some(mark) = request_link.0.filter(|m| m.phone == p.token) else {
        return Err(ApiError::forbidden(
            "the secret moves forward on the app's link only",
        ));
    };
    let _one = core.app_link.advancing.lock().await;
    let (id, generation, next, used) = {
        let inner = lock(&core.app_link.inner);
        let Some(phone) = inner.phones.get(&mark.phone) else {
            return Err(ApiError::unauthorized());
        };
        if mark.generation != phone.generation {
            return Err(ApiError::conflict(
                "this link's secret is older than the one the home holds; link again",
            ));
        }
        let next = homesm_link::advance(&phone.secret, &mark.exporter)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        (phone.id.clone(), phone.generation + 1, next, phone.secret.clone())
    };
    #[cfg(test)]
    if core
        .app_link
        .fail_next_write
        .swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        return Err(ApiError::internal("the test's write failed"));
    }
    let (id2, g, n, u) = (
        id.clone(),
        i64::try_from(generation).unwrap_or(i64::MAX),
        blob(&next),
        blob(&used),
    );
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "UPDATE phone SET generation = ?2, secret = ?3, previous = ?4 WHERE id = ?1",
                    params![id2, g, n, u],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut inner = lock(&core.app_link.inner);
        let Some(phone) = inner.phones.get_mut(&id) else {
            return Err(ApiError::unauthorized());
        };
        phone.previous = Some(used);
        phone.secret = next;
        phone.generation = generation;
    }
    Ok(AxJson(json!({ "generation": generation })).into_response())
}

async fn remove(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let owner = lock(&core.app_link.inner)
        .phones
        .get(&id)
        .map(|x| x.person.clone());
    match owner {
        Some(owner) if owner == p.person || p.is_admin() => {
            forget(&core, &id).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _ => Err(ApiError::not_found("phone")),
    }
}

/// Removes a phone: its entry, its secrets and its token; its links close
/// at once. Also when its token was removed from the list of devices.
pub(crate) async fn forget(core: &Arc<Core>, id: &str) -> Result<(), ApiError> {
    let person = lock(&core.app_link.inner).phones.remove(id).map(|p| p.person);
    lock(&core.tokens).remove(&token_hash(id));
    core.access_changed();
    let id2 = id.to_owned();
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute("DELETE FROM phone WHERE id = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute("DELETE FROM token WHERE id = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await?;
    if let Some(person) = person {
        changed(core, &person);
    }
    Ok(())
}

/// Removes every phone of a person who was removed.
pub(crate) async fn forget_person(core: &Arc<Core>, person: &str) {
    let ids: Vec<String> = lock(&core.app_link.inner)
        .phones
        .values()
        .filter(|p| p.person == person)
        .map(|p| p.id.clone())
        .collect();
    lock(&core.app_link.inner).pairings.remove(person);
    for id in ids {
        if let Err(e) = forget(core, &id).await {
            tracing::warn!(
                "the app's link: a removed person's phone could not be removed: {}",
                e.message
            );
        }
    }
}

/// The link's mark of a request, if it came over the app's link.
pub struct LinkMark(pub Option<Linked>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for LinkMark {
    type Rejection = Infallible;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(LinkMark(Linked::of(&parts.extensions).cloned()))
    }
}

#[cfg(test)]
mod tests;
