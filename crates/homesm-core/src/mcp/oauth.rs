//! OAuth 2.1 for AI assistants that connect from away (docs/contracts/mcp.md,
//! "From anywhere"): the home as the resource server and the authorization
//! server of its own MCP endpoint, as MCP's authorization specification asks.
//!
//! - Here: the setting, the home's address, the two metadata documents, and
//!   the addresses `/oauth/authorize`, `/oauth/token`, `/oauth/register` and
//!   `/oauth/revoke`.
//! - [`clients`]: who a client is, by its own document or by registering.
//! - [`grants`]: codes, access tokens and refresh tokens.
//! - [`page`]: what the page that asks and Settings › AI assistants ask the
//!   core, under `/api/v1/assistants`.
//!
//! Everything answers only from away and only while an administrator lets
//! assistants connect from there; nothing here asks about a licence
//! (architecture.md, A23 and A73). From away is judged in one place,
//! [`is_away`]: by how a request arrived when it came through the relay, by
//! its address otherwise; through a tunnel module's door OAuth is never
//! offered ([`offered`]). The home's name at Remote Link, which its codes and
//! tokens carry in front, comes from Remote Link ([`at_remote_link`]); what a
//! home does for a connection made through the connector gateway is in
//! [`listing`], [`written_for_gateway`] and [`challenge`]. For a request to the page nothing is
//! fetched and nothing is kept until a person has signed in (A75). What a
//! stranger can make the home keep is a registration: [`MAX_CLIENTS`] of
//! them, [`REGISTRATIONS_PER_MINUTE_IN_ALL`] a minute.
//!
//! Everything kept has a limit, written in docs/contracts/mcp.md, "Limits":
//! the constants below. Locks: this module's is never taken while the core's
//! tokens are held; the tokens may be taken while it is held.

pub mod clients;
pub mod grants;
pub mod page;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State as AxState;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{DAY, HOUR, MINUTE, SECOND, now_ms};
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};

use self::clients::Client;
use self::grants::{Again, Code, Grant, Used};
use super::{PATH, Via};

/// A code lives this long, and is used once.
pub const CODE_MS: i64 = 60 * SECOND;
/// An access token lives this long.
pub const ACCESS_MS: i64 = HOUR;
/// A refresh token lives this long from its last use.
pub const REFRESH_MS: i64 = 30 * DAY;
/// For this long a refresh token that was replaced answers the same new
/// tokens again: one request sent twice, or an answer lost on the way and
/// asked for again at once.
pub const AGAIN_MS: i64 = 10 * SECOND;
/// Codes waiting to be exchanged, for one person and in all.
pub const CODES_PER_PERSON: usize = 5;
pub const MAX_CODES: usize = 64;
/// Registered clients kept; one unused this long is forgotten.
pub const MAX_CLIENTS: usize = 50;
pub const CLIENT_IDLE_MS: i64 = 30 * DAY;
/// Clients' own documents kept.
pub const MAX_DOCUMENTS: usize = 20;
/// Clients' own documents fetched: for each person and minute, and at one
/// time in all.
pub const FETCHES_PER_MINUTE: u32 = 6;
pub const FETCHES_AT_ONCE: usize = 4;
/// A client's own document: its size, and the time to fetch it.
pub const DOCUMENT_BYTES: usize = 5 * 1024;
pub const DOCUMENT_FETCH: Duration = Duration::from_secs(5);
/// How long a copy of a client's document is used without asking again: what
/// its `Cache-Control: max-age` says, within these.
pub const DOCUMENT_FRESH_MIN_MS: i64 = 5 * MINUTE;
pub const DOCUMENT_FRESH_MAX_MS: i64 = DAY;
/// How old the last good copy may be when the document cannot be fetched.
pub const DOCUMENT_STALE_MS: i64 = 30 * DAY;
/// A body of the token, registration or revocation endpoint.
pub const MAX_FORM: usize = 16 * 1024;
/// A parameter of an authorization request, and a redirect address.
pub const MAX_PARAM: usize = 2000;
/// The parameters of an authorization request the page passes on.
pub const MAX_PARAMS: usize = 32;
/// A `scope` parameter.
pub const MAX_SCOPE: usize = 200;
/// A client's name, in characters.
pub const MAX_NAME: usize = 60;
/// A client's redirect addresses, and their characters together.
pub const MAX_REDIRECTS: usize = 10;
pub const MAX_REDIRECT_CHARS: usize = 4000;
/// A host's name, as DNS limits it.
pub const MAX_HOST: usize = 253;
/// Requests to the token and revocation endpoints, for each address and
/// minute. An IPv6 address is counted as its network of 64 bits
/// ([`counted_as`]); a request through the relay under the address the relay
/// named for its visitor ([`Via::sender`]).
pub const TOKEN_CALLS_PER_MINUTE: u32 = 60;
/// Registrations, for each address and minute, and in all.
pub const REGISTRATIONS_PER_MINUTE: u32 = 10;
pub const REGISTRATIONS_PER_MINUTE_IN_ALL: u32 = 30;
/// The addresses whose requests are counted in one minute. While as many are
/// counted, a request to the token or revocation endpoint from a further
/// address is answered without being counted, and a registration from a
/// further address waits for the next minute.
pub const MAX_COUNTED: usize = 1024;

