//! The MCP server (docs/contracts/mcp.md): AI assistants use the home
//! through `POST /mcp/v1` on the core's own HTTP server, with a connection
//! for an AI assistant (a token of kind `ai_assistant`) and its person's
//! rights narrowed to the connection's level.
//!
//! Streamable HTTP with JSON-RPC 2.0, in the revision 2026-07-28 (every
//! request on its own, its version and the client's capabilities in
//! `_meta`) and in the revisions 2025-11-25 and 2025-06-18 (an `initialize`
//! handshake and a session). The tools are in [`tools`].
//!
//! Everything kept here has a limit: sessions, confirmations waiting, and
//! the count of requests per connection and minute. Drafts of rules,
//! routines and scenes are in [`drafting`] and `crate::drafts`, those of
//! pages in [`pages`] and `crate::page_drafts`.
//!
//! From the home's network a connection is made in Settings and comes with
//! its token. From away the endpoint answers once an administrator has let
//! assistants connect from there, and only connections made with OAuth
//! ([`oauth`]).

pub mod calendar;
pub mod drafting;
pub mod oauth;
pub mod pages;
pub mod tools;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use homesm_base::time::{HOUR, MINUTE, now_ms};
use homesm_base::{Cause, CauseBy};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::{mpsc, oneshot};

use crate::access;
use crate::api::{ApiError, Auth, Body as ApiBody};
use crate::commands::Who;
use crate::core::{Core, TokenRec, lock};
use crate::model::{Right, Rights};
use crate::region::Clock;

use self::tools::{Confirmation, Question, Step};

/// The endpoint's path.
pub const PATH: &str = "/mcp/v1";
/// The kind of token a connection for an AI assistant is.
pub const KIND: &str = "ai_assistant";
/// The revision served without a session.
pub const MODERN: &str = "2026-07-28";
/// The revisions served with a session, newest first.
pub const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];

/// A request's body.
pub const MAX_BODY: usize = 64 * 1024;
/// Requests per connection and minute.
pub const CALLS_PER_MINUTE: u32 = 120;
/// Calls that draft, change or withdraw a draft, per connection and minute.
pub const DRAFTS_PER_MINUTE: u32 = 10;
/// Connections per person.
pub const MAX_CONNECTIONS: usize = 10;
/// Sessions (2025 revisions) per connection, and in all.
pub const SESSIONS_PER_CONNECTION: usize = 8;
pub const MAX_SESSIONS: usize = 64;
/// A session unused this long ends.
pub const SESSION_IDLE_MS: i64 = HOUR;
/// Confirmations waiting (2026-07-28) per connection, and in all.
pub const PENDING_PER_CONNECTION: usize = 8;
pub const MAX_PENDING: usize = 64;
/// How long a confirmation may take, in either revision.
pub const CONFIRM_MS: i64 = 5 * MINUTE;
/// How long an answer's stream stays silent while a person is asked. A
/// comment line follows, so that nothing between the home and the client
/// takes the stream for dead: the edge in front of the connector gateway
/// waits 120 seconds between two pieces of an answer.
pub const QUIET_MS: i64 = 25 * 1000;
/// The comment line: a client passes over a line that begins with a colon.
const WAITING: &[u8] = b": waiting

";
// Four lines fit into the time an edge waits, so one that is late or lost
// does not end a stream.
const _: () = assert!(QUIET_MS * 4 < 120 * 1000);
/// Connections whose count of requests is kept; beyond it, old minutes go.
const MAX_COUNTED: usize = 1024;

const SESSION_HEADER: &str = "mcp-session-id";

// ------------------------------------------------------------------ state

/// What the server keeps between requests.
#[derive(Default)]
pub struct Mcp {
    state: Mutex<McpState>,
    /// The drafts of AI assistants (`crate::drafts`).
    pub drafts: crate::drafts::Drafts,
    /// Assistants that connect from away: the setting, clients, codes and
    /// connections made with OAuth.
    pub oauth: oauth::OAuth,
}

#[derive(Default)]
struct McpState {
    sessions: HashMap<String, Session>,
    pending: HashMap<String, Pending>,
    /// Per connection: the minute and the requests in it.
    counted: HashMap<String, (i64, u32)>,
    /// Per connection: the minute and the drafting calls in it.
    drafting: HashMap<String, (i64, u32)>,
    /// Counts up at every use of a session or a confirmation: the lowest is
    /// the least recently used.
    next: u64,
}

struct Session {
    conn: String,
    version: &'static str,
    elicitation: bool,
    used: i64,
    order: u64,
    /// The confirmation this session's client is asked for: the id of the
    /// server's request and where its answer goes.
    waiting: Option<(String, oneshot::Sender<Json>)>,
}

/// A confirmation asked with `input_required` (2026-07-28).
struct Pending {
    conn: String,
    tool: String,
    args: Json,
    made: i64,
    order: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// The state belongs to this call and was waiting: it is used up now.
    Valid,
    /// Unknown, expired, used already, or for another call.
    Invalid,
}

/// Counts a call of a connection in this minute; answers the seconds to
/// wait when it made `max` already.
fn tick(counted: &mut HashMap<String, (i64, u32)>, conn: &str, now: i64, max: u32) -> Option<i64> {
    let minute = now.div_euclid(MINUTE);
    if counted.len() >= MAX_COUNTED && !counted.contains_key(conn) {
        counted.retain(|_, (m, _)| *m == minute);
    }
    let e = counted.entry(conn.to_owned()).or_insert((minute, 0));
    if e.0 != minute {
        *e = (minute, 0);
    }
    if e.1 >= max {
        return Some(((minute + 1) * MINUTE - now + 999) / 1000);
    }
    e.1 += 1;
    None
}

impl Mcp {
    /// Counts a request; answers the seconds to wait when the connection
    /// sent too many this minute.
    pub fn count(&self, conn: &str, now: i64) -> Option<i64> {
        tick(&mut lock(&self.state).counted, conn, now, CALLS_PER_MINUTE)
    }

