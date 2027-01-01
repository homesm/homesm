//! Several homes (docs/contracts/api.md, "Several homes"; architecture.md,
//! A36): a person who looks after several homes turns Multihome on, links
//! other homes with a one-time code made there, sees them on the Homes page
//! and opens them through this core, which passes their API and event
//! connection on with the link's token. Devices of a linked home are shown
//! in this one by the module `homes` (docs/modules/homes.md).
//!
//! Both sides live here:
//! - **the home that issues a link**: codes (in memory, as hashes, 15
//!   minutes, one use), the link itself as a token of kind `home_link`
//!   (stored as a hash like every token) that acts with its person's rights
//!   narrowed to seeing and controlling, the list of links granted and
//!   cutting one;
//! - **the home that holds a link**: the links of each person (`home.db`,
//!   their tokens in `secrets.db`), the Homes page's cards, the proxy.

mod client;
mod proxy;
mod summary;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{Method, StatusCode};
use axum::routing::{any, delete, get, post};
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

pub use client::parse_address;
pub use summary::summary;

use crate::access;
use crate::api::{ApiError, Auth, Body, FromAway, Principal, R, St, created, need_session, no_content, ok};
use crate::core::{Core, TokenRec, lock};
use crate::db::Dbs;
use crate::model::{FIRST_HOME, Right, Rights};

/// The kind of token a link to this home is.
pub const KIND: &str = "home_link";
/// The module that shows devices of linked homes in this one.
pub const MODULE: &str = "homes";
/// Links this home holds to other homes, everyone's together.
pub const MAX_LINKS: usize = 20;
/// Links other homes hold to this one.
pub const MAX_GRANTED: usize = 20;
/// Codes waiting to be redeemed at once, and how long each waits.
pub const MAX_CODES: usize = 10;
pub const CODE_MS: i64 = 15 * MINUTE;
/// Devices of one linked home shown in this one.
pub const MAX_DEVICES: usize = 200;
/// A linked home's summary is read again when older than this.
const SUMMARY_FRESH_MS: i64 = 10_000;
/// How long a linked home has to answer for its card.
const SUMMARY_WAIT: Duration = Duration::from_secs(5);
/// How long the other home has to redeem a code, and to cut a link.
const JOIN_WAIT: Duration = Duration::from_secs(10);
/// A linked home's summary is at most this large.
const SUMMARY_BYTES: usize = 256 * 1024;
/// When a link was last reached is written at most this often.
const REACHED_WRITE_MS: i64 = MINUTE;
/// How long showing a device waits for the module and for the device.
const SHOW_WAIT: Duration = Duration::from_secs(15);

/// How a linked home answered last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Online,
    Unreachable,
    /// The other home refused the link: it was cut there.
    Withdrawn,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkState::Online => "online",
            LinkState::Unreachable => "unreachable",
            LinkState::Withdrawn => "withdrawn",
        }
    }
}

/// A link this home holds to another home.
#[derive(Debug, Clone)]
pub struct Link {
    pub id: String,
    /// The person of this home it belongs to.
    pub person: String,
    /// `http://host:port`.
    pub address: String,
    /// The other home's name, as it last said.
    pub name: String,
    /// The other home's id (`h_…`).
    pub home: String,
    /// The link's id there (`t_…`).
    pub remote: String,
    pub added: i64,
    pub last_reached: Option<i64>,
    reached_written: Option<i64>,
    /// The link's secret, from `secrets.db`.
    pub token: String,
    pub state: LinkState,
    pub detail: Option<String>,
    summary: Option<(i64, Json)>,
}

/// A code waiting to be redeemed.
struct Code {
    hash: String,
    person: String,
    /// The home it was made in, which the link reaches.
    home: String,
    expires: i64,
}

/// What this home keeps about several homes.
#[derive(Default)]
pub struct Homes {
    /// This home's id, made once (`home.db`, meta `home_id`).
    pub home_id: String,
    /// The people who have Multihome on.
    pub on: HashSet<String>,
    pub links: BTreeMap<String, Link>,
    codes: Vec<Code>,
    gates: HashMap<String, proxy::Gate>,
    /// Told when a link ends, so that its open event connections close.
    closers: HashMap<String, tokio::sync::watch::Sender<bool>>,
}

/// [`Homes`] behind its lock, and when something last happened here.
pub struct Store {
    inner: Mutex<Homes>,
    last_active: AtomicI64,
}

impl Store {
    pub fn new(h: Homes) -> Store {
        Store {
            inner: Mutex::new(h),
            last_active: AtomicI64::new(0),
        }
    }
    pub fn lock(&self) -> MutexGuard<'_, Homes> {
        lock(&self.inner)
    }
    /// A command was sent or a rule ran.
    pub fn active(&self) {
        self.last_active.store(now_ms(), Ordering::Relaxed);
    }
    pub fn last_active(&self) -> Option<i64> {
        Some(self.last_active.load(Ordering::Relaxed)).filter(|t| *t > 0)
    }
}