/// The setting's key in `home.db`'s `meta`.
const AWAY_KEY: &str = "assistants_away";
/// What every answer here tells search engines and other crawlers: the same
/// as every answer of the home.
const ROBOTS: &str = "noindex, nofollow, noarchive, nosnippet, noimageindex";
/// The crawlers' names of `contracts/crawlers.txt`, one a line, as the build
/// found it; a build without the list, or with one that names no crawler,
/// fails (`build.rs`).
const CRAWLERS: &str = include_str!(concat!(env!("OUT_DIR"), "/crawlers.txt"));

// ------------------------------------------------------------------ state

/// What is kept for OAuth, in memory; clients and connections also in
/// `home.db` (`oauth_client`, `oauth_grant`).
#[derive(Default)]
pub struct OAuth {
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Whether assistants may connect from away.
    away: bool,
    /// Registered clients and copies of clients' own documents, by client id:
    /// at most [`MAX_CLIENTS`] and [`MAX_DOCUMENTS`].
    clients: HashMap<String, Client>,
    /// Codes waiting to be exchanged, by their hash: at most [`MAX_CODES`].
    codes: HashMap<String, Code>,
    /// Codes that were taken to be exchanged, by their hash, until they
    /// would have ended: at most [`MAX_CODES`].
    used: HashMap<String, Used>,
    /// Connections made from away, by token id: at most 10 for each person.
    grants: HashMap<String, Grant>,
    /// The tokens of a refresh's answer, by token id, for [`AGAIN_MS`]: one
    /// for each connection at most.
    again: HashMap<String, Again>,
    /// Requests counted by endpoint and address, and fetches of clients'
    /// documents by person: at most [`MAX_COUNTED`].
    counted: HashMap<String, (i64, u32)>,
    /// Registrations in all: the minute, and how many it has.
    registered: (i64, u32),
    /// Clients' documents being fetched now: at most [`FETCHES_AT_ONCE`].
    fetching: usize,
}

/// What counting a request comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counted {
    /// Counted, and within its limit.
    Within,
    /// Its key has made as many as it may this minute: the seconds to wait.
    Over(i64),
    /// [`MAX_COUNTED`] other keys are counted this minute, so this one is
    /// not counted: the seconds until the next minute.
    Full(i64),
}

impl OAuth {
    /// Whether assistants may connect from away.
    pub fn away(&self) -> bool {
        lock(&self.st).away
    }

