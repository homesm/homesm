//! Who a client is (docs/contracts/mcp.md, "Who the client is"): by its own
//! document at the `https` address that is its `client_id` (a Client ID
//! Metadata Document), or by registering with the home (RFC 7591). Every
//! client is a public client: the home takes no client secret.
//!
//! A client's document is fetched only for the page of a signed-in person:
//! one `GET`, no redirect followed, only to public addresses, within
//! [`DOCUMENT_FETCH`] and [`DOCUMENT_BYTES`]. A copy is kept; when the
//! document cannot be fetched again, the last good copy serves for
//! [`DOCUMENT_STALE_MS`].

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use bytes::Bytes;
use homesm_modkit::https::{Url, parse_url};
use http_body_util::{BodyExt, Empty, Limited};
use hyper_util::rt::TokioIo;
use rusqlite::{Connection, params};
use serde_json::{Map, Value as Json, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::core::{Core, lock};

use super::grants::Refusal;
use super::{
    CLIENT_IDLE_MS, DOCUMENT_BYTES, DOCUMENT_FETCH, DOCUMENT_FRESH_MAX_MS, DOCUMENT_FRESH_MIN_MS,
    DOCUMENT_STALE_MS, FETCHES_AT_ONCE, MAX_CLIENTS, MAX_DOCUMENTS, MAX_HOST, MAX_NAME, MAX_PARAM,
    MAX_REDIRECT_CHARS, MAX_REDIRECTS, own_machine,
};

/// The addresses of a name that are looked at, and those tried.
const MAX_ADDRESSES: usize = 8;
const TRIED_ADDRESSES: usize = 3;

/// How a client named itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// It registered with the home; its id is `oc_…`.
    Registered,
    /// Its id is the address of its own document.
    Document,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Registered => "registered",
            Kind::Document => "document",
        }
    }
}

/// A client the home knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub kind: Kind,
    /// What it calls itself, at most [`MAX_NAME`] characters.
    pub name: String,
    pub redirects: Vec<String>,
    /// When it registered, or when its document was fetched.
    pub made: i64,
    /// When the page of a signed-in person last asked who it is; until one
    /// has, when it was made.
    pub used: i64,
    /// For a document: until when this copy serves without asking again.
    pub fresh: i64,
}

impl Client {
    /// Whether the page of a signed-in person ever asked who it is. Anyone
    /// on the internet can register a client; only a person of the home
    /// makes it one that was asked about.
    pub fn asked_about(&self) -> bool {
        self.used > self.made
    }

    /// The answer to a registration (RFC 7591, 3.2.1).
    pub fn registered_json(&self) -> Json {
        json!({
            "client_id": self.id,
            "client_id_issued_at": self.made / 1000,
            "client_name": self.name,
            "redirect_uris": self.redirects,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        })
    }
}

/// Why the page cannot say who a client is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotKnown {
    /// No such registered client, or a `client_id` that is neither one nor
    /// the address of a client's document.
    Unknown,
    /// The client's document could not be fetched, or is not one.
    Unreadable(String),
    /// [`FETCHES_AT_ONCE`] documents are being fetched: in a moment.
    Busy,
}

// ------------------------------------------------------------------ addresses

/// An address taken apart as far as a redirect address needs.
struct Parts<'a> {
    scheme: String,
    /// Lower case; an IPv6 address in its brackets.
    host: String,
    port: Option<u16>,
    /// From the path on.
    rest: &'a str,
}

fn parts(url: &str) -> Option<Parts<'_>> {
    let (scheme, after) = url.split_once("://")?;
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let (authority, rest) = after.split_at(end);
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let (h, p) = authority.split_at(close + 1);
        match p.strip_prefix(':') {
            Some(p) => (h, Some(p.parse::<u16>().ok()?)),
            None if p.is_empty() => (h, None),
            None => return None,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse::<u16>().ok()?)),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some(Parts {
        scheme: scheme.to_ascii_lowercase(),
        host: host.to_ascii_lowercase(),
        port,
        rest,
    })
}