    /// Counts a call that drafts, changes or withdraws a draft.
    pub fn count_drafting(&self, conn: &str, now: i64) -> Option<i64> {
        tick(&mut lock(&self.state).drafting, conn, now, DRAFTS_PER_MINUTE)
    }

    /// Opens a session; ends the least recently used one when a limit
    /// would be passed.
    fn open_session(&self, conn: &str, version: &'static str, elicitation: bool, now: i64) -> String {
        let mut st = lock(&self.state);
        st.sessions.retain(|_, s| now - s.used < SESSION_IDLE_MS);
        let oldest = |st: &McpState, mine: bool| {
            st.sessions
                .iter()
                .filter(|(_, s)| !mine || s.conn == conn)
                .min_by_key(|(_, s)| s.order)
                .map(|(k, _)| k.clone())
        };
        if st.sessions.values().filter(|s| s.conn == conn).count() >= SESSIONS_PER_CONNECTION
            && let Some(k) = oldest(&st, true)
        {
            st.sessions.remove(&k);
        }
        if st.sessions.len() >= MAX_SESSIONS
            && let Some(k) = oldest(&st, false)
        {
            st.sessions.remove(&k);
        }
        let id = homesm_base::ids::secret(32);
        st.next += 1;
        let order = st.next;
        st.sessions.insert(
            id.clone(),
            Session {
                conn: conn.to_owned(),
                version,
                elicitation,
                used: now,
                order,
                waiting: None,
            },
        );
        id
    }

    /// The session's revision and whether its client can be asked, when it
    /// is open and belongs to this connection.
    fn touch_session(&self, id: &str, conn: &str, now: i64) -> Option<(&'static str, bool)> {
        let mut st = lock(&self.state);
        st.next += 1;
        let order = st.next;
        let s = st.sessions.get_mut(id)?;
        if s.conn != conn {
            return None;
        }
        if now - s.used >= SESSION_IDLE_MS {
            st.sessions.remove(id);
            return None;
        }
        s.used = now;
        s.order = order;
        Some((s.version, s.elicitation))
    }

    fn close_session(&self, id: &str, conn: &str) -> bool {
        let mut st = lock(&self.state);
        if st.sessions.get(id).is_some_and(|s| s.conn == conn) {
            st.sessions.remove(id);
            true
        } else {
            false
        }
    }

    /// Sessions open now.
    pub fn sessions(&self) -> usize {
        lock(&self.state).sessions.len()
    }

    /// Notes that a session's client is asked to confirm; false when it is
    /// asked for another already.
    fn wait_in_session(&self, id: &str, request: String, tx: oneshot::Sender<Json>) -> bool {
        let mut st = lock(&self.state);
        match st.sessions.get_mut(id) {
            Some(s) if s.waiting.is_none() => {
                s.waiting = Some((request, tx));
                true
            }
            _ => false,
        }
    }

    fn stop_waiting(&self, id: &str, request: &str) {
        let mut st = lock(&self.state);
        if let Some(s) = st.sessions.get_mut(id)
            && s.waiting.as_ref().is_some_and(|(r, _)| r == request)
        {
            s.waiting = None;
        }
    }

    /// Hands a client's answer to the request it answers.
    fn deliver(&self, id: &str, conn: &str, request: &Json, answer: Json) -> bool {
        let mut st = lock(&self.state);
        let Some(s) = st.sessions.get_mut(id).filter(|s| s.conn == conn) else {
            return false;
        };
        let matches = s
            .waiting
            .as_ref()
            .is_some_and(|(r, _)| request.as_str() == Some(r.as_str()));
        if !matches {
            return false;
        }
        match s.waiting.take() {
            Some((_, tx)) => tx.send(answer).is_ok(),
            None => false,
        }
    }

    /// Keeps a confirmation for a later call; answers its `requestState`.
    fn add_pending(&self, conn: &str, tool: &str, args: &Json, now: i64) -> String {
        let mut st = lock(&self.state);
        st.pending.retain(|_, p| now - p.made < CONFIRM_MS);
        let oldest = |st: &McpState, mine: bool| {
            st.pending
                .iter()
                .filter(|(_, p)| !mine || p.conn == conn)
                .min_by_key(|(_, p)| p.order)
                .map(|(k, _)| k.clone())
        };
        if st.pending.values().filter(|p| p.conn == conn).count() >= PENDING_PER_CONNECTION
            && let Some(k) = oldest(&st, true)
        {
            st.pending.remove(&k);
        }
        if st.pending.len() >= MAX_PENDING
            && let Some(k) = oldest(&st, false)
        {
            st.pending.remove(&k);
        }
        let key = homesm_base::ids::secret(32);
        st.next += 1;
        let order = st.next;
        st.pending.insert(
            key.clone(),
            Pending {
                conn: conn.to_owned(),
                tool: tool.to_owned(),
                args: args.clone(),
                made: now,
                order,
            },
        );
        key
    }

    /// Uses up a confirmation's state if it belongs to this call.
    fn take_pending(&self, state: &str, conn: &str, tool: &str, args: &Json, now: i64) -> Taken {
        let mut st = lock(&self.state);
        let ok = st.pending.get(state).is_some_and(|p| {
            p.conn == conn && p.tool == tool && &p.args == args && now - p.made < CONFIRM_MS
        });
        if ok {
            st.pending.remove(state);
            Taken::Valid
        } else {
            Taken::Invalid
        }
    }

    /// Confirmations waiting now.
    pub fn pending(&self) -> usize {
        lock(&self.state).pending.len()
    }
}

// ------------------------------------------------------------------ who calls

/// The connection a request came with, and what it may do now.
#[derive(Debug, Clone)]
pub struct Caller {
    /// The connection's token id.
    pub conn: String,
    pub conn_name: String,
    pub person: String,
    pub person_name: String,
    /// `See` or `Control`.
    pub level: Right,
    /// The person's rights, narrowed to the level.
    pub rights: Rights,
    /// An administrator's connection reads every entry of the activity log.
    pub read_all: bool,
    /// The address the request came from.
    pub peer: Option<IpAddr>,
    /// Whether the installation is a building.
    pub building: bool,
    /// The home the connection was made in and serves.
    pub home: String,
    /// Whether the connection was made from away, with OAuth.
    pub away: bool,
}