    /// Until when the access token of a connection made from away serves;
    /// none for a connection that was not made from away.
    pub fn access_until(&self, token: &str) -> Option<i64> {
        lock(&self.st).grants.get(token).map(|g| g.access_until)
    }

    /// Counts a request under `key` in this minute, of at most `max`. A key
    /// that is not counted yet while [`MAX_COUNTED`] others are in this
    /// minute is not counted: what follows from that is the caller's to
    /// say, since refusing it would let whoever fills the table shut
    /// everyone else out.
    fn count(&self, key: &str, now: i64, max: u32) -> Counted {
        let mut st = lock(&self.st);
        if st.counted.len() >= MAX_COUNTED && !st.counted.contains_key(key) {
            let minute = now.div_euclid(MINUTE);
            st.counted.retain(|_, (m, _)| *m == minute);
            if st.counted.len() >= MAX_COUNTED {
                return Counted::Full(((minute + 1) * MINUTE - now + 999) / 1000);
            }
        }
        match super::tick(&mut st.counted, key, now, max) {
            Some(wait) => Counted::Over(wait),
            None => Counted::Within,
        }
    }

    /// Counts a registration among everyone's in this minute; answers the
    /// seconds to wait when [`REGISTRATIONS_PER_MINUTE_IN_ALL`] were made.
    fn count_registration(&self, now: i64) -> Option<i64> {
        let mut st = lock(&self.st);
        let minute = now.div_euclid(MINUTE);
        if st.registered.0 != minute {
            st.registered = (minute, 0);
        }
        if st.registered.1 >= REGISTRATIONS_PER_MINUTE_IN_ALL {
            return Some(((minute + 1) * MINUTE - now + 999) / 1000);
        }
        st.registered.1 += 1;
        None
    }
}

/// What an address is counted as: itself, or, for an IPv6 address, its
/// network of 64 bits, which is what one sender has: the addresses of one
/// such network are one sender.
fn counted_as(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => {
            let s = a.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

/// Reads what is kept when the core starts: the setting, the clients, and
/// the connections made from away. Connections whose refresh token ended and
/// clients no longer used are dropped here.
pub async fn start(core: &Arc<Core>) {
    let now = now_ms();
    let read = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute(
                    "DELETE FROM token WHERE kind = ?1 AND expires IS NOT NULL AND expires < ?2",
                    params![super::KIND, now],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "DELETE FROM oauth_client WHERE (kind = 'registered' AND used < ?1) OR (kind = 'document' AND made < ?2)",
                    params![now - CLIENT_IDLE_MS, now - DOCUMENT_STALE_MS],
                )
                .map_err(e)?;
            let away: Option<String> = dbs
                .home
                .query_row("SELECT value FROM meta WHERE key = ?1", params![AWAY_KEY], |r| {
                    r.get(0)
                })
                .ok();
            let clients = clients::read(&dbs.home)?;
            let grants = grants::read(&dbs.home)?;
            Ok((away.as_deref() == Some("1"), clients, grants))
        })
        .await;
    let (away, clients, grants) = match read {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("assistants from away: what was kept cannot be read: {e}");
            return;
        }
    };
    // A connection made from away whose refresh token ended is gone.
    lock(&core.tokens).retain(|_, t| !(t.kind == super::KIND && t.expires.is_some_and(|x| x < now)));
    let mut st = lock(&core.mcp.oauth.st);
    st.away = away;
    st.clients = clients.into_iter().map(|c| (c.id.clone(), c)).collect();
    st.grants = grants.into_iter().map(|g| (g.token.clone(), g)).collect();
}