/// Whether an address may be a client's redirect address: `https`, or `http`
/// to the client's own machine, without a fragment, spaces or a user name,
/// of at most [`MAX_PARAM`] characters.
pub fn redirect_valid(uri: &str) -> bool {
    if uri.len() > MAX_PARAM || uri.contains('#') || uri.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return false;
    }
    match parts(uri) {
        Some(p) if p.host.len() > MAX_HOST => false,
        Some(p) if p.scheme == "https" => true,
        Some(p) => p.scheme == "http" && own_machine(&p.host),
        None => false,
    }
}

/// Whether a client's redirect addresses are few and short enough to keep:
/// at most [`MAX_REDIRECTS`], of [`MAX_REDIRECT_CHARS`] characters together.
fn redirects_fit(list: &[String]) -> bool {
    !list.is_empty()
        && list.len() <= MAX_REDIRECTS
        && list.iter().map(String::len).sum::<usize>() <= MAX_REDIRECT_CHARS
}

/// Whether a redirect address is a program on the person's own computer.
pub fn on_own_computer(uri: &str) -> bool {
    parts(uri).is_some_and(|p| p.scheme == "http" && own_machine(&p.host))
}

/// The host of an address, with its port when it names one.
pub fn host_of(uri: &str) -> Option<String> {
    let p = parts(uri)?;
    Some(match p.port {
        Some(port) => format!("{}:{port}", p.host),
        None => p.host,
    })
}

/// Whether `asked` is one of a client's redirect addresses: the same text,
/// or, for a program on the client's own machine, the same but for the port
/// (RFC 8252, 7.3), `localhost` as well as `127.0.0.1`.
pub fn redirect_allowed(registered: &[String], asked: &str) -> bool {
    if !redirect_valid(asked) {
        return false;
    }
    registered.iter().any(|r| {
        if r == asked {
            return true;
        }
        match (parts(r), parts(asked)) {
            (Some(a), Some(b)) => {
                a.scheme == "http"
                    && b.scheme == "http"
                    && own_machine(&a.host)
                    && a.host == b.host
                    && a.rest == b.rest
            }
            _ => false,
        }
    })
}

/// A client's redirect address with an answer's parameters added to its
/// query.
pub fn answer(redirect: &str, params: &[(&str, &str)]) -> String {
    let mut out = redirect.to_owned();
    let mut sep = if redirect.contains('?') { '&' } else { '?' };
    for (k, v) in params {
        out.push(sep);
        out.push_str(k);
        out.push('=');
        out.push_str(&homesm_modkit::https::encode_component(v));
        sep = '&';
    }
    out
}

/// A name as it is shown: without control characters and without the
/// characters nobody sees that change how a text reads (the consent page
/// says it beside the host the client answers at), its spaces single, at
/// most [`MAX_NAME`] characters.
pub fn clean_name(s: &str) -> String {
    let plain: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !crate::developer::unseen(*c))
        .collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ").chars().take(MAX_NAME).collect()
}

// ------------------------------------------------------------------ what is kept