/// Reads what is kept at start; makes this home's id the first time.
pub fn load(dbs: &mut Dbs) -> Result<Homes, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let id: Option<String> = dbs
        .home
        .query_row("SELECT value FROM meta WHERE key = 'home_id'", [], |r| r.get(0))
        .ok();
    let home_id = match id {
        Some(i) => i,
        None => {
            let i = homesm_base::ids::new("h_");
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES ('home_id', ?1)",
                    params![i],
                )
                .map_err(e)?;
            i
        }
    };
    let mut on = HashSet::new();
    {
        let mut st = dbs.home.prepare("SELECT person FROM multihome").map_err(e)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(e)?;
        for r in rows.flatten() {
            on.insert(r);
        }
    }
    let mut tokens: HashMap<String, String> = HashMap::new();
    {
        let mut st = dbs
            .secrets
            .prepare("SELECT id, token FROM home_link")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(e)?;
        for (id, t) in rows.flatten() {
            tokens.insert(id, t);
        }
    }
    let mut links = BTreeMap::new();
    {
        let mut st = dbs
            .home
            .prepare("SELECT id, person, address, name, home, remote, added, last_reached FROM home_link")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })
            .map_err(e)?;
        for (id, person, address, name, home, remote, added, last_reached) in rows.flatten() {
            // A link whose token is not in secrets.db (a home.db brought
            // back without it) cannot be used; it is listed as withdrawn.
            let token = tokens.get(&id).cloned().unwrap_or_default();
            let state = if token.is_empty() {
                LinkState::Withdrawn
            } else {
                LinkState::Unreachable
            };
            links.insert(
                id.clone(),
                Link {
                    id,
                    person,
                    address,
                    name,
                    home,
                    remote,
                    added,
                    last_reached,
                    reached_written: last_reached,
                    token,
                    state,
                    detail: None,
                    summary: None,
                },
            );
        }
    }
    Ok(Homes {
        home_id,
        on,
        links,
        ..Default::default()
    })
}

/// Whether the home may use Multihome: always. Everything HomeSM does in a
/// home is free and unlimited, Multihome included (A26); the home's licence
/// (`System.licence`, remote_link.rs) is for Remote Link's services alone, and
/// nothing in the home depends on it (A23).
pub fn licensed(_core: &Core) -> bool {
    true
}

/// A link's rights: its person's, narrowed to seeing and controlling. The
/// right for protected kinds and the person's hours stay as they are.
pub fn narrowed(person: &Rights) -> Rights {
    let cap = |r: Right| r.min(Right::Control);
    Rights {
        home: cap(person.home),
        places: person.places.iter().map(|(k, v)| (k.clone(), cap(*v))).collect(),
        devices: person.devices.iter().map(|(k, v)| (k.clone(), cap(*v))).collect(),
        protected_kinds: person.protected_kinds,
        valid: person.valid.clone(),
        home_network_only: person.home_network_only,
        shared: person.shared.map(cap),
        // A link has no chat.
        chat: None,
    }
}

/// What a link may ask of this home's API (`path` within `/api/v1`): read
/// what its person may see, except tokens, backups, the record of changes
/// and this home's own links and codes; send commands, run routines and
/// scenes, answer notifications, change a list's items, arrange the
/// person's own home screen; withdraw itself. Nothing else: no settings,
/// rules, people, tokens, codes or links, no signing in or out.
pub fn link_may(method: &Method, path: &str) -> bool {
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let s = |i: usize| seg.get(i).copied().unwrap_or("");
    match *method {
        Method::GET | Method::HEAD => {
            !matches!(s(0), "tokens" | "changes" | "homes")
                && !(s(0) == "system" && s(1) == "backups")
                && !(s(0) == "people" && s(2) == "second-step")
        }
        Method::POST => match (s(0), seg.len()) {
            ("devices" | "places", 3) => s(2) == "command",
            ("operations", 3) => s(2) == "cancel",
            ("automation", 4) => matches!(s(1), "routines" | "scenes") && s(3) == "run",
            ("notifications", 3) => s(2) == "answer",
            ("lists", 3) => matches!(s(2), "items" | "clear" | "undo"),
            _ => false,
        },
        Method::PATCH => s(0) == "lists" && s(2) == "items" && seg.len() == 4,
        // The person's own arrangement of the home screen there.
        Method::PUT => s(0) == "people" && s(2) == "screen" && seg.len() == 3,
        Method::DELETE => {
            (s(0) == "lists" && s(2) == "items" && seg.len() == 4)
                || (s(0) == "people" && s(2) == "screen" && seg.len() == 3)
                || (s(0) == "homes" && s(1) == "granted" && seg.len() == 3)
        }
        _ => false,
    }
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/system/summary", get(summary_get))
        .route("/people/{id}/multihome", get(multihome_get).put(multihome_put))
        .route("/homes", get(homes_list).post(home_add))
        .route("/homes/codes", post(code_add))
        .route(
            "/homes/join",
            crate::api::at_most(crate::api::MAX_OPEN_BODY, post(join)),
        )
        .route("/homes/granted", get(granted))
        .route("/homes/granted/{id}", delete(granted_delete))
        .route("/homes/{id}", get(home_get).delete(home_delete))
        .route("/homes/{id}/devices", post(home_device_add))
        .route("/homes/{id}/api/{*path}", any(proxy::api))
        .route("/homes/{id}/events", get(proxy::events))
}