/// Lets assistants connect from away, or stops it: an administrator's switch
/// in Settings, which is also turned off when the home is no longer linked to
/// Remote Link. `by` is the person who did it, for the activity log.
pub async fn set_away(core: &Arc<Core>, on: bool, by: Option<&str>) -> Result<(), ApiError> {
    if core.mcp.oauth.away() == on {
        return Ok(());
    }
    core.db
        .call(move |dbs| {
            if on {
                dbs.home.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')",
                    params![AWAY_KEY],
                )
            } else {
                dbs.home
                    .execute("DELETE FROM meta WHERE key = ?1", params![AWAY_KEY])
            }
            .map(|_| ())
            .map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)?;
    lock(&core.mcp.oauth.st).away = on;
    let cause = by.map(|p| homesm_base::Cause {
        by: homesm_base::CauseBy::Person,
        id: Some(p.to_owned()),
        parent: None,
    });
    core.activity(
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        cause.as_ref(),
        Some(
            if on {
                "let AI assistants connect from away"
            } else {
                "stopped AI assistants connecting from away"
            }
            .into(),
        ),
    );
    Ok(())
}

// ------------------------------------------------------------------ Remote Link's part

/// What Remote Link says of this home: its name there and its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtRemoteLink {
    /// `k7f2q9`: what a code or token made from away starts with, so that
    /// the connector gateway finds the home.
    pub name: String,
    /// `https://k7f2q9.mybrand.example`.
    pub address: String,
}

/// The home's name and address at Remote Link, while Remote Link is
/// connected (its state is `connected` or `grace`): then the address
/// answers. A home that is not linked, is turned off, has no certificate
/// yet or whose licence has ended has neither, and its codes and tokens
/// start with no name.
pub fn at_remote_link(core: &Core) -> Option<AtRemoteLink> {
    use homesm_remote_link::state::Phase;
    let status = core.remote_link.get()?.status();
    if !matches!(status.state, Phase::Connected | Phase::Grace) {
        return None;
    }
    Some(AtRemoteLink {
        name: status.name?,
        address: status.address?,
    })
}

/// Whether a request is from away. One that arrived through the relay is,
/// by how it arrived and whatever address the relay names for its visitor
/// (on a developer's PC and in a test that address is private). One on the
/// home's own listener is when the address is not this machine's or of a
/// private network, as the MCP endpoint lists them. One through a tunnel
/// module's door is when the address is not of the tunnel's own network
/// ([`super::tunnel_nearby`]): a public address came from the internet
/// through the far end of the tunnel, and no visitor through it is this
/// machine. A request the core sends
/// itself has no address and is not. It is the one place where the MCP
/// endpoint and everything here judge it.
pub fn is_away(via: Via) -> bool {
    match via {
        Via::Relay(_) => true,
        Via::Tunnel(visitor) => !super::tunnel_nearby(visitor),
        Via::Listener(peer) => peer.is_some_and(|ip| !super::nearby(ip)),
    }
}

/// Whether OAuth is offered to a request from away: on the home's listener
/// and through the relay, never through a tunnel module's door.
pub fn offered(via: Via) -> bool {
    is_away(via) && !matches!(via, Via::Tunnel(_))
}

/// Whether the OAuth addresses answer this request: from away where OAuth
/// is offered ([`offered`]), while assistants may connect from there.
pub fn open(core: &Core, via: Via) -> bool {
    offered(via) && core.mcp.oauth.away()
}

// ------------------------------------------------------------------ the connector gateway

/// The letter a token made for the listing's address carries after the
/// home's name and its dot: `k7f2q9.g.` and the rest.
pub const GATEWAY_MARK: &str = "g";

/// The listing's address: the MCP endpoint at the connector gateway
/// (`--gateway`), which a client that connects through the gateway names as
/// `resource`.
pub fn listing(core: &Core) -> String {
    format!("{}{PATH}", core.cfg.remote_link.gateway)
}

/// Whether a resource, as a code or a connection keeps it, is the
/// listing's address: the connection was made through the gateway.
pub fn through_gateway(core: &Core, resource: &str) -> bool {
    resource == listing(core)
}