pub(super) fn read(home: &Connection) -> Result<Vec<Client>, String> {
    let mut st = home
        .prepare("SELECT id, kind, name, redirects, made, used, fresh FROM oauth_client")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            let kind: String = r.get(1)?;
            let redirects: String = r.get(3)?;
            Ok(Client {
                id: r.get(0)?,
                kind: if kind == "document" {
                    Kind::Document
                } else {
                    Kind::Registered
                },
                name: r.get(2)?,
                redirects: serde_json::from_str(&redirects).unwrap_or_default(),
                made: r.get(4)?,
                used: r.get(5)?,
                fresh: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

/// Makes room for one more client of `kind`: those no longer used go, and
/// one more when the kind is at its limit. Answers who went, and whether
/// there is room now.
///
/// Anyone on the internet can register, so which registered client goes
/// decides whether strangers can make the home forget the real ones: first
/// one that no signed-in person's page ever asked about, the oldest of
/// them; then the one a page asked about longest ago; never one that has a
/// connection (`held`), so there is no room when every one has. A document
/// can be fetched again: the one unused longest goes, one without a
/// connection first.
pub(super) fn make_room(
    clients: &mut HashMap<String, Client>,
    kind: Kind,
    now: i64,
    held: &HashSet<String>,
) -> (Vec<String>, bool) {
    let max = match kind {
        Kind::Registered => MAX_CLIENTS,
        Kind::Document => MAX_DOCUMENTS,
    };
    let old = |c: &Client| match c.kind {
        Kind::Registered => now - c.used >= CLIENT_IDLE_MS,
        Kind::Document => now - c.made >= DOCUMENT_STALE_MS,
    };
    let mut gone: Vec<String> = clients
        .values()
        .filter(|c| old(c))
        .map(|c| c.id.clone())
        .collect();
    for id in &gone {
        clients.remove(id);
    }
    while clients.values().filter(|c| c.kind == kind).count() >= max {
        let of_kind = clients.values().filter(|c| c.kind == kind);
        let next = match kind {
            Kind::Registered => of_kind
                .filter(|c| !held.contains(&c.id))
                .min_by_key(|c| (c.asked_about(), c.used)),
            Kind::Document => of_kind.min_by_key(|c| (held.contains(&c.id), c.used)),
        };
        let Some(id) = next.map(|c| c.id.clone()) else {
            return (gone, false);
        };
        clients.remove(&id);
        gone.push(id);
    }
    (gone, true)
}

/// Keeps a client, in memory and in `home.db`, within the limit of its
/// kind; answers whether there was room for it.
async fn keep(core: &Core, c: &Client, now: i64) -> bool {
    let (gone, room) = {
        let mut st = lock(&core.mcp.oauth.st);
        let held: HashSet<String> = st.grants.values().map(|g| g.client.clone()).collect();
        st.clients.remove(&c.id);
        let (gone, room) = make_room(&mut st.clients, c.kind, now, &held);
        if room {
            st.clients.insert(c.id.clone(), c.clone());
        }
        (gone, room)
    };
    let c = c.clone();
    let written = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            for id in gone {
                dbs.home
                    .execute("DELETE FROM oauth_client WHERE id = ?1", params![id])
                    .map_err(e)?;
            }
            if !room {
                return Ok(());
            }
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO oauth_client (id, kind, name, redirects, made, used, fresh)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        c.id,
                        c.kind.as_str(),
                        c.name,
                        serde_json::to_string(&c.redirects).unwrap_or_default(),
                        c.made,
                        c.used,
                        c.fresh
                    ],
                )
                .map(|_| ())
                .map_err(e)
        })
        .await;
    if let Err(e) = written {
        tracing::warn!("a client of an AI assistant could not be written: {e}");
    }
    room
}

/// Notes that the page of a signed-in person asked about a client now.
fn touch(core: &Core, id: &str, now: i64) {
    let used = match lock(&core.mcp.oauth.st).clients.get_mut(id) {
        Some(c) => {
            // Later than when it was made, which is how it is known as
            // asked about.
            c.used = now.max(c.made + 1);
            c.used
        }
        None => return,
    };
    let id = id.to_owned();
    core.db.post(move |dbs| {
        let _ = dbs.home.execute(
            "UPDATE oauth_client SET used = ?1 WHERE id = ?2",
            params![used, id],
        );
    });
}

// ------------------------------------------------------------------ registering