// ------------------------------------------------------------------ the summary

async fn summary_get(State(core): St, Auth(p): Auth) -> R {
    ok(summary(&core, &p, &p.home))
}

// ------------------------------------------------------------------ the switch

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnOff {
    on: bool,
}

fn switch_json(core: &Core, person: &str) -> Json {
    json!({ "on": core.homes.lock().on.contains(person), "licensed": licensed(core) })
}

async fn multihome_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    if p.person != id && !p.is_admin() {
        return Err(ApiError::forbidden("you may see only your own"));
    }
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    ok(switch_json(&core, &id))
}

async fn multihome_put(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<OnOff>) -> R {
    if p.person != id {
        return Err(ApiError::forbidden(
            "each person turns Multihome on for themselves",
        ));
    }
    need_session(&p)?;
    if b.on && !licensed(&core) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "licence_needed",
            "this home's licence does not include Multihome",
        ));
    }
    let id2 = id.clone();
    let on = b.on;
    core.db
        .call(move |dbs| {
            if on {
                dbs.home.execute(
                    "INSERT OR IGNORE INTO multihome (person, since) VALUES (?1, ?2)",
                    params![id2, now_ms()],
                )
            } else {
                dbs.home
                    .execute("DELETE FROM multihome WHERE person = ?1", params![id2])
            }
            .map(|_| ())
            .map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut h = core.homes.lock();
        if on {
            h.on.insert(id.clone());
        } else {
            h.on.remove(&id);
            // The person's open connections to other homes close.
            let mine: Vec<String> = h
                .links
                .values()
                .filter(|l| l.person == id)
                .map(|l| l.id.clone())
                .collect();
            for l in mine {
                h.close(&l);
            }
        }
    }
    ok(switch_json(&core, &id))
}

impl Homes {
    /// Closes the open event connections of a link.
    fn close(&mut self, link: &str) {
        if let Some(tx) = self.closers.remove(link) {
            let _ = tx.send(true);
        }
    }
    /// The receiver an event connection of a link closes on.
    fn closer(&mut self, link: &str) -> tokio::sync::watch::Receiver<bool> {
        self.closers
            .entry(link.to_owned())
            .or_insert_with(|| tokio::sync::watch::channel(false).0)
            .subscribe()
    }
}

/// The holding side serves a signed-in browser of a person with Multihome on.
fn need_multihome(core: &Core, p: &Principal) -> Result<(), ApiError> {
    need_session(p)?;
    if !core.homes.lock().on.contains(&p.person) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "multihome_off",
            "turn Multihome on in your settings first",
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ the issuing side

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CodeNew {
    person: Option<String>,
}

fn granted_count(core: &Core) -> usize {
    lock(&core.tokens).values().filter(|t| t.kind == KIND).count()
}

async fn code_add(State(core): St, Auth(p): Auth, crate::api::Raw(body): crate::api::Raw) -> R {
    p.need_admin()?;
    need_session(&p)?;
    let b: CodeNew = if body.iter().all(u8::is_ascii_whitespace) {
        CodeNew::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::invalid("", e.to_string()))?
    };
    let person = b.person.unwrap_or_else(|| p.person.clone());
    {
        let m = lock(&core.model);
        let who = m
            .people
            .get(&person)
            .ok_or_else(|| ApiError::invalid("/person", "no such person"))?;
        if who.rights.home_network_only {
            return Err(ApiError::conflict(
                "this person may use the home only from its network, and a link comes from another machine",
            ));
        }
    }
    if granted_count(&core) >= MAX_GRANTED {
        return Err(limit(format!("at most {MAX_GRANTED} links to this home")));
    }
    let (shown, hash) = access::one_time_code()?;
    let now = now_ms();
    let expires = now + CODE_MS;
    {
        let mut h = core.homes.lock();
        h.codes.retain(|c| c.expires > now);
        if h.codes.len() >= MAX_CODES {
            return Err(limit(format!("at most {MAX_CODES} codes at a time")));
        }
        h.codes.push(Code {
            hash,
            person: person.clone(),
            home: p.home.clone(),
            expires,
        });
    }
    created(json!({ "code": shown, "expires": format_rfc3339(expires), "person": person }))
}

fn limit(msg: String) -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinHome {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    code: String,
    home: JoinHome,
}