/// Whether a token is written as one made for the listing's address: `g.`
/// after the home's name and its dot, or in front for a home that had no
/// name when it made the token. The home reads this of a token it refuses,
/// which it may keep nothing of any more, to name the metadata of the
/// address the client called ([`challenge`]).
pub fn written_for_gateway(token: &str) -> bool {
    let mut parts = token.split('.');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(name), Some(mark), Some(_), None) => !name.is_empty() && mark == GATEWAY_MARK,
        (Some(mark), Some(_), None, None) => mark == GATEWAY_MARK,
        _ => false,
    }
}

/// The two metadata addresses: of the resource (RFC 9728) and of the
/// authorization server (RFC 8414).
const METADATA: [&str; 2] = [
    "/.well-known/oauth-protected-resource",
    "/.well-known/oauth-authorization-server",
];

/// Whether a path is one an assistant's own servers call: the MCP endpoint,
/// the two metadata addresses, each as it is or with a slash and at least
/// one more character behind it, and the token, registration and revocation
/// endpoints. They never refuse a caller for its user agent (A75): Claude's
/// servers name themselves `Claude-User`, a name lists of crawlers carry.
/// Nothing else under `/.well-known` is among them: a metadata address with
/// a slash and nothing behind it has no route and is a page like any other.
pub fn for_assistants(path: &str) -> bool {
    path == PATH
        || METADATA.iter().any(|address| {
            path.strip_prefix(address)
                .is_some_and(|rest| rest.is_empty() || (rest.starts_with('/') && rest.len() > 1))
        })
        || matches!(path, "/oauth/token" | "/oauth/register" | "/oauth/revoke")
}

/// Whether a request's user agent names a crawler of the list the build was
/// made with: each line a name, looked for without regard to case.
pub fn crawler(headers: &HeaderMap) -> bool {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ua| names_crawler(CRAWLERS, ua))
}

fn names_crawler(list: &str, user_agent: &str) -> bool {
    let ua = user_agent.to_ascii_lowercase();
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .any(|name| ua.contains(&name.to_ascii_lowercase()))
}

// ------------------------------------------------------------------ addresses

/// The home's address as a request named it: `https://` and the host of its
/// `Host` header, lower case, without the default port; `http://` only when
/// that host is this machine itself, which is how tests reach it. It is the
/// issuer, and with [`PATH`] the resource.
pub fn base(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get(header::HOST)?
        .to_str()
        .ok()?
        .trim()
        .to_ascii_lowercase();
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) => (n, Some(p.parse::<u16>().ok().filter(|p| *p != 0)?)),
        None => (host.as_str(), None),
    };
    if name.is_empty()
        || name.len() > 253
        || name.starts_with(['.', '-'])
        || name.ends_with(['.', '-'])
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    let (scheme, usual) = if own_machine(name) {
        ("http", 80)
    } else {
        ("https", 443)
    };
    Some(match port {
        Some(p) if p != usual => format!("{scheme}://{name}:{p}"),
        _ => format!("{scheme}://{name}"),
    })
}

/// A host that is the machine itself.
fn own_machine(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// The address of the MCP endpoint at a home's address: the resource.
pub fn resource(base: &str) -> String {
    format!("{base}{PATH}")
}

/// An address with its scheme and host in lower case and without a default
/// port; none for one with a fragment, spaces, or no host.
fn normal(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let usual = match scheme.as_str() {
        "https" => ":443",
        "http" => ":80",
        _ => return None,
    };
    if rest.contains('#') || rest.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let authority = authority.to_ascii_lowercase();
    let authority = authority.strip_suffix(usual).unwrap_or(&authority);
    Some(format!("{scheme}://{authority}{path}"))
}

/// Whether `given` names the MCP endpoint of the home at `base`: the same
/// address, an upper-case scheme or host and a named default port read as
/// the same.
pub fn is_resource(base: &str, given: &str) -> bool {
    normal(given).is_some_and(|g| g == resource(base))
}

/// The resource `given` names, as a code and a connection keep it: the MCP
/// endpoint of the home at `base`, or, for a home that has a name at
/// Remote Link, the listing's address at the connector gateway, read like the
/// home's own. None for any other address: a home without a name takes its
/// own alone, since the gateway finds a home by its name.
pub fn resource_asked(core: &Core, base: &str, given: &str) -> Option<String> {
    let given = normal(given)?;
    if is_resource(base, &given) || (through_gateway(core, &given) && at_remote_link(core).is_some()) {
        return Some(given);
    }
    None
}

/// `GET /.well-known/oauth-protected-resource/mcp/v1` (RFC 9728).
pub fn resource_metadata(base: &str) -> Json {
    json!({
        "resource": resource(base),
        "authorization_servers": [base],
        "scopes_supported": ["see", "control"],
        "bearer_methods_supported": ["header"],
        "resource_name": "HomeSM",
    })
}

/// `GET /.well-known/oauth-authorization-server` (RFC 8414).
pub fn server_metadata(base: &str) -> Json {
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "scopes_supported": ["see", "control"],
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "code_challenge_methods_supported": ["S256"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    })
}