/// Registers a client (RFC 7591): `redirect_uris`, and a name if it gives
/// one; what else it asks for is passed over, and it is a public client
/// whatever it asked.
pub async fn register(core: &Arc<Core>, asked: &Map<String, Json>, now: i64) -> Result<Client, Refusal> {
    let bad = "redirect_uris is needed: 1 to 10 addresses, each https or http to the client's own machine, without a fragment, of at most 2,000 characters and 4,000 together";
    let Some(Json::Array(list)) = asked.get("redirect_uris") else {
        return Err(Refusal::new("invalid_redirect_uri", bad));
    };
    if list.is_empty() || list.len() > MAX_REDIRECTS {
        return Err(Refusal::new("invalid_redirect_uri", bad));
    }
    let mut redirects: Vec<String> = Vec::with_capacity(list.len());
    for r in list {
        let Some(r) = r.as_str().filter(|r| redirect_valid(r)) else {
            return Err(Refusal::new("invalid_redirect_uri", bad));
        };
        if !redirects.iter().any(|x| x == r) {
            redirects.push(r.to_owned());
        }
    }
    if !redirects_fit(&redirects) {
        return Err(Refusal::new("invalid_redirect_uri", bad));
    }
    let name = match asked.get("client_name") {
        None | Some(Json::Null) => String::new(),
        Some(Json::String(n)) => clean_name(n),
        Some(_) => {
            return Err(Refusal::new(
                "invalid_client_metadata",
                "client_name must be text",
            ));
        }
    };
    let name = if name.is_empty() {
        redirects
            .first()
            .and_then(|r| host_of(r))
            .unwrap_or_else(|| "An assistant".to_owned())
    } else {
        name
    };
    let c = Client {
        id: format!("oc_{}", homesm_base::ids::random(16)),
        kind: Kind::Registered,
        name,
        redirects,
        made: now,
        used: now,
        fresh: 0,
    };
    if !keep(core, &c, now).await {
        return Err(Refusal::not_now(
            "50 clients are registered and each has a connection: name the client by its own document, or have a connection withdrawn",
        ));
    }
    Ok(c)
}

// ------------------------------------------------------------------ a client's own document

/// The address of a client's own document, if `client_id` may be one:
/// `https`, a host with a name, a path that is more than `/`, no user name,
/// no fragment, and no `.` or `..` in the path.
pub(super) fn document_address(client_id: &str) -> Option<Url> {
    if client_id.len() > MAX_PARAM || !client_id.starts_with("https://") || client_id.contains('#') {
        return None;
    }
    let url = parse_url(client_id).ok()?;
    let named = url.host.contains('.')
        && url.host.len() <= MAX_HOST
        && url.host.bytes().any(|b| b.is_ascii_alphabetic())
        && url.host.parse::<IpAddr>().is_err();
    let path = url.target.split('?').next().unwrap_or_default();
    let plain = path.len() > 1 && !path.split('/').any(|s| s == "." || s == "..");
    (url.tls && named && plain).then_some(url)
}

/// What a client's document says, if it is one the home takes: its name and
/// its redirect addresses.
pub(super) fn read_document(client_id: &str, body: &[u8]) -> Result<(String, Vec<String>), String> {
    let Ok(Json::Object(doc)) = serde_json::from_slice::<Json>(body) else {
        return Err("the document is not a JSON object".into());
    };
    if doc.get("client_id").and_then(Json::as_str) != Some(client_id) {
        return Err("the document's client_id is not its own address".into());
    }
    if doc.contains_key("client_secret") || doc.contains_key("client_secret_expires_at") {
        return Err("the document carries a client secret".into());
    }
    match doc.get("token_endpoint_auth_method") {
        None => {}
        Some(Json::String(m)) if m == "none" => {}
        Some(_) => {
            return Err(
                "the document asks for another way to sign in than none: this home takes public clients only"
                    .into(),
            );
        }
    }
    let name = doc
        .get("client_name")
        .and_then(Json::as_str)
        .map(clean_name)
        .filter(|n| !n.is_empty())
        .ok_or("the document has no client_name")?;
    let list = doc
        .get("redirect_uris")
        .and_then(Json::as_array)
        .filter(|l| !l.is_empty() && l.len() <= MAX_REDIRECTS)
        .ok_or("the document has no redirect_uris, or more than 10")?;
    let mut redirects = Vec::with_capacity(list.len());
    for r in list {
        let r = r
            .as_str()
            .filter(|r| redirect_valid(r))
            .ok_or("a redirect address of the document is neither https nor the client's own machine")?;
        redirects.push(r.to_owned());
    }
    if !redirects_fit(&redirects) {
        return Err("the document's redirect addresses are longer than 4,000 characters together".into());
    }
    Ok((name, redirects))
}

/// A document as it was fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fetched {
    pub(super) body: Vec<u8>,
    /// What `Cache-Control: max-age` said, in milliseconds.
    pub(super) max_age: Option<i64>,
}