impl Caller {
    /// The connection as the API sees an asker, for what is worked out the
    /// same way for both (who is home).
    pub fn principal(&self) -> crate::api::Principal {
        crate::api::Principal {
            person: self.person.clone(),
            rights: self.rights.clone(),
            read_all: self.read_all,
            token: self.conn.clone(),
            kind: KIND.into(),
            home: self.home.clone(),
            installation: Right::None,
            building: self.building,
        }
    }

    pub fn who(&self) -> Who {
        Who {
            person: Some(self.person.clone()),
            rights: self.rights.clone(),
            home: Some(self.home.clone()),
            ignores_quiet_hours: false,
            by_hand: false,
            words: Vec::new(),
        }
    }
    /// The right for a device of the connection's home, with what is
    /// personal (`Model::right_of`); none for another home's.
    pub fn device_right(&self, m: &crate::model::Model, device: &str) -> Right {
        if m.device_home(device) != Some(self.home.as_str()) {
            return Right::None;
        }
        // A personal calendar exists for an assistant only with its
        // owner's `ai` on (api.md, "Owners, levels and rights").
        if m.calendars.get(device).is_some_and(|s| s.personal() && !s.ai) {
            return Right::None;
        }
        m.right_of(Some(&self.person), &self.rights, device)
    }
    /// The right for a place of the connection's home; none for another's.
    pub fn place_right(&self, m: &crate::model::Model, place: &str) -> Right {
        if m.place_home(place) != Some(self.home.as_str()) {
            return Right::None;
        }
        m.right_for_place(&self.rights, place)
    }
    /// The person, through this connection.
    pub fn cause(&self) -> Cause {
        Cause {
            by: CauseBy::Person,
            id: Some(self.person.clone()),
            parent: Some(self.conn.clone()),
        }
    }
}

/// Rights no wider than `level`: never configure or administer; protected
/// kinds only for a connection that may control.
pub fn narrow(r: &Rights, level: Right) -> Rights {
    Rights {
        home: r.home.min(level),
        places: r
            .places
            .iter()
            .map(|(k, v)| (k.clone(), (*v).min(level)))
            .collect(),
        devices: r
            .devices
            .iter()
            .map(|(k, v)| (k.clone(), (*v).min(level)))
            .collect(),
        protected_kinds: r.protected_kinds && level >= Right::Control,
        valid: r.valid.clone(),
        home_network_only: r.home_network_only,
        shared: r.shared.map(|s| s.min(level)),
        chat: None,
    }
}

/// Whether the connection's person may use the home now from `peer`: their
/// hours, and the home's network when their rights allow only that. MCP's
/// own rule lets in Tailscale's addresses; a person's does not.
pub fn admits(core: &Core, c: &Caller, peer: Option<IpAddr>) -> Option<Response> {
    let m = lock(&core.model);
    let person = m.people.get(&c.person)?;
    // In a building, the person's membership in the connection's home.
    let rights = crate::building::rights_in(&m, person, &c.home).unwrap_or_default();
    let r = access::refusal(&rights, m.tz_of(&c.home), peer, now_ms())?;
    let e = ApiError::refused(r);
    Some(rpc_error(
        StatusCode::FORBIDDEN,
        None,
        403,
        &e.message,
        Some(e.error_json()),
    ))
}

/// The token of a request's `Authorization: Bearer <token>` header. The
/// scheme's name is read without regard to case (RFC 9110, 11.1), as the
/// connector gateway reads it before it passes the header on as it came:
/// the home and the gateway must read one header as the same token. Whoever
/// asks for the token of an MCP request asks here.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// The connection of a request's bearer token, if it is one for an AI
/// assistant that has not ended and whose person is still there.
pub fn caller(core: &Core, headers: &HeaderMap) -> Option<Caller> {
    // In a demo every request is a guest's, with no token (demo.rs):
    // the tools are listed as for a connection that may control, and the
    // demo's rule refuses each one that changes anything.
    if let Some(demo) = &core.demo {
        let tok = demo.visitor(headers)?;
        let m = lock(&core.model);
        let person = m.people.get(&tok.person)?;
        let home = crate::model::FIRST_HOME.to_owned();
        let base = crate::building::rights_in(&m, person, &home)?;
        return Some(Caller {
            conn: tok.id.clone(),
            conn_name: tok.name.clone(),
            person: person.id.clone(),
            person_name: person.name.clone(),
            level: Right::Control,
            rights: narrow(&base, Right::Control),
            read_all: base.is_admin(),
            building: m.building.on,
            peer: None,
            home,
            // A demo's guest holds no connection made with OAuth.
            away: false,
        });
    }
    let secret = bearer(headers)?;
    let hash = access::hash_secret(secret);
    let now = now_ms();
    let tok = {
        let mut tokens = lock(&core.tokens);
        let t = tokens.get_mut(&hash)?;
        if t.kind != KIND || t.expires.is_some_and(|e| e < now) {
            return None;
        }
        if t.last_used.is_none_or(|l| now - l > 10 * MINUTE) {
            let id = t.id.clone();
            core.db.post(move |dbs| {
                let _ = dbs
                    .home
                    .execute("UPDATE token SET last_used = ?1 WHERE id = ?2", params![now, id]);
            });
        }
        t.last_used = Some(now);
        t.clone()
    };
    // A connection made from away serves while its access token lives; one
    // made in Settings has no end. A token with an end and nothing kept
    // beside it is what is left of a connection from away, and serves nobody.
    let away = match core.mcp.oauth.access_until(&tok.id) {
        Some(until) if until < now => return None,
        Some(_) => true,
        None if tok.expires.is_some() => return None,
        None => false,
    };
    let m = lock(&core.model);
    let person = m.people.get(&tok.person)?;
    let level = if tok.rights.home >= Right::Control {
        Right::Control
    } else {
        Right::See
    };
    let home = tok
        .home
        .clone()
        .filter(|h| m.is_home(h))
        .unwrap_or_else(|| crate::model::FIRST_HOME.to_owned());
    // In a building, the person's rights in that home; a connection whose
    // person is no longer a member there ends.
    let base = crate::building::rights_in(&m, person, &home)?;
    Some(Caller {
        conn: tok.id,
        conn_name: tok.name,
        person: person.id.clone(),
        person_name: person.name.clone(),
        level,
        rights: narrow(&base, level),
        read_all: base.is_admin(),
        building: m.building.on,
        peer: None,
        home,
        away,
    })
}