/// The `WWW-Authenticate` of a 401 from away: where the resource's metadata
/// is, and that a token came that does not serve. For a token written as
/// one made for the listing's address the metadata is the gateway's: the
/// home's own describes another resource than the one the client called.
pub fn challenge(core: &Core, headers: &HeaderMap) -> Option<HeaderValue> {
    let had_token = headers.contains_key(header::AUTHORIZATION);
    // Read as the endpoint reads it, so that a token it refuses is the token
    // judged here.
    let token = super::bearer(headers);
    let at = if token.is_some_and(written_for_gateway) {
        format!(
            "{}/.well-known/oauth-protected-resource{PATH}",
            core.cfg.remote_link.gateway
        )
    } else {
        format!("{}/.well-known/oauth-protected-resource{PATH}", base(headers)?)
    };
    let text = if had_token {
        format!(
            "Bearer error=\"invalid_token\", error_description=\"the access token does not serve here\", resource_metadata=\"{at}\""
        )
    } else {
        format!("Bearer resource_metadata=\"{at}\"")
    };
    HeaderValue::from_str(&text).ok()
}

// ------------------------------------------------------------------ routes

/// The metadata and the OAuth endpoints, on the core's listener.
pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource_document))
        .route(
            "/.well-known/oauth-protected-resource/{*rest}",
            get(resource_document_at),
        )
        .route("/.well-known/oauth-authorization-server", get(server_document))
        .route(
            "/.well-known/oauth-authorization-server/{*rest}",
            get(no_document),
        )
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/register", post(register))
        .route("/oauth/revoke", post(revoke))
}

/// An answer for anyone on the internet: crawlers are told to stay out, as
/// on every answer of the home.
fn public(mut r: Response) -> Response {
    r.headers_mut()
        .insert("x-robots-tag", HeaderValue::from_static(ROBOTS));
    r
}

/// What these addresses answer at home, and from away while assistants may
/// not connect from there.
fn not_here() -> Response {
    public(
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "sign-in is by the connection's token here, not by OAuth",
        )
        .into_response(),
    )
}

/// An error of the token, registration or revocation endpoint, as OAuth
/// writes it: status 400, 429 for too many requests, 503 for what the home
/// could not do just now.
fn refused(status: StatusCode, error: &str, description: &str) -> Response {
    let mut r = (
        status,
        axum::Json(json!({ "error": error, "error_description": description })),
    )
        .into_response();
    no_store(&mut r);
    public(r)
}