/// The keys wrong codes are counted under: the network and every network
/// together, so that guesses spread over many addresses are bounded too.
fn join_keys(from: access::Origin) -> Vec<access::Key> {
    vec![
        access::Key::From(access::Kind::Join, from),
        access::Key::Everyone(access::Kind::Join),
    ]
}

fn is_id(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|r| {
        (8..=40).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

async fn join(
    State(core): St,
    crate::api::AttemptsFrom(from): crate::api::AttemptsFrom,
    Body(b): Body<Join>,
) -> R {
    let keys = join_keys(from);
    let now = now_ms();
    if let Some(w) = lock(&core.attempts).wait_s(&keys, now) {
        return Err(crate::api::too_many(w));
    }
    if !is_id(&b.home.id, "h_") {
        return Err(ApiError::invalid("/home/id", "not a home's id"));
    }
    let name = crate::api::check_name("/home/name", &b.home.name)?;
    let wanted = access::recovery_hash(&b.code);
    let found = {
        let mut h = core.homes.lock();
        if h.home_id == b.home.id {
            return Err(ApiError::conflict("this is the same home"));
        }
        h.codes.retain(|c| c.expires > now);
        let at = wanted.and_then(|w| h.codes.iter().position(|c| c.hash == w));
        at.map(|i| h.codes.remove(i))
    };
    let Some(code) = found else {
        lock(&core.attempts).failed(&keys, now);
        return Err(ApiError::invalid("/code", "this code is wrong, used or too old"));
    };
    lock(&core.attempts).succeeded(&keys[..1]);
    let person_name = {
        let m = lock(&core.model);
        let who = m
            .people
            .get(&code.person)
            .ok_or_else(|| ApiError::conflict("the person this code was for is no longer here"))?;
        if who.rights.home_network_only {
            return Err(ApiError::conflict(
                "this person may use the home only from its network",
            ));
        }
        who.name.clone()
    };
    if granted_count(&core) >= MAX_GRANTED {
        return Err(limit(format!("at most {MAX_GRANTED} links to this home")));
    }
    let (secret, hash) = access::new_secret();
    let rec = TokenRec {
        id: homesm_base::ids::new("t_"),
        person: code.person,
        kind: KIND.into(),
        name,
        hash: hash.clone(),
        rights: Rights::default(),
        read_all: false,
        created: now,
        last_used: None,
        expires: None,
        home: Some(code.home.clone()),
        pq: None,
    };
    crate::api::save_token(&core, &rec).await?;
    // The model's lock is never taken while this one is held: rules read
    // this one while they hold the model's.
    let home_name = lock(&core.model).home_name(&code.home);
    // A link reaches one home: the installation's id names its first, and
    // `<id>.<home>` another of its homes.
    let home_id = {
        let id = core.homes.lock().home_id.clone();
        if code.home == FIRST_HOME {
            id
        } else {
            format!("{id}.{}", code.home)
        }
    };
    let link = rec.id.clone();
    lock(&core.tokens).insert(hash, rec);
    tracing::info!(
        "a link to this home was made for {person_name} by {}",
        b.home.name
    );
    created(json!({
        "token": secret, "link": link,
        "home": { "id": home_id, "name": home_name }, "person": person_name,
    }))
}

async fn granted(State(core): St, Auth(p): Auth) -> R {
    let names: HashMap<String, String> = lock(&core.model)
        .people
        .values()
        .map(|x| (x.id.clone(), x.name.clone()))
        .collect();
    let mut list: Vec<TokenRec> = lock(&core.tokens)
        .values()
        .filter(|t| {
            t.kind == KIND
                && t.home.as_deref().unwrap_or(FIRST_HOME) == p.home
                && (p.is_admin() || t.person == p.person)
        })
        .cloned()
        .collect();
    list.sort_by_key(|t| t.created);
    ok(json!(
        list.into_iter()
            .map(|t| {
                let mut j = json!({
                    "id": t.id, "person": t.person,
                    "person_name": names.get(&t.person).cloned().unwrap_or_default(),
                    "home": t.name, "added": format_rfc3339(t.created),
                });
                if let Some(u) = t.last_used {
                    j["last_used"] = json!(format_rfc3339(u));
                }
                j
            })
            .collect::<Vec<_>>()
    ))
}

async fn granted_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let found = {
        let mut t = lock(&core.tokens);
        let key = t
            .iter()
            .find(|(_, x)| {
                x.id == id
                    && x.kind == KIND
                    && if p.kind == KIND {
                        p.token == id
                    } else {
                        p.is_admin() || x.person == p.person
                    }
            })
            .map(|(k, _)| k.clone());
        key.and_then(|k| t.remove(&k))
    };
    let Some(rec) = found else {
        return Err(ApiError::not_found("link"));
    };
    // Open event connections of the link look again and close at once.
    core.access_changed();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM token WHERE id = ?1", params![id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    tracing::info!("the link of {} to this home was cut", rec.name);
    no_content()
}

// ------------------------------------------------------------------ the holding side

fn card(l: &Link) -> Json {
    let mut j = json!({
        "id": l.id, "name": l.name, "here": false, "state": l.state.as_str(),
        "address": l.address, "added": format_rfc3339(l.added),
    });
    if let Some(t) = l.last_reached {
        j["last_reached"] = json!(format_rfc3339(t));
    }
    if let Some(d) = &l.detail {
        j["detail"] = json!(d);
    }
    if l.state == LinkState::Online
        && let Some((_, s)) = &l.summary
    {
        j["summary"] = s.clone();
    }
    j
}

fn here_card(core: &Core, p: &Principal) -> Json {
    let s = summary(core, p, &p.home);
    json!({ "id": "here", "name": s["name"], "here": true, "local": true, "home": p.home, "state": "online", "summary": s })
}

/// Another home of this installation, as a card: answered here.
fn local_card(core: &Core, p: &Principal, home: &str) -> Json {
    let s = summary(core, p, home);
    json!({ "id": home, "name": s["name"], "here": false, "local": true, "home": home, "state": "online", "summary": s })
}

/// A link of the person, or 404.
fn own_link(core: &Core, p: &Principal, id: &str) -> Result<Link, ApiError> {
    core.homes
        .lock()
        .links
        .get(id)
        .filter(|l| l.person == p.person)
        .cloned()
        .ok_or_else(|| ApiError::not_found("home"))
}

/// The other home answered through the link.
pub(crate) fn reached(core: &Core, id: &str, summary: Option<Json>) {
    let now = now_ms();
    let write = {
        let mut h = core.homes.lock();
        let Some(l) = h.links.get_mut(id) else { return };
        l.state = LinkState::Online;
        l.detail = None;
        l.last_reached = Some(now);
        let mut renamed = false;
        if let Some(s) = summary {
            if let Some(n) = s["name"].as_str()
                && !n.is_empty()
                && n != l.name
            {
                l.name = n.chars().take(crate::model::MAX_NAME).collect();
                renamed = true;
            }
            l.summary = Some((now, s));
        }
        let due = renamed || l.reached_written.is_none_or(|w| now - w >= REACHED_WRITE_MS);
        if due {
            l.reached_written = Some(now);
        }
        due.then(|| (l.id.clone(), l.name.clone()))
    };
    if let Some((id, name)) = write {
        core.db.post(move |dbs| {
            let _ = dbs.home.execute(
                "UPDATE home_link SET last_reached = ?1, name = ?2 WHERE id = ?3",
                params![now, name, id],
            );
        });
    }
}

/// The other home did not answer, or refused the link.
pub(crate) fn not_reached(core: &Core, id: &str, state: LinkState, detail: String) {
    let mut h = core.homes.lock();
    if let Some(l) = h.links.get_mut(id) {
        l.state = state;
        l.detail = Some(detail);
        l.summary = None;
    }
    if state == LinkState::Withdrawn {
        h.close(id);
    }
}

/// Reads a linked home's summary, unless one fresh enough is kept.
async fn refresh(core: &Arc<Core>, id: &str, force: bool) {
    let (addr, token) = {
        let h = core.homes.lock();
        let Some(l) = h.links.get(id) else { return };
        if l.token.is_empty() {
            return;
        }
        if !force
            && l.state == LinkState::Online
            && l.summary
                .as_ref()
                .is_some_and(|(at, _)| now_ms() - at < SUMMARY_FRESH_MS)
        {
            return;
        }
        (l.address.clone(), l.token.clone())
    };
    let Ok(addr) = parse_address(&addr) else {
        not_reached(
            core,
            id,
            LinkState::Unreachable,
            "the address cannot be read".into(),
        );
        return;
    };
    let req = client::Req::new(Method::GET, "/api/v1/system/summary")
        .token(&token)
        .limit(SUMMARY_BYTES)
        .timeout(SUMMARY_WAIT);
    match client::send(&addr, req).await {
        Ok(a) if a.status == StatusCode::OK => match serde_json::from_slice::<Json>(&a.body) {
            Ok(s) if s.is_object() => reached(core, id, Some(s)),
            _ => not_reached(
                core,
                id,
                LinkState::Unreachable,
                "its answer cannot be read".into(),
            ),
        },
        Ok(a) if a.status == StatusCode::UNAUTHORIZED => {
            not_reached(core, id, LinkState::Withdrawn, "it refused the link".into())
        }
        Ok(a) => not_reached(
            core,
            id,
            LinkState::Unreachable,
            format!("it answered HTTP {}", a.status.as_u16()),
        ),
        Err(e) => not_reached(core, id, LinkState::Unreachable, e),
    }
}

async fn homes_list(State(core): St, Auth(p): Auth) -> R {
    // The homes of this installation need no Multihome; linked ones do.
    let local: Vec<String> = {
        let m = lock(&core.model);
        crate::installation::homes_for(&m, &p.person, &p.rights)
            .into_iter()
            .filter(|h| *h != p.home)
            .collect()
    };
    let linked = match need_multihome(&core, &p) {
        Ok(()) => true,
        Err(e) if local.is_empty() => return Err(e),
        Err(_) => false,
    };
    let ids: Vec<String> = if linked {
        core.homes
            .lock()
            .links
            .values()
            .filter(|l| l.person == p.person)
            .map(|l| l.id.clone())
            .collect()
    } else {
        Vec::new()
    };
    futures_util::future::join_all(ids.iter().map(|id| refresh(&core, id, false))).await;
    let mut list = vec![here_card(&core, &p)];
    list.extend(local.iter().map(|h| local_card(&core, &p, h)));
    if linked {
        let h = core.homes.lock();
        let mut mine: Vec<&Link> = h.links.values().filter(|l| l.person == p.person).collect();
        mine.sort_by_key(|l| l.added);
        list.extend(mine.into_iter().map(card));
    }
    ok(json!({ "homes": list, "limit": MAX_LINKS }))
}

async fn home_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_multihome(&core, &p)?;
    own_link(&core, &p, &id)?;
    refresh(&core, &id, true).await;
    let l = own_link(&core, &p, &id)?;
    ok(card(&l))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeAdd {
    address: String,
    code: String,
}

async fn home_add(State(core): St, Auth(p): Auth, FromAway(away): FromAway, Body(b): Body<HomeAdd>) -> R {
    need_multihome(&core, &p)?;
    // It makes this core send requests to an address the asker gives and
    // say what came of it, so, as for linking a calendar (api.rs,
    // `module_setup`), never from away (through Remote Link or a tunnel's
    // door) and never for a person whose rights hold only at some hours (a
    // guest).
    if away {
        return Err(ApiError::forbidden(
            "a home is added at home, not through Remote Link or a VPN",
        ));
    }
    if p.rights.valid.is_some() {
        return Err(ApiError::forbidden(
            "a person whose rights hold only at some hours does not add homes",
        ));
    }
    if b.address.chars().count() > 200 {
        return Err(ApiError::invalid("/address", "too long"));
    }
    let addr = parse_address(&b.address).map_err(|e| ApiError::invalid("/address", e))?;
    let home_name = lock(&core.model).meta.name.clone();
    let home_id = {
        let h = core.homes.lock();
        if h.links.len() >= MAX_LINKS {
            return Err(limit(format!("this home may link at most {MAX_LINKS} homes")));
        }
        h.home_id.clone()
    };
    let body = json!({ "code": b.code.trim(), "home": { "id": home_id, "name": home_name } });
    let req = client::Req::new(Method::POST, "/api/v1/homes/join")
        .json(&body)
        .limit(16 * 1024)
        .timeout(JOIN_WAIT);
    let a = client::send(&addr, req).await.map_err(unreachable)?;
    let answer: Json = serde_json::from_slice(&a.body).unwrap_or(Json::Null);
    if a.status != StatusCode::CREATED {
        let code = answer["error"]["code"].as_str().unwrap_or("");
        return Err(match (a.status, code) {
            (StatusCode::UNPROCESSABLE_ENTITY, _) => ApiError::invalid(
                "/code",
                answer["error"]["message"]
                    .as_str()
                    .unwrap_or("the other home refused the code")
                    .to_owned(),
            ),
            (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts") => {
                crate::api::too_many(answer["error"]["retry_after_s"].as_i64().unwrap_or(30))
            }
            (StatusCode::TOO_MANY_REQUESTS, _) => limit("the other home has as many links as it may".into()),
            (StatusCode::CONFLICT, _) => ApiError::conflict(
                answer["error"]["message"]
                    .as_str()
                    .unwrap_or("the other home refused")
                    .to_owned(),
            ),
            (StatusCode::NOT_FOUND, _) => {
                unreachable("there is no HomeSM of this version at that address".into())
            }
            (s, _) => unreachable(format!("it answered HTTP {}", s.as_u16())),
        });
    }
    let (Some(token), Some(remote), Some(other)) = (
        answer["token"].as_str(),
        answer["link"].as_str(),
        answer["home"]["id"].as_str(),
    ) else {
        return Err(unreachable("its answer cannot be read".into()));
    };
    let name: String = answer["home"]["name"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(crate::model::MAX_NAME)
        .collect();
    let now = now_ms();
    let address = addr.to_string();
    // A home linked again by the same person keeps its link (and the
    // devices shown from it), with the new token; the old one is cut there.
    let (link, old) = {
        let mut h = core.homes.lock();
        let existing = h
            .links
            .values()
            .find(|l| l.person == p.person && l.home == other)
            .map(|l| l.id.clone());
        match existing.and_then(|id| h.links.get_mut(&id)) {
            Some(l) => {
                let old = (l.address.clone(), l.token.clone(), l.remote.clone());
                l.address = address.clone();
                l.token = token.to_owned();
                l.remote = remote.to_owned();
                l.name = name.clone();
                l.state = LinkState::Online;
                l.detail = None;
                l.summary = None;
                let l = l.clone();
                h.close(&l.id);
                (l, Some(old))
            }
            None => {
                let l = Link {
                    id: homesm_base::ids::new("l_"),
                    person: p.person.clone(),
                    address: address.clone(),
                    name: name.clone(),
                    home: other.to_owned(),
                    remote: remote.to_owned(),
                    added: now,
                    last_reached: Some(now),
                    reached_written: Some(now),
                    token: token.to_owned(),
                    state: LinkState::Online,
                    detail: None,
                    summary: None,
                };
                h.links.insert(l.id.clone(), l.clone());
                (l, None)
            }
        }
    };
    let l2 = link.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO home_link (id, person, address, name, home, remote, added, last_reached)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![l2.id, l2.person, l2.address, l2.name, l2.home, l2.remote, l2.added, l2.last_reached],
                )
                .map_err(|e| e.to_string())?;
            dbs.secrets
                .execute(
                    "INSERT OR REPLACE INTO home_link (id, token) VALUES (?1, ?2)",
                    params![l2.id, l2.token],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    if let Some((addr, token, remote)) = old {
        tokio::spawn(cut_there(addr, token, remote));
    }
    tracing::info!("{} was linked for {}", link.name, p.person);
    module_follows(&core);
    module_links(&core);
    refresh(&core, &link.id, true).await;
    let l = own_link(&core, &p, &link.id)?;
    created(card(&l))
}

fn unreachable(detail: String) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "home_unreachable", detail)
}