// ------------------------------------------------------------------ routes

/// The endpoint, and what OAuth serves beside it for assistants from away
/// (at home those addresses answer that there is none).
pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route(PATH, post(endpoint).delete(end_session))
        .merge(oauth::routes())
}

/// Managing connections, under `/api/v1`.
pub fn api_routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/tokens/assistants", post(connection_add))
        .merge(oauth::page::routes())
}

/// How a request reached the home, as the MCP endpoint and the OAuth
/// addresses judge it (docs/contracts/mcp.md, "When the home answers from
/// away"). It is read in one place, [`Via::of`], and whether it is from away
/// is judged in one, [`oauth::is_away`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// On the home's own listener, from this address. A request the core
    /// sends itself has none.
    Listener(Option<IpAddr>),
    /// Through the relay (Remote Link, [`access::Relayed`]): from away
    /// whatever address the relay named for the visitor, which is kept to
    /// count the sender's requests and says nothing else.
    Relay(IpAddr),
    /// Through a tunnel module's door ([`access::Tunnel`]): near when the
    /// address the module named for the visitor is of the tunnel's own
    /// network ([`tunnel_nearby`]: a token made in Settings serves it), from
    /// away when it is public or this machine's (it came from the internet through the far end
    /// of the tunnel); OAuth is never offered through the door, and it is
    /// never the home's network (a person limited to it is refused).
    Tunnel(IpAddr),
}

impl Via {
    /// How the request with these extensions arrived.
    pub fn of(ext: &Extensions) -> Via {
        if let Some(relayed) = ext.get::<access::Relayed>() {
            return Via::Relay(relayed.remote.ip().to_canonical());
        }
        if let Some(visitor) = access::Tunnel::of(ext) {
            return Via::Tunnel(visitor.ip().to_canonical());
        }
        Via::Listener(
            ext.get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip().to_canonical()),
        )
    }

    /// The address of the connection on the home's listener, as
    /// [`crate::api::peer_of`] answers it: none for a request through the
    /// relay or a tunnel, so that no question about the home's network is
    /// answered yes for one.
    pub fn peer(self) -> Option<IpAddr> {
        match self {
            Via::Listener(peer) => peer,
            Via::Relay(_) | Via::Tunnel(_) => None,
        }
    }

    /// The address a sender's requests are counted under: the connection's
    /// own, or the one the relay or the tunnel module named.
    pub fn sender(self) -> Option<IpAddr> {
        match self {
            Via::Listener(peer) => peer,
            Via::Relay(visitor) | Via::Tunnel(visitor) => Some(visitor),
        }
    }

    /// Whether the MCP server answers it as near (docs/contracts/mcp.md):
    /// this machine, the home's network and Tailscale's range on the home's
    /// listener, and the same addresses through a tunnel module's door;
    /// never through the relay, and never a request without an address.
    pub fn near(self) -> bool {
        match self {
            Via::Listener(peer) => peer.is_some_and(nearby),
            Via::Relay(_) => false,
            Via::Tunnel(visitor) => tunnel_nearby(visitor),
        }
    }
}

/// Whether a visitor through a tunnel module's door is of the tunnel's own
/// network: an address [`nearby`] calls near that is not this machine's (no
/// visitor through a tunnel is this machine, whatever address the module
/// names), over IPv4, IPv6 and IPv4 written as IPv6.
pub fn tunnel_nearby(visitor: IpAddr) -> bool {
    nearby(visitor) && !visitor.to_canonical().is_loopback()
}

impl<S: Send + Sync> FromRequestParts<S> for Via {
    type Rejection = Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Via::of(&parts.extensions))
    }
}

/// Whether a request is let in before its token is looked at: from this
/// machine and the home's network as [`refusal`] says; from away once
/// assistants may connect from there, whatever its `Origin` (a request from
/// away comes with an access token made with OAuth, which a web page does
/// not have).
fn let_in(core: &Core, via: Via, headers: &HeaderMap) -> Option<Response> {
    if oauth::open(core, via) {
        return None;
    }
    refusal(via, headers)
}

async fn endpoint(State(core): State<Arc<Core>>, via: Via, headers: HeaderMap, body: Body) -> Response {
    if let Some(r) = let_in(&core, via, &headers) {
        return r;
    }
    match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => handle(&core, &headers, b, via).await,
        Err(e) => body_refused(e),
    }
}

/// The answer to a body that could not be read whole: `413` past
/// [`MAX_BODY`], `408` for one that stopped arriving (serving.rs), `400` for
/// one that broke off. Every way in reads its bodies here: the home's
/// listener, the tunnel door and the relay.
fn body_refused(e: axum::Error) -> Response {
    if crate::serving::among::<http_body_util::LengthLimitError>(&e).is_some() {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            None,
            413,
            "a request's body is at most 64 KiB",
            None,
        );
    }
    if let Some(s) = crate::serving::stopped(&e) {
        return rpc_error(StatusCode::REQUEST_TIMEOUT, None, 408, &s.to_string(), None);
    }
    rpc_error(
        StatusCode::BAD_REQUEST,
        None,
        400,
        "the request's body broke off",
        None,
    )
}