fn no_store(r: &mut Response) {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

/// Too many requests from an address: when to try again.
fn slow(wait: i64, what: &str) -> Response {
    let mut r = refused(StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable", what);
    if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

fn document(body: Json) -> Response {
    public((StatusCode::OK, axum::Json(body)).into_response())
}

async fn resource_document(AxState(core): AxState<Arc<Core>>, via: Via, headers: HeaderMap) -> Response {
    if !open(&core, via) {
        return not_here();
    }
    match base(&headers) {
        Some(b) => document(resource_metadata(&b)),
        None => no_host(),
    }
}

/// The resource's metadata at the path of the resource (RFC 9728, 3.1).
async fn resource_document_at(core: AxState<Arc<Core>>, via: Via, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path().strip_prefix("/.well-known/oauth-protected-resource") != Some(PATH) {
        return not_here();
    }
    resource_document(core, via, headers).await
}

async fn server_document(AxState(core): AxState<Arc<Core>>, via: Via, headers: HeaderMap) -> Response {
    if !open(&core, via) {
        return not_here();
    }
    match base(&headers) {
        Some(b) => document(server_metadata(&b)),
        None => no_host(),
    }
}

/// The issuer has no path, so its metadata has none behind it.
async fn no_document() -> Response {
    not_here()
}

fn no_host() -> Response {
    public(ApiError::bad_request("the request names no host this home can be").into_response())
}

/// `GET /oauth/authorize`: the web UI's page, which signs the person in and
/// asks them. Nothing of the request is read or kept here.
async fn authorize(AxState(core): AxState<Arc<Core>>, via: Via, uri: Uri, headers: HeaderMap) -> Response {
    if !open(&core, via) {
        return not_here();
    }
    if crawler(&headers) {
        return public(ApiError::forbidden("this page is not for crawlers").into_response());
    }
    if core.cfg.ui_dir.is_none() {
        return public(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "HomeSM's web UI is not installed here, so an assistant cannot be connected from away.",
            )
                .into_response(),
        );
    }
    public(crate::web::static_file(AxState(core), uri, headers).await)
}

/// Counts a request to the token or revocation endpoint for its address;
/// answers the refusal when the address has sent its
/// [`TOKEN_CALLS_PER_MINUTE`]. While [`MAX_COUNTED`] addresses are counted, a
/// request from a further one is answered uncounted: it costs a hash and a
/// lookup and guesses at 258 bits, and refusing it would let one sender with
/// many addresses keep every assistant from renewing.
fn token_call(core: &Core, ip: IpAddr) -> Option<Response> {
    let key = format!("token:{}", counted_as(ip));
    match core.mcp.oauth.count(&key, now_ms(), TOKEN_CALLS_PER_MINUTE) {
        Counted::Over(wait) => Some(slow(
            wait,
            "too many requests from this address: at most 60 a minute",
        )),
        Counted::Within | Counted::Full(_) => None,
    }
}

/// A body of at most [`MAX_FORM`] bytes; none for one larger or broken. One
/// that stopped arriving (serving.rs) is answered at once, as the token,
/// revocation and registration endpoints' RFCs answer a request they cannot
/// take (RFC 6749 §5.2, RFC 7009 §2.2.1, RFC 7591 §3.2.2): `400` with
/// `invalid_request`, its description saying that the body stopped arriving.
async fn read(body: Body) -> Result<Option<axum::body::Bytes>, Box<Response>> {
    match axum::body::to_bytes(body, MAX_FORM).await {
        Ok(b) => Ok(Some(b)),
        Err(e) => match crate::serving::stopped(&e) {
            Some(s) => Err(Box::new(refused(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                &s.to_string(),
            ))),
            None => Ok(None),
        },
    }
}

fn is_form(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"))
        })
}