/// Tells the other home to cut a link this home no longer holds.
async fn cut_there(address: String, token: String, remote: String) {
    let Ok(addr) = parse_address(&address) else { return };
    let req = client::Req::new(Method::DELETE, &format!("/api/v1/homes/granted/{remote}"))
        .token(&token)
        .limit(16 * 1024)
        .timeout(JOIN_WAIT);
    if let Err(e) = client::send(&addr, req).await {
        tracing::info!("the other home could not be told that a link ended: {e}");
    }
}

async fn home_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_session(&p)?;
    let l = own_link(&core, &p, &id)?;
    end_link(&core, &l).await?;
    no_content()
}

/// Ends a link here: its record and token, its connections, the devices
/// shown from it; the other home is told.
async fn end_link(core: &Arc<Core>, l: &Link) -> Result<(), ApiError> {
    {
        let mut h = core.homes.lock();
        h.links.remove(&l.id);
        h.gates.remove(&l.id);
        h.close(&l.id);
    }
    let id = l.id.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM home_link WHERE id = ?1", params![id])
                .map_err(|e| e.to_string())?;
            dbs.secrets
                .execute("DELETE FROM home_link WHERE id = ?1", params![id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    if !l.token.is_empty() {
        tokio::spawn(cut_there(l.address.clone(), l.token.clone(), l.remote.clone()));
    }
    forget_devices(core, &l.id);
    module_links(core);
    module_follows(core);
    Ok(())
}

/// A person was removed: their links end.
pub async fn person_removed(core: &Arc<Core>, person: &str) {
    let mine: Vec<Link> = {
        let mut h = core.homes.lock();
        h.on.remove(person);
        h.links.values().filter(|l| l.person == person).cloned().collect()
    };
    for l in mine {
        let _ = end_link(core, &l).await;
    }
}

/// The devices shown from a link go: the module is told by the next
/// [`module_links`]; the core forgets them at once.
fn forget_devices(core: &Arc<Core>, link: &str) {
    let prefix = format!("{link}.");
    let ids: Vec<String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE && d.module_device.starts_with(&prefix))
        .map(|d| d.id.clone())
        .collect();
    for id in ids {
        core.forget_device(&id);
    }
}

// ------------------------------------------------------------------ the module `homes`

/// The module `homes` connected: it is told the links there are.
pub fn module_running(core: &Arc<Core>, id: &str) {
    if id == MODULE {
        module_links(core);
    }
}

/// The links the module `homes` is to serve, with their tokens: each one's
/// id, address, token and home name. A link it knows that is not among
/// them it forgets, with its devices.
fn links_input(core: &Core) -> Json {
    let h = core.homes.lock();
    json!({
        "links": h.links.values().map(|l| json!({
            "id": l.id, "address": l.address, "token": l.token, "name": l.name,
        })).collect::<Vec<_>>()
    })
}

/// Tells the module `homes` the links there are, if it runs.
pub(crate) fn module_links(core: &Arc<Core>) {
    if !core.host.is_running(MODULE) {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        if let Err(e) = module_flow(&core, "links", links_input(&core)).await {
            tracing::warn!("the module {MODULE} could not be told its links: {}", e.message);
        }
    });
}