async fn end_session(State(core): State<Arc<Core>>, via: Via, headers: HeaderMap) -> Response {
    if let Some(r) = let_in(&core, via, &headers) {
        return r;
    }
    let Some(c) = caller(&core, &headers) else {
        return unauthorized(&core, &headers, via);
    };
    if let Some(r) = admits(&core, &c, via.peer()) {
        return r;
    }
    if !made_for(&c, via) {
        return unauthorized(&core, &headers, via);
    }
    match headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()) {
        None => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        Some(sid) if core.mcp.close_session(sid, &c.conn) => StatusCode::NO_CONTENT.into_response(),
        Some(_) => rpc_error(StatusCode::NOT_FOUND, None, 404, "no such session", None),
    }
}

/// Only this machine and private networks, on the home's listener or through
/// a tunnel module ([`Via::near`]); an `Origin` only of the core's own. What
/// [`let_in`] answers a request that is not let in from away: one through
/// the relay has no address of the home's listener, and is refused here
/// whatever address the relay names for it.
pub(crate) fn refusal(via: Via, headers: &HeaderMap) -> Option<Response> {
    if !via.near() {
        return Some(rpc_error(
            StatusCode::FORBIDDEN,
            None,
            403,
            "the MCP server answers only this machine and the home network",
            None,
        ));
    }
    if !same_origin(headers) {
        return Some(rpc_error(
            StatusCode::FORBIDDEN,
            None,
            403,
            "requests from web pages of other addresses are refused",
            None,
        ));
    }
    None
}

pub fn nearby(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => nearby_v4(a),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return nearby_v4(v4);
            }
            let first = a.segments()[0];
            a.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
    }
}

fn nearby_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    a.is_loopback() || a.is_private() || a.is_link_local() || (o[0] == 100 && o[1] & 0xc0 == 64)
}

/// Whether a request names no page's origin, or that of the address it asks.
pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    match (rest, host) {
        (Some(r), Some(h)) => r.eq_ignore_ascii_case(h),
        _ => false,
    }
}

// ------------------------------------------------------------------ messages

/// Answers one POSTed message that arrived `via`. MCP's own rule on where a
/// request comes from and on the origin is checked already; the person's
/// hours and network here.
pub async fn handle(core: &Arc<Core>, headers: &HeaderMap, body: Bytes, via: Via) -> Response {
    let Some(mut c) = caller(core, headers) else {
        return unauthorized(core, headers, via);
    };
    c.peer = via.peer();
    if let Some(r) = admits(core, &c, via.peer()) {
        return r;
    }
    if !made_for(&c, via) {
        return unauthorized(core, headers, via);
    }
    if let Some(wait) = core.mcp.count(&c.conn, now_ms()) {
        let mut r = rpc_error(
            StatusCode::TOO_MANY_REQUESTS,
            None,
            429,
            "too many requests: at most 120 a minute",
            Some(json!({ "retry_after_s": wait })),
        );
        if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return r;
    }
    if body.len() > MAX_BODY {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            None,
            413,
            "a request's body is at most 64 KiB",
            None,
        );
    }
    let msg: Json = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                None,
                -32700,
                "the body is not JSON",
                None,
            );
        }
    };
    let Json::Object(obj) = msg else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            None,
            -32600,
            "one JSON-RPC message is needed; batches are not accepted",
            None,
        );
    };
    if obj.get("jsonrpc").and_then(Json::as_str) != Some("2.0") {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            None,
            -32600,
            "not a JSON-RPC 2.0 message",
            None,
        );
    }
    let id = obj.get("id").cloned();
    let method = obj.get("method").and_then(Json::as_str).map(str::to_owned);
    let Some(method) = method else {
        // An answer to a request of the server's: a confirmation.
        if let Some(id) = id.filter(|_| obj.contains_key("result") || obj.contains_key("error")) {
            let answer = obj.get("result").cloned().unwrap_or(Json::Null);
            let sid = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok());
            if let Some(sid) = sid
                && core.mcp.deliver(sid, &c.conn, &id, answer)
            {
                return StatusCode::ACCEPTED.into_response();
            }
            return rpc_error(
                StatusCode::BAD_REQUEST,
                None,
                -32600,
                "nothing the server asked is waiting for this answer",
                None,
            );
        }
        return rpc_error(StatusCode::BAD_REQUEST, None, -32600, "a method is needed", None);
    };
    let Some(id) = id else {
        // A notification: nothing to answer.
        return StatusCode::ACCEPTED.into_response();
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            None,
            -32600,
            "a request's id is a string or an integer",
            None,
        );
    }
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Some(id),
            -32602,
            "params must be an object",
            None,
        );
    }
    let version = params
        .get("_meta")
        .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
        .and_then(Json::as_str)
        .map(str::to_owned);
    if let Some(v) = version {
        return modern(core, &c, headers, id, &method, &params, &v).await;
    }
    if method == "initialize" {
        return initialize(core, &c, id, &params);
    }
    if let Some(sid) = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()) {
        return legacy(core, &c, headers, sid, id, &method, &params).await;
    }
    rpc_error(
        StatusCode::BAD_REQUEST,
        Some(id),
        -32602,
        "a request needs io.modelcontextprotocol/protocolVersion and clientCapabilities in _meta (revision 2026-07-28), or a session opened with initialize",
        None,
    )
}

fn server_info() -> Json {
    json!({ "name": "homesm", "title": "HomeSM", "version": crate::this_build::version() })
}

const INSTRUCTIONS: &str = "HomeSM runs this home. list_places and list_devices give the ids the other tools take; describe_device gives the commands a device takes and their arguments. Values are in the units given and times in UTC; the text of each answer gives times in the home's time zone. Commands to locks, alarms, garage doors and gates are sent only after the person has confirmed them. To make a rule, a routine or a scene, read_rule_format gives the format and this home's names, and draft_automation stores it as a draft that the person checks and switches on in HomeSM. To make a page of their home screen (a dashboard), read_page_format gives the format, and draft_page stores it as a draft that the person looks at and adds in HomeSM.";