/// The fields of an `application/x-www-form-urlencoded` body; none for one
/// that is not written so, or has more than [`MAX_PARAMS`] fields. A field
/// that comes twice keeps its first value.
pub fn form(body: &[u8]) -> Option<HashMap<String, String>> {
    let text = std::str::from_utf8(body).ok()?;
    let mut out = HashMap::new();
    for pair in text.split('&').filter(|p| !p.is_empty()) {
        if out.len() >= MAX_PARAMS {
            return None;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.entry(unescape(k)?).or_insert(unescape(v)?);
    }
    Some(out)
}

/// Percent-decoding of a form's field, `+` read as a space.
fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// `POST /oauth/token`: a code or a refresh token exchanged for tokens.
async fn token(AxState(core): AxState<Arc<Core>>, via: Via, headers: HeaderMap, body: Body) -> Response {
    let Some(ip) = via.sender().filter(|_| open(&core, via)) else {
        return not_here();
    };
    if let Some(r) = token_call(&core, ip) {
        return r;
    }
    if !is_form(&headers) {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the body must be application/x-www-form-urlencoded",
        );
    }
    let sent = match read(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(fields) = sent.as_deref().and_then(form) else {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the body is not a form of at most 16 KiB",
        );
    };
    let made = match fields.get("grant_type").map(String::as_str) {
        Some("authorization_code") => grants::exchange(&core, &fields).await,
        Some("refresh_token") => grants::refresh(&core, &fields).await,
        Some(_) => Err(grants::Refusal::new(
            "unsupported_grant_type",
            "authorization_code or refresh_token",
        )),
        None => Err(grants::Refusal::new("invalid_request", "grant_type is needed")),
    };
    match made {
        Ok(tokens) => {
            let mut r = (StatusCode::OK, axum::Json(tokens.json())).into_response();
            no_store(&mut r);
            public(r)
        }
        Err(e) => refused(e.status(), e.error, &e.description),
    }
}

/// `POST /oauth/revoke` (RFC 7009): the connection of the token ends. The
/// answer is the same whether the token was one or not.
async fn revoke(AxState(core): AxState<Arc<Core>>, via: Via, headers: HeaderMap, body: Body) -> Response {
    let Some(ip) = via.sender().filter(|_| open(&core, via)) else {
        return not_here();
    };
    if let Some(r) = token_call(&core, ip) {
        return r;
    }
    if !is_form(&headers) {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the body must be application/x-www-form-urlencoded",
        );
    }
    let sent = match read(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(fields) = sent.as_deref().and_then(form) else {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the body is not a form of at most 16 KiB",
        );
    };
    let Some(token) = fields.get("token").filter(|t| !t.is_empty()) else {
        return refused(StatusCode::BAD_REQUEST, "invalid_request", "token is needed");
    };
    grants::revoke(&core, token).await;
    let mut r = StatusCode::OK.into_response();
    no_store(&mut r);
    public(r)
}

/// `POST /oauth/register` (RFC 7591): a client registers itself.
async fn register(AxState(core): AxState<Arc<Core>>, via: Via, body: Body) -> Response {
    let Some(ip) = via.sender().filter(|_| open(&core, via)) else {
        return not_here();
    };
    let now = now_ms();
    let o = &core.mcp.oauth;
    // A registration writes: one from an address that cannot be counted
    // waits, unlike a request to the token endpoint.
    let key = format!("register:{}", counted_as(ip));
    match o.count(&key, now, REGISTRATIONS_PER_MINUTE) {
        Counted::Within => {}
        Counted::Over(wait) => {
            return slow(
                wait,
                "too many registrations from this address: at most 10 a minute",
            );
        }
        Counted::Full(wait) => {
            return slow(
                wait,
                "too many addresses are sending requests: a registration waits for the next minute",
            );
        }
    }
    if let Some(wait) = o.count_registration(now) {
        return slow(wait, "too many registrations: at most 30 a minute in all");
    }
    let sent = match read(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Some(bytes) = sent else {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "a registration is at most 16 KiB",
        );
    };
    let Ok(Json::Object(asked)) = serde_json::from_slice::<Json>(&bytes) else {
        return refused(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "the body must be a JSON object",
        );
    };
    match clients::register(&core, &asked, now).await {
        Ok(c) => {
            let mut r = (StatusCode::CREATED, axum::Json(c.registered_json())).into_response();
            no_store(&mut r);
            public(r)
        }
        Err(e) => refused(e.status(), e.error, &e.description),
    }
}