/// Whether an address is a public one: not this machine, a private network,
/// a link-local, shared, documentation, benchmark, multicast or reserved
/// range, or an IPv6 address that carries an IPv4 one.
pub(super) fn public_address(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_broadcast()
                || a.is_documentation()
                || a.is_unspecified()
                || a.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && o[1] & 0xc0 == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && o[1] & 0xfe == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            // Global unicast (2000::/3), without the ranges set aside in it:
            // 2001::/23 (Teredo and other protocols), 2001:db8::/32
            // (documentation), 2002::/16 (6to4, an IPv4 address inside).
            s[0] & 0xe000 == 0x2000
                && !(s[0] == 0x2001 && s[1] < 0x0200)
                && !(s[0] == 0x2001 && s[1] == 0x0db8)
                && s[0] != 0x2002
        }
    }
}

/// The milliseconds a `Cache-Control` header lets an answer be kept.
pub(super) fn max_age(cache_control: Option<&str>) -> Option<i64> {
    let v = cache_control?.to_ascii_lowercase();
    if v.split(',').any(|d| matches!(d.trim(), "no-store" | "no-cache")) {
        return Some(0);
    }
    v.split(',').find_map(|d| {
        let secs: i64 = d.trim().strip_prefix("max-age=")?.trim().parse().ok()?;
        Some(secs.clamp(0, 366 * 24 * 3600) * 1000)
    })
}

/// One `GET` on an open connection: status 200 and a body of at most
/// [`DOCUMENT_BYTES`], or an error. A redirect is not followed.
pub(super) async fn get<S>(io: S, host: &str, target: &str) -> Result<Fetched, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("{host}: {e}"))?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let result = async {
        let request = hyper::Request::builder()
            .method(hyper::Method::GET)
            .uri(target)
            .header(hyper::header::HOST, host)
            .header(hyper::header::ACCEPT, "application/json")
            .header(
                hyper::header::USER_AGENT,
                concat!("homesm/", env!("CARGO_PKG_VERSION")),
            )
            .header(hyper::header::CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(|_| format!("{host}: the request could not be built"))?;
        let res = sender
            .send_request(request)
            .await
            .map_err(|e| format!("{host}: {e}"))?;
        if res.status() != hyper::StatusCode::OK {
            return Err(format!("{host} answered HTTP {}", res.status().as_u16()));
        }
        let max_age = max_age(
            res.headers()
                .get(hyper::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
        );
        let body = Limited::new(res.into_body(), DOCUMENT_BYTES)
            .collect()
            .await
            .map_err(|_| format!("{host}: the document is larger than 5 KiB or broke off"))?
            .to_bytes();
        Ok(Fetched {
            body: body.to_vec(),
            max_age,
        })
    }
    .await;
    driver.abort();
    result
}

/// Fetches a client's document over TLS from a public address of its host.
async fn fetch_over_tls(url: &Url) -> Result<Fetched, String> {
    let found = tokio::net::lookup_host((url.host.as_str(), url.port))
        .await
        .map_err(|e| format!("the name {} cannot be looked up: {e}", url.host))?;
    let addrs: Vec<SocketAddr> = found.take(MAX_ADDRESSES).collect();
    if addrs.is_empty() {
        return Err(format!("{} has no address", url.host));
    }
    if let Some(a) = addrs.iter().find(|a| !public_address(a.ip())) {
        return Err(format!(
            "{} has the address {}, which is not a public one",
            url.host,
            a.ip()
        ));
    }
    let host = if url.port == 443 {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let mut last = format!("{} cannot be reached", url.host);
    for addr in addrs.into_iter().take(TRIED_ADDRESSES) {
        match TcpStream::connect(addr).await {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                let tls = homesm_modkit::https::Client::new(Vec::new())
                    .secure(&url.host, tcp)
                    .await?;
                return get(tls, &host, &url.target).await;
            }
            Err(e) => last = format!("{} ({addr}) cannot be reached: {e}", url.host),
        }
    }
    Err(last)
}

async fn fetch(client_id: &str) -> Result<Fetched, String> {
    #[cfg(test)]
    if let Some(served) = super::tests::document_for(client_id) {
        return served;
    }
    let url = document_address(client_id).ok_or("not the address of a client's document")?;
    tokio::time::timeout(DOCUMENT_FETCH, fetch_over_tls(&url))
        .await
        .map_err(|_| {
            format!(
                "{} did not answer within {} s",
                url.host,
                DOCUMENT_FETCH.as_secs()
            )
        })?
}

// ------------------------------------------------------------------ who asks

/// One of the [`FETCHES_AT_ONCE`] fetches of a client's document that run at
/// one time; its place is free again when it is dropped.
struct Fetching<'a>(&'a Core);