/// The server's instructions for a connection, with how its person reads:
/// the answers stay in the API's units, and the assistant writes to them.
fn instructions(core: &Core, c: &Caller) -> String {
    let m = lock(&core.model);
    let (own, fahrenheit) = (m.region_of(&c.person), m.fahrenheit(&c.person));
    let mut to = vec![format!("temperatures in °{}", if fahrenheit { "F" } else { "C" })];
    if let Some(k) = own.clock {
        let hours = if k == Clock::H12 { "12" } else { "24" };
        to.push(format!("times on a {hours}-hour clock"));
    }
    if let Some(c) = own.country {
        to.push(format!(
            "numbers and dates as they are written in {c} (ISO 3166-1)"
        ));
    }
    let mut s = format!("{INSTRUCTIONS} To the person, give {}.", to.join(", "));
    if let Some(l) = own.language {
        s.push_str(&format!(
            " They read HomeSM in {l} (BCP 47): answer in it unless they write in another language."
        ));
    }
    s
}

fn supported() -> Json {
    json!([MODERN, LEGACY[0], LEGACY[1]])
}

/// Whether a client's capabilities include elicitation by a form.
fn form_elicitation(caps: Option<&Json>) -> bool {
    match caps.and_then(|c| c.get("elicitation")) {
        Some(Json::Object(m)) => m.is_empty() || m.contains_key("form"),
        _ => false,
    }
}

/// A header's value, decoded from `=?base64?…?=` when it is written so.
fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    let v = headers.get(name)?.to_str().ok()?;
    match v.strip_prefix("=?base64?").and_then(|r| r.strip_suffix("?=")) {
        Some(inner) => String::from_utf8(base64_decode(inner)?).ok(),
        None => Some(v.to_owned()),
    }
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ 2026-07-28

#[allow(clippy::too_many_arguments)]
async fn modern(
    core: &Arc<Core>,
    c: &Caller,
    headers: &HeaderMap,
    id: Json,
    method: &str,
    params: &Json,
    version: &str,
) -> Response {
    let mismatch = |what: &str| {
        rpc_error(
            StatusCode::BAD_REQUEST,
            Some(id.clone()),
            -32020,
            &format!("header mismatch: {what}"),
            None,
        )
    };
    if header_text(headers, "mcp-protocol-version").as_deref() != Some(version) {
        return mismatch("MCP-Protocol-Version must be the protocolVersion of _meta");
    }
    if version != MODERN {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Some(id),
            -32022,
            "Unsupported protocol version",
            Some(json!({ "supported": supported(), "requested": version })),
        );
    }
    let caps = params
        .get("_meta")
        .and_then(|m| m.get("io.modelcontextprotocol/clientCapabilities"));
    if !caps.is_some_and(Json::is_object) {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Some(id),
            -32602,
            "io.modelcontextprotocol/clientCapabilities is needed in _meta",
            None,
        );
    }
    if header_text(headers, "mcp-method").as_deref() != Some(method) {
        return mismatch("Mcp-Method must be the request's method");
    }
    match method {
        "server/discover" => ok(
            id,
            modern_result(json!({
                "supportedVersions": supported(),
                "capabilities": { "tools": {} },
                "instructions": instructions(core, c),
                "ttlMs": HOUR,
                "cacheScope": "private",
            })),
        ),
        "tools/list" => ok(
            id,
            modern_result(json!({
                "tools": tools::list(c.level),
                "ttlMs": HOUR,
                "cacheScope": "private",
            })),
        ),
        "subscriptions/listen" => {
            let ack = json!({
                "jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
                "params": { "_meta": { "io.modelcontextprotocol/subscriptionId": id }, "notifications": {} },
            });
            let mut end = modern_result(json!({}));
            end["_meta"]["io.modelcontextprotocol/subscriptionId"] = id.clone();
            let done = json!({ "jsonrpc": "2.0", "id": id, "result": end });
            let body = [sse_event(&ack), sse_event(&done)].concat();
            sse(Body::from(body))
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Json::as_str) else {
                return rpc_error(
                    StatusCode::BAD_REQUEST,
                    Some(id),
                    -32602,
                    "a tool's name is needed",
                    None,
                );
            };
            if header_text(headers, "mcp-name").as_deref() != Some(name) {
                return mismatch("Mcp-Name must be the tool's name");
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return rpc_error(
                    StatusCode::OK,
                    Some(id),
                    -32602,
                    "arguments must be an object",
                    None,
                );
            }
            if !tools::exists(name) {
                return rpc_error(
                    StatusCode::OK,
                    Some(id),
                    -32602,
                    &format!("Unknown tool: {name}"),
                    None,
                );
            }
            let confirmation = match params.get("requestState") {
                None => Confirmation::None,
                Some(state) => {
                    let Some(state) = state.as_str() else {
                        return rpc_error(
                            StatusCode::OK,
                            Some(id),
                            -32602,
                            "requestState must be text",
                            None,
                        );
                    };
                    match core.mcp.take_pending(state, &c.conn, name, &args, now_ms()) {
                        Taken::Invalid => {
                            return ok(
                                id,
                                modern_result(tools::message_result(
                                    "The confirmation is no longer valid: it lasts 5 minutes and is used once. Call the tool again to ask the person again.",
                                    "confirmation_expired",
                                    true,
                                )),
                            );
                        }
                        Taken::Valid => {
                            let answer = params.get("inputResponses").and_then(|r| r.get("confirm"));
                            if accepted(answer) {
                                Confirmation::Given
                            } else {
                                return ok(id, modern_result(tools::not_confirmed()));
                            }
                        }
                    }
                }
            };
            match crate::changes::in_home(
                Some(c.person.clone()),
                &c.home,
                tools::call(core, c, name, &args, confirmation),
            )
            .await
            {
                Step::Done(r) => ok(id, modern_result(r)),
                Step::Confirm(q) if form_elicitation(caps) => {
                    let state = core.mcp.add_pending(&c.conn, name, &args, now_ms());
                    ok(
                        id,
                        json!({
                            "resultType": "input_required",
                            "inputRequests": { "confirm": { "method": "elicitation/create", "params": elicit_params(&q, true) } },
                            "requestState": state,
                        }),
                    )
                }
                Step::Confirm(_) => ok(id, modern_result(tools::cannot_ask())),
            }
        }
        _ => rpc_error(StatusCode::NOT_FOUND, Some(id), -32601, "Method not found", None),
    }
}