/// Runs one of the module's own set-up conversations, answered by the core:
/// `links` (the links there are) and `show` (a device of a linked home).
pub(crate) async fn module_flow(core: &Core, flow: &str, input: Json) -> Result<Json, ApiError> {
    use homesm_protocol::method;
    let step = core
        .host
        .setup_call(MODULE, method::SETUP_START, json!({ "flow": flow }))
        .await
        .map_err(ApiError::module)?;
    let flow_id = step["flow_id"].as_str().unwrap_or_default().to_owned();
    let done = core
        .host
        .setup_call(
            MODULE,
            method::SETUP_STEP,
            json!({ "flow_id": flow_id, "input": input }),
        )
        .await
        .map_err(ApiError::module)?;
    // The answer is `{flow_id, step}`; an error step says why in its title
    // ("Amy's home is not reachable"), and its text when it has one.
    let step = &done["step"];
    if step["kind"] == "error" {
        return Err(ApiError::invalid(
            "/device",
            step["text"]
                .as_str()
                .or(step["title"].as_str())
                .unwrap_or("the module refused it")
                .to_owned(),
        ));
    }
    Ok(done)
}

/// Whether a linked home can be reached now, and its name: its network in
/// the module `homes` is running. Called by rules while they hold the
/// model's lock; takes the module host's and this one's, never the model's.
pub fn reachable(core: &Core, link: &str) -> Option<(bool, String)> {
    let name = core.homes.lock().links.get(link).map(|l| l.name.clone());
    let net = lock(&core.host.mods).get(MODULE).and_then(|m| {
        let running = m.state == "running" || m.state == "degraded";
        m.networks.iter().find(|n| n.id == link).map(|n| {
            (
                running && n.state == homesm_protocol::NetworkState::Running,
                n.title.clone(),
            )
        })
    });
    match (net, name) {
        (Some((up, title)), name) => Some((up, name.or(title).unwrap_or_else(|| link.to_owned()))),
        (None, Some(name)) => Some((false, name)),
        (None, None) => Some((false, link.to_owned())),
    }
}