impl<'a> Fetching<'a> {
    fn begin(core: &'a Core) -> Option<Fetching<'a>> {
        let mut st = lock(&core.mcp.oauth.st);
        if st.fetching >= FETCHES_AT_ONCE {
            return None;
        }
        st.fetching += 1;
        Some(Fetching(core))
    }
}

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        let mut st = lock(&self.0.mcp.oauth.st);
        st.fetching = st.fetching.saturating_sub(1);
    }
}

/// Whether asking who a client is would fetch its document now: its id may
/// be the address of one, and no fresh copy is kept.
pub fn would_fetch(core: &Core, client_id: &str, now: i64) -> bool {
    !client_id.starts_with("oc_")
        && document_address(client_id).is_some()
        && !lock(&core.mcp.oauth.st)
            .clients
            .get(client_id)
            .is_some_and(|c| c.kind == Kind::Document && now < c.fresh)
}

/// Who the client of an authorization request is, for the page of a
/// signed-in person: a registered client by its id, or a client's own
/// document, fetched when no fresh copy is kept, [`FETCHES_AT_ONCE`] at one
/// time.
pub async fn resolve(core: &Arc<Core>, client_id: &str, now: i64) -> Result<Client, NotKnown> {
    if client_id.starts_with("oc_") {
        let found = lock(&core.mcp.oauth.st)
            .clients
            .get(client_id)
            .filter(|c| c.kind == Kind::Registered && now - c.used < CLIENT_IDLE_MS)
            .cloned();
        return match found {
            Some(c) => {
                touch(core, &c.id, now);
                Ok(c)
            }
            None => Err(NotKnown::Unknown),
        };
    }
    if document_address(client_id).is_none() {
        return Err(NotKnown::Unknown);
    }
    let copy = lock(&core.mcp.oauth.st)
        .clients
        .get(client_id)
        .filter(|c| c.kind == Kind::Document)
        .cloned();
    if let Some(c) = &copy
        && now < c.fresh
    {
        touch(core, &c.id, now);
        return Ok(c.clone());
    }
    let fetched = match Fetching::begin(core) {
        Some(_place) => fetch(client_id).await,
        // No place to fetch it now: the last good copy serves, as when
        // the document cannot be fetched.
        None => {
            return match copy {
                Some(c) if now - c.made < DOCUMENT_STALE_MS => {
                    touch(core, &c.id, now);
                    Ok(c)
                }
                _ => Err(NotKnown::Busy),
            };
        }
    };
    match fetched {
        Ok(f) => {
            let (name, redirects) = read_document(client_id, &f.body).map_err(NotKnown::Unreadable)?;
            let keep_for = f
                .max_age
                .unwrap_or(DOCUMENT_FRESH_MIN_MS)
                .clamp(DOCUMENT_FRESH_MIN_MS, DOCUMENT_FRESH_MAX_MS);
            let c = Client {
                id: client_id.to_owned(),
                kind: Kind::Document,
                name,
                redirects,
                made: now,
                used: now,
                fresh: now + keep_for,
            };
            keep(core, &c, now).await;
            Ok(c)
        }
        Err(why) => match copy {
            // The host refuses or cannot be reached for a while: the last
            // good copy serves.
            Some(c) if now - c.made < DOCUMENT_STALE_MS => {
                tracing::info!("an assistant's document could not be fetched ({why}); the copy kept serves");
                touch(core, &c.id, now);
                Ok(c)
            }
            _ => Err(NotKnown::Unreadable(why)),
        },
    }
}