fn modern_result(mut r: Json) -> Json {
    if let Json::Object(m) = &mut r {
        m.insert("resultType".into(), json!("complete"));
        let meta = m.entry("_meta").or_insert_with(|| json!({}));
        meta["io.modelcontextprotocol/serverInfo"] = server_info();
    }
    r
}

/// The form that asks the person: one yes-or-no.
fn elicit_params(q: &Question, with_mode: bool) -> Json {
    let mut p = json!({
        "message": q.message,
        "requestedSchema": {
            "type": "object",
            "properties": {
                "confirm": { "type": "boolean", "title": q.title, "description": "Yes sends it; no sends nothing.", "default": false },
            },
            "required": ["confirm"],
        },
    });
    if with_mode {
        p["mode"] = json!("form");
    }
    p
}

/// Whether an elicitation's answer is a yes.
fn accepted(answer: Option<&Json>) -> bool {
    answer.is_some_and(|a| {
        a.get("action").and_then(Json::as_str) == Some("accept")
            && a.get("content")
                .and_then(|c| c.get("confirm"))
                .and_then(Json::as_bool)
                == Some(true)
    })
}

// ------------------------------------------------------------------ 2025 sessions

fn initialize(core: &Arc<Core>, c: &Caller, id: Json, params: &Json) -> Response {
    let asked = params.get("protocolVersion").and_then(Json::as_str).unwrap_or("");
    let version = LEGACY.iter().copied().find(|v| *v == asked).unwrap_or(LEGACY[0]);
    let elicitation = form_elicitation(params.get("capabilities"));
    let sid = core.mcp.open_session(&c.conn, version, elicitation, now_ms());
    let mut r = ok(
        id,
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": server_info(),
            "instructions": instructions(core, c),
        }),
    );
    if let Ok(v) = HeaderValue::from_str(&sid) {
        r.headers_mut().insert(SESSION_HEADER, v);
    }
    r
}

#[allow(clippy::too_many_arguments)]
async fn legacy(
    core: &Arc<Core>,
    c: &Caller,
    headers: &HeaderMap,
    sid: &str,
    id: Json,
    method: &str,
    params: &Json,
) -> Response {
    let Some((version, elicitation)) = core.mcp.touch_session(sid, &c.conn, now_ms()) else {
        return rpc_error(
            StatusCode::NOT_FOUND,
            Some(id),
            404,
            "no such session: initialize again",
            None,
        );
    };
    if let Some(v) = header_text(headers, "mcp-protocol-version")
        && v != version
    {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Some(id),
            -32600,
            &format!("this session speaks {version}, not {v}"),
            None,
        );
    }
    match method {
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": tools::list(c.level) })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Json::as_str) else {
                return rpc_error(StatusCode::OK, Some(id), -32602, "a tool's name is needed", None);
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return rpc_error(
                    StatusCode::OK,
                    Some(id),
                    -32602,
                    "arguments must be an object",
                    None,
                );
            }
            if !tools::exists(name) {
                return rpc_error(
                    StatusCode::OK,
                    Some(id),
                    -32602,
                    &format!("Unknown tool: {name}"),
                    None,
                );
            }
            match crate::changes::in_home(
                Some(c.person.clone()),
                &c.home,
                tools::call(core, c, name, &args, Confirmation::None),
            )
            .await
            {
                Step::Done(r) => ok(id, r),
                Step::Confirm(q) if elicitation => {
                    confirm_in_session(core, c, sid, id, name.to_owned(), args, q, version)
                }
                Step::Confirm(_) => ok(id, tools::cannot_ask()),
            }
        }
        _ => rpc_error(StatusCode::OK, Some(id), -32601, "Method not found", None),
    }
}

/// Asks the session's client for a confirmation on the answer's own
/// stream, then sends the tool's result on it.
#[allow(clippy::too_many_arguments)]
fn confirm_in_session(
    core: &Arc<Core>,
    c: &Caller,
    sid: &str,
    id: Json,
    name: String,
    args: Json,
    q: Question,
    version: &'static str,
) -> Response {
    let request = format!("confirm_{}", homesm_base::ids::random(10));
    let (atx, arx) = oneshot::channel();
    if !core.mcp.wait_in_session(sid, request.clone(), atx) {
        return ok(
            id,
            tools::message_result(
                "Another confirmation is waiting in this session; answer it first.",
                "conflict",
                true,
            ),
        );
    }
    let (tx, rx) = mpsc::channel::<Bytes>(4);
    let ask = json!({
        "jsonrpc": "2.0", "id": request, "method": "elicitation/create",
        "params": elicit_params(&q, version != "2025-06-18"),
    });
    let (core, c, sid) = (core.clone(), c.clone(), sid.to_owned());
    tokio::spawn(async move {
        if tx.send(sse_event(&ask)).await.is_err() {
            core.mcp.stop_waiting(&sid, &request);
            return;
        }
        let limit = tokio::time::sleep(std::time::Duration::from_millis(CONFIRM_MS as u64));
        let stopped = core.stop.notified();
        tokio::pin!(arx, limit, stopped);
        let mut quiet = tokio::time::interval(std::time::Duration::from_millis(QUIET_MS as u64));
        quiet.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // An interval's first tick is at once: the question has just left.
        quiet.tick().await;
        let answer = loop {
            tokio::select! {
                a = &mut arx => break a.ok(),
                _ = &mut limit => break None,
                _ = &mut stopped => break None,
                _ = tx.closed() => {
                    core.mcp.stop_waiting(&sid, &request);
                    return;
                }
                // A client that does not read has a full stream and needs
                // no sign of life; the wait for the answer goes on.
                _ = quiet.tick() => {
                    if let Err(mpsc::error::TrySendError::Closed(_)) =
                        tx.try_send(Bytes::from_static(WAITING))
                    {
                        core.mcp.stop_waiting(&sid, &request);
                        return;
                    }
                }
            }
        };
        core.mcp.stop_waiting(&sid, &request);
        // The connection may have ended while the person was asked, or the
        // person's hours.
        let open = connection_name(&core, &c.conn).is_some() && admits(&core, &c, c.peer).is_none();
        let result = if open && accepted(answer.as_ref()) {
            match crate::changes::in_home(
                Some(c.person.clone()),
                &c.home,
                tools::call(&core, &c, &name, &args, Confirmation::Given),
            )
            .await
            {
                Step::Done(r) => r,
                Step::Confirm(_) => tools::not_confirmed(),
            }
        } else {
            tools::not_confirmed()
        };
        let _ = tx
            .send(sse_event(
                &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            ))
            .await;
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<Bytes, Infallible>(b), rx))
    });
    sse(Body::from_stream(stream))
}