/// The module `homes` runs while this home holds a link, and only then:
/// started with the first link (and at start, when there are links), stopped
/// with the last. A home without links has no process, connection or timer
/// of it. Not in safe mode.
pub fn module_follows(core: &Arc<Core>) {
    let want = !core.homes.lock().links.is_empty() && !core.is_safe_mode();
    let change = {
        let mut mods = lock(&core.host.mods);
        match mods.get_mut(MODULE) {
            Some(m) if m.enabled != want => {
                m.enabled = want;
                true
            }
            _ => false,
        }
    };
    if !change {
        return;
    }
    if want {
        crate::host::Host::start(core, MODULE);
    } else {
        let core = core.clone();
        tokio::spawn(async move { crate::host::Host::stop(&core, MODULE).await });
    }
    if let Some(j) = core.host.json(core, MODULE) {
        core.bus.send(crate::events::Topic::Modules, json!([j]));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShowDevice {
    device: String,
}

/// The device of the module `homes` that shows `remote` of a link.
fn shown(core: &Core, link: &str, remote: &str) -> Option<Json> {
    let m = lock(&core.model);
    let id = m
        .by_module
        .get(&(MODULE.to_owned(), format!("{link}.{remote}")))?;
    m.devices.get(id).map(crate::model::DeviceRec::json)
}

async fn home_device_add(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ShowDevice>,
) -> R {
    need_multihome(&core, &p)?;
    if p.rights.home < Right::Configure {
        return Err(ApiError::forbidden(
            "adding a device needs the right to configure the home",
        ));
    }
    if !b.device.starts_with("d_")
        || b.device.len() > 64
        || !b
            .device
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    {
        return Err(ApiError::invalid("/device", "not a device's id"));
    }
    let l = own_link(&core, &p, &id)?;
    if let Some(d) = shown(&core, &l.id, &b.device) {
        return created(d);
    }
    let prefix = format!("{}.", l.id);
    let count = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE && d.module_device.starts_with(&prefix))
        .count();
    if count >= MAX_DEVICES {
        return Err(limit(format!("at most {MAX_DEVICES} devices of one home")));
    }
    // The device shown is a device of this home.
    lock(&core.adding).hint(MODULE, &format!("{}.{}", l.id, b.device), &p.home);
    // The module runs while there are links; it may still be starting.
    module_follows(&core);
    let wait_running = async {
        let mut changes = core.bus.subscribe();
        while !core.host.is_running(MODULE) {
            let _ = changes.recv().await;
        }
    };
    tokio::time::timeout(SHOW_WAIT, wait_running).await.map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            "the module homes did not start",
        )
    })?;
    let mut changes = core.bus.subscribe();
    module_flow(
        &core,
        "show",
        json!({ "link": l.id, "address": l.address, "token": l.token, "name": l.name, "device": b.device }),
    )
    .await?;
    let found = async {
        loop {
            if let Some(d) = shown(&core, &l.id, &b.device) {
                return d;
            }
            let _ = changes.recv().await;
        }
    };
    let d = tokio::time::timeout(SHOW_WAIT, found).await.map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            "the device did not arrive in time",
        )
    })?;
    created(d)
}