// ------------------------------------------------------------------ answers

fn ok(id: Json, result: Json) -> Response {
    let body = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    (StatusCode::OK, axum::Json(body)).into_response()
}

fn rpc_error(status: StatusCode, id: Option<Json>, code: i64, message: &str, data: Option<Json>) -> Response {
    let mut err = json!({ "code": code, "message": message });
    if let Some(d) = data {
        err["data"] = d;
    }
    let mut body = json!({ "jsonrpc": "2.0", "error": err });
    if let Some(id) = id {
        body["id"] = id;
    }
    (status, axum::Json(body)).into_response()
}

/// Whether a connection serves a request that arrived `via`: from away only
/// one that was made from away, with OAuth. A token made in Settings stays
/// for the home's network.
fn made_for(c: &Caller, via: Via) -> bool {
    c.away || !oauth::is_away(via)
}

/// No connection: at home the token of one made in Settings is asked for;
/// from away the answer says where the resource's metadata is, so that the
/// client signs in with OAuth.
fn unauthorized(core: &Core, headers: &HeaderMap, via: Via) -> Response {
    let away = oauth::offered(via);
    let mut r = rpc_error(
        StatusCode::UNAUTHORIZED,
        None,
        401,
        if away {
            "sign in first: the WWW-Authenticate header names this home's OAuth metadata"
        } else {
            "a connection for an AI assistant is needed: Authorization: Bearer <token>, made in HomeSM's Settings"
        },
        None,
    );
    let challenge = away
        .then(|| oauth::challenge(core, headers))
        .flatten()
        .unwrap_or_else(|| HeaderValue::from_static("Bearer realm=\"HomeSM\""));
    r.headers_mut().insert(header::WWW_AUTHENTICATE, challenge);
    r
}

fn sse_event(v: &Json) -> Bytes {
    Bytes::from(format!("event: message\ndata: {v}\n\n"))
}

fn sse(body: Body) -> Response {
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

// ------------------------------------------------------------------ managing connections

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionNew {
    name: String,
    level: Right,
}

async fn connection_add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    ApiBody(b): ApiBody<ConnectionNew>,
) -> Response {
    if let Err(e) = crate::api::need_session(&p) {
        return e.into_response();
    }
    match add_connection(&core, &p.person, &p.home, &b.name, b.level).await {
        Ok((rec, secret)) => {
            let mut j = rec.json();
            j["secret"] = json!(secret);
            j["endpoint"] = json!(PATH);
            (StatusCode::CREATED, axum::Json(j)).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Makes a connection for an AI assistant for `person`, serving `home`;
/// answers it with its secret, which is not kept.
pub async fn add_connection(
    core: &Core,
    person: &str,
    home: &str,
    name: &str,
    level: Right,
) -> Result<(TokenRec, String), ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::invalid(
            "/name",
            "a name of 1 to 60 characters is needed",
        ));
    }
    if !matches!(level, Right::See | Right::Control) {
        return Err(ApiError::invalid("/level", "see or control"));
    }
    {
        let m = lock(&core.model);
        let p = m.people.get(person).ok_or_else(ApiError::unauthorized)?;
        if level == Right::Control && p.rights.widest() < Right::Control {
            return Err(ApiError::invalid(
                "/level",
                "you may only see, so a connection of yours may only read",
            ));
        }
    }
    let count = lock(&core.tokens)
        .values()
        .filter(|t| t.person == person && t.kind == KIND)
        .count();
    if count >= MAX_CONNECTIONS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "at most 10 connections for AI assistants per person",
        ));
    }
    let (secret, hash) = access::new_secret();
    let rec = TokenRec {
        id: homesm_base::ids::new("t_"),
        person: person.to_owned(),
        kind: KIND.into(),
        name: name.to_owned(),
        hash: hash.clone(),
        rights: Rights {
            home: level,
            ..Rights::default()
        },
        read_all: false,
        created: now_ms(),
        last_used: None,
        expires: None,
        home: Some(home.to_owned()),
        pq: None,
    };
    let t = rec.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO token (id, person, kind, name, hash, rights, read_all, created, last_used, expires, home)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, NULL, NULL, ?8)",
                    params![
                        t.id,
                        t.person,
                        t.kind,
                        t.name,
                        t.hash,
                        serde_json::to_string(&t.rights).unwrap_or_default(),
                        t.created,
                        t.home
                    ],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)?;
    lock(&core.tokens).insert(hash, rec.clone());
    Ok((rec, secret))
}

/// The name of the connection for an AI assistant with this token id, for
/// the activity log.
pub fn connection_name(core: &Core, id: &str) -> Option<String> {
    lock(&core.tokens)
        .values()
        .find(|t| t.id == id && t.kind == KIND)
        .map(|t| t.name.clone())
}
