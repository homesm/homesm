//! Codes, access tokens and refresh tokens (docs/contracts/mcp.md, "Codes
//! and tokens").
//!
//! A connection made from away is a token of kind `ai_assistant`, as one made
//! in Settings is, with a row of its own in `oauth_grant`. Its token's hash is
//! the hash of its access token, one at a time, and its token's `expires` is
//! when its refresh token ends. What is kept of its secrets are hashes: of
//! the access token, of the refresh token, and of the part every refresh
//! token of the connection carries (its family), by which one that was
//! replaced is known for what it is, whatever its age.
//!
//! A refresh token: the home's name at Remote Link and a dot when it has one,
//! `g.` when the connection was made for the listing's address at the
//! connector gateway, the connection's id, the family, and a secret.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::access::hash_secret;
use crate::api::ApiError;
use crate::core::{Core, TokenRec, lock};
use crate::model::{Right, Rights};

use super::super::{KIND, MAX_CONNECTIONS};
use super::{
    ACCESS_MS, AGAIN_MS, CODE_MS, CODES_PER_PERSON, GATEWAY_MARK, MAX_CODES, REFRESH_MS, at_remote_link,
    normal, through_gateway,
};

/// The characters of a connection's id (`t_` and ten more), of a family and
/// of a secret.
const ID_LEN: usize = 12;
const FAMILY_LEN: usize = 22;
const SECRET_LEN: usize = 43;

/// Why the token endpoint refuses, as OAuth names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub error: &'static str,
    pub description: String,
}

impl Refusal {
    pub fn new(error: &'static str, description: impl Into<String>) -> Refusal {
        Refusal {
            error,
            description: description.into(),
        }
    }

    /// What the home could not do just now, though the request was right:
    /// the client tries again with what it has.
    pub fn not_now(description: impl Into<String>) -> Refusal {
        Refusal::new("temporarily_unavailable", description)
    }

    /// The status it is answered with: 400, or 503 for [`Refusal::not_now`].
    pub fn status(&self) -> StatusCode {
        if self.error == "temporarily_unavailable" {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::BAD_REQUEST
        }
    }
}

/// A code waiting to be exchanged: what the person allowed, and to whom.
#[derive(Debug, Clone)]
pub struct Code {
    pub person: String,
    pub home: String,
    /// `See` or `Control`.
    pub level: Right,
    pub client: String,
    pub client_name: String,
    /// The host that vouches for the client, as the page showed it.
    pub client_host: String,
    /// The request's redirect address, exactly.
    pub redirect: String,
    pub challenge: String,
    pub resource: String,
    pub made: i64,
}

/// A connection made from away, beside its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The token's id (`t_…`).
    pub token: String,
    pub client: String,
    pub client_host: String,
    pub resource: String,
    /// The hash of the refresh token that serves now.
    pub refresh: String,
    /// The hash of the part every refresh token of the connection carries.
    pub family: String,
    /// When the access token ends.
    pub access_until: i64,
    pub made: i64,
    /// When it was last renewed.
    pub used: i64,
}

/// What the token endpoint answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// When the access token ends.
    pub until: i64,
    pub level: Right,
}

impl Tokens {
    pub fn json(&self) -> Json {
        json!({
            "access_token": self.access,
            "token_type": "Bearer",
            "expires_in": ((self.until - now_ms() + 999) / 1000).clamp(1, ACCESS_MS / 1000),
            "refresh_token": self.refresh,
            "scope": scope_of(self.level),
        })
    }
}

/// The tokens a refresh answered, kept for [`AGAIN_MS`] in memory only, with
/// the hash of the refresh token they replaced.
#[derive(Debug, Clone)]
pub struct Again {
    replaced: String,
    tokens: Tokens,
    until: i64,
    /// Whether the activity log already says that they were answered again.
    said: bool,
}

/// A code that was taken to be exchanged. It is noted in the lock in which
/// the code is taken, so that a second request with the code, however soon,
/// finds it used.
#[derive(Debug, Clone)]
pub struct Used {
    /// The connection made with it, once there is one.
    token: Option<String>,
    /// Whether the code came a second time.
    again: bool,
    /// When the code would have ended.
    until: i64,
}

/// Notes a code as used, within [`MAX_CODES`]: the one that ends first goes.
fn note_used(used: &mut HashMap<String, Used>, hash: String, u: Used) {
    if used.len() >= MAX_CODES
        && !used.contains_key(&hash)
        && let Some(first) = used.iter().min_by_key(|(_, u)| u.until).map(|(k, _)| k.clone())
    {
        used.remove(&first);
    }
    used.insert(hash, u);
}

/// The scope a level is granted as.
pub fn scope_of(level: Right) -> &'static str {
    if level >= Right::Control {
        "see control"
    } else {
        "see"
    }
}

fn level_of(t: &TokenRec) -> Right {
    if t.rights.home >= Right::Control {
        Right::Control
    } else {
        Right::See
    }
}

/// The home's name at Remote Link and a dot, in front of every code and token;
/// nothing for a home that has no name.
fn name_in_front(core: &Core) -> String {
    at_remote_link(core)
        .map(|c| format!("{}.", c.name))
        .unwrap_or_default()
}

/// What stands in front of the access tokens and refresh tokens of a
/// connection made for `resource`: the home's name and a dot, and `g.` after
/// it when the resource is the listing's address at the connector gateway
/// (docs/contracts/mcp.md, "Through the connector gateway").
fn token_front(core: &Core, resource: &str) -> String {
    let name = name_in_front(core);
    if through_gateway(core, resource) {
        format!("{name}{GATEWAY_MARK}.")
    } else {
        name
    }
}

/// The connection's id and family of a refresh token, if it is written as
/// one.
fn parse_refresh(token: &str) -> Option<(&str, &str)> {
    let rest = token.rsplit_once('.').map_or(token, |(_, r)| r);
    if rest.len() != ID_LEN + FAMILY_LEN + SECRET_LEN || !rest.is_ascii() || !rest.starts_with("t_") {
        return None;
    }
    Some((&rest[..ID_LEN], &rest[ID_LEN..ID_LEN + FAMILY_LEN]))
}

/// Base 64 for addresses, without padding (RFC 4648, 5).
fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(char::from(ABC[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// The `S256` challenge of a verifier (RFC 7636, 4.2).
pub fn challenge_of(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// Whether a text is written as a verifier or a challenge of PKCE: 43 to 128
/// of the letters, digits and `-._~`.
pub fn pkce_text(s: &str) -> bool {
    (43..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

pub(super) fn read(home: &Connection) -> Result<Vec<Grant>, String> {
    let mut st = home
        .prepare(
            "SELECT token, client, client_host, resource, refresh, family, access_until, made, used FROM oauth_grant",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok(Grant {
                token: r.get(0)?,
                client: r.get(1)?,
                client_host: r.get(2)?,
                resource: r.get(3)?,
                refresh: r.get(4)?,
                family: r.get(5)?,
                access_until: r.get(6)?,
                made: r.get(7)?,
                used: r.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

fn person_cause(person: &str) -> Cause {
    Cause {
        by: CauseBy::Person,
        id: Some(person.to_owned()),
        parent: None,
    }
}

/// The connections for AI assistants a person has now.
pub fn connections_of(core: &Core, person: &str) -> usize {
    lock(&core.tokens)
        .values()
        .filter(|t| t.person == person && t.kind == KIND)
        .count()
}

/// Drops the connections made from away whose refresh token ended, and what
/// is kept of connections that were withdrawn elsewhere.
pub async fn prune(core: &Arc<Core>, now: i64) {
    let ended = |t: &TokenRec| t.kind == KIND && t.expires.is_some_and(|e| e < now);
    let (gone, alive): (Vec<String>, HashSet<String>) = {
        let mut tokens = lock(&core.tokens);
        let gone = tokens
            .values()
            .filter(|t| ended(t))
            .map(|t| t.id.clone())
            .collect();
        tokens.retain(|_, t| !ended(t));
        let alive = tokens
            .values()
            .filter(|t| t.kind == KIND)
            .map(|t| t.id.clone())
            .collect();
        (gone, alive)
    };
    {
        let mut st = lock(&core.mcp.oauth.st);
        st.grants.retain(|id, _| alive.contains(id));
        st.again.retain(|id, a| alive.contains(id) && now < a.until);
    }
    if gone.is_empty() {
        return;
    }
    let written = core
        .db
        .call(move |dbs| {
            for id in gone {
                dbs.home
                    .execute("DELETE FROM token WHERE id = ?1", params![id])
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await;
    if let Err(e) = written {
        tracing::warn!("an ended connection of an AI assistant could not be removed: {e}");
    }
}

/// Ends a connection for an AI assistant: its token, and what is kept beside
/// it. `why` is said in the activity log when the home ended it by itself.
/// Answers the token it was, if it was one.
pub async fn end(core: &Arc<Core>, id: &str, why: Option<&str>) -> Option<TokenRec> {
    let rec = {
        let mut tokens = lock(&core.tokens);
        let key = tokens
            .iter()
            .find(|(_, t)| t.id == id && t.kind == KIND)
            .map(|(k, _)| k.clone());
        key.and_then(|k| tokens.remove(&k))
    };
    {
        let mut st = lock(&core.mcp.oauth.st);
        st.grants.remove(id);
        st.again.remove(id);
    }
    let rec = rec?;
    core.access_changed();
    let id2 = id.to_owned();
    let written = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM token WHERE id = ?1", params![id2])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await;
    if let Err(e) = written {
        tracing::warn!("an ended connection of an AI assistant could not be removed: {e}");
    }
    if let Some(why) = why {
        core.activity_in(
            rec.home.as_deref().unwrap_or(crate::model::FIRST_HOME),
            "person",
            None,
            None,
            None,
            None,
            None,
            Some("failed"),
            Some(&person_cause(&rec.person)),
            Some(format!("the AI assistant “{}” was disconnected: {why}", rec.name)),
        );
    }
    Some(rec)
}

/// Makes a code for what a person allowed on the page; answers it. At most
/// [`CODES_PER_PERSON`] wait for one person; of [`MAX_CODES`] in all the
/// oldest goes.
pub fn new_code(core: &Core, code: Code) -> Result<String, ApiError> {
    let now = code.made;
    let secret = format!("{}{}", name_in_front(core), homesm_base::ids::secret(SECRET_LEN));
    let mut st = lock(&core.mcp.oauth.st);
    st.codes.retain(|_, c| now - c.made < CODE_MS);
    st.used.retain(|_, u| now < u.until);
    if st.codes.values().filter(|c| c.person == code.person).count() >= CODES_PER_PERSON {
        let mut e = ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "5 codes of yours wait to be used already; each lasts a minute",
        );
        e.retry_after_s = Some(CODE_MS / 1000);
        return Err(e);
    }
    if st.codes.len() >= MAX_CODES
        && let Some(oldest) = st
            .codes
            .iter()
            .min_by_key(|(_, c)| c.made)
            .map(|(k, _)| k.clone())
    {
        st.codes.remove(&oldest);
    }
    st.codes.insert(hash_secret(&secret), code);
    Ok(secret)
}

/// `grant_type=authorization_code`: a code, with the verifier of its
/// challenge, exchanged for a connection's first tokens.
pub async fn exchange(core: &Arc<Core>, f: &HashMap<String, String>) -> Result<Tokens, Refusal> {
    let now = now_ms();
    let (Some(code), Some(client), Some(verifier)) =
        (f.get("code"), f.get("client_id"), f.get("code_verifier"))
    else {
        return Err(Refusal::new(
            "invalid_request",
            "code, client_id and code_verifier are needed",
        ));
    };
    let hash = hash_secret(code);
    // A code is used once: it goes whatever comes of this request, and is
    // noted as used in the same lock. A request that finds it used says so
    // there, for the request that took it and has not made its connection
    // yet.
    let taken = {
        let mut st = lock(&core.mcp.oauth.st);
        match st.codes.remove(&hash) {
            Some(c) => {
                let u = Used {
                    token: None,
                    again: false,
                    until: c.made + CODE_MS,
                };
                note_used(&mut st.used, hash.clone(), u);
                Ok(c)
            }
            None => Err(st.used.get_mut(&hash).filter(|u| now < u.until).map(|u| {
                u.again = true;
                u.token.clone()
            })),
        }
    };
    let c = match taken {
        Ok(c) => c,
        Err(Some(Some(token))) => {
            end(core, &token, Some("its code came a second time")).await;
            return Err(Refusal::new(
                "invalid_grant",
                "the code was used already: the connection made with it is ended",
            ));
        }
        Err(Some(None)) => {
            return Err(Refusal::new(
                "invalid_grant",
                "the code was used already: a code is used once",
            ));
        }
        Err(None) => {
            return Err(Refusal::new(
                "invalid_grant",
                "no such code, or it has ended: a code lasts 60 seconds and is used once",
            ));
        }
    };
    if now - c.made >= CODE_MS {
        return Err(Refusal::new(
            "invalid_grant",
            "the code has ended: a code lasts 60 seconds",
        ));
    }
    if *client != c.client {
        return Err(Refusal::new(
            "invalid_grant",
            "the code was made for another client",
        ));
    }
    if f.get("redirect_uri").is_some_and(|r| *r != c.redirect) {
        return Err(Refusal::new(
            "invalid_grant",
            "redirect_uri is not the one the code was made with",
        ));
    }
    if f.get("resource")
        .is_some_and(|r| normal(r).as_deref() != Some(c.resource.as_str()))
    {
        return Err(Refusal::new(
            "invalid_target",
            "resource is not the one the code was made for",
        ));
    }
    if !pkce_text(verifier) || challenge_of(verifier) != c.challenge {
        return Err(Refusal::new(
            "invalid_grant",
            "code_verifier does not fit the code's challenge",
        ));
    }
    if !lock(&core.model).people.contains_key(&c.person) {
        return Err(Refusal::new(
            "invalid_grant",
            "the person who allowed it is no longer of this home",
        ));
    }
    prune(core, now).await;
    if connections_of(core, &c.person) >= MAX_CONNECTIONS {
        return Err(Refusal::new(
            "invalid_grant",
            "the person has 10 connections for AI assistants already",
        ));
    }
    let front = token_front(core, &c.resource);
    let id = homesm_base::ids::new("t_");
    let family = homesm_base::ids::secret(FAMILY_LEN);
    let tokens = Tokens {
        access: format!("{front}{}", homesm_base::ids::secret(SECRET_LEN)),
        refresh: format!("{front}{id}{family}{}", homesm_base::ids::secret(SECRET_LEN)),
        until: now + ACCESS_MS,
        level: c.level,
    };
    let rec = TokenRec {
        id: id.clone(),
        person: c.person.clone(),
        kind: KIND.into(),
        name: c.client_name.clone(),
        hash: hash_secret(&tokens.access),
        rights: Rights {
            home: c.level,
            ..Rights::default()
        },
        read_all: false,
        created: now,
        last_used: None,
        expires: Some(now + REFRESH_MS),
        home: Some(c.home.clone()),
        pq: None,
    };
    let grant = Grant {
        token: id.clone(),
        client: c.client.clone(),
        client_host: c.client_host.clone(),
        resource: c.resource.clone(),
        refresh: hash_secret(&tokens.refresh),
        family: hash_secret(&family),
        access_until: tokens.until,
        made: now,
        used: now,
    };
    let (t, g) = (rec.clone(), grant.clone());
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.transaction().map_err(e)?;
            tx.execute(
                "INSERT INTO token (id, person, kind, name, hash, rights, read_all, created, last_used, expires, home)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, NULL, ?8, ?9)",
                params![
                    t.id,
                    t.person,
                    t.kind,
                    t.name,
                    t.hash,
                    serde_json::to_string(&t.rights).unwrap_or_default(),
                    t.created,
                    t.expires,
                    t.home
                ],
            )
            .map_err(e)?;
            tx.execute(
                "INSERT INTO oauth_grant (token, client, client_host, resource, refresh, family, access_until, made, used)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    g.token,
                    g.client,
                    g.client_host,
                    g.resource,
                    g.refresh,
                    g.family,
                    g.access_until,
                    g.made,
                    g.used
                ],
            )
            .map_err(e)?;
            tx.commit().map_err(e)
        })
        .await
        .map_err(|e| {
            tracing::warn!("a connection of an AI assistant could not be written: {e}");
            Refusal::new("invalid_grant", "the connection could not be kept: try again")
        })?;
    let came_again = {
        let mut st = lock(&core.mcp.oauth.st);
        st.grants.insert(id.clone(), grant);
        match st.used.get_mut(&hash) {
            Some(u) => {
                u.token = Some(id.clone());
                u.again
            }
            None => {
                let u = Used {
                    token: Some(id.clone()),
                    again: false,
                    until: c.made + CODE_MS,
                };
                note_used(&mut st.used, hash, u);
                false
            }
        }
    };
    lock(&core.tokens).insert(rec.hash.clone(), rec);
    core.activity_in(
        &c.home,
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&person_cause(&c.person)),
        Some(format!(
            "connected the AI assistant “{}” ({}) from away, to {}",
            c.client_name,
            c.client_host,
            if c.level >= Right::Control {
                "view and control"
            } else {
                "view only"
            }
        )),
    );
    // The code came a second time while this request was making the
    // connection: it ends as it would have a moment later.
    if came_again {
        end(core, &id, Some("its code came a second time")).await;
        return Err(Refusal::new(
            "invalid_grant",
            "the code came a second time: the connection made with it is ended",
        ));
    }
    Ok(tokens)
}

/// A connection as it was before a renewal: what is kept beside its token,
/// and the token's hash and end.
struct Before {
    grant: Grant,
    hash: String,
    expires: Option<i64>,
}

/// Undoes a renewal that could not be written, so that memory says what
/// `home.db` says: the refresh token the client has serves again, and the
/// access token before it. Only what this renewal changed is put back: a
/// connection that ended or was renewed meanwhile stays as it is.
fn put_back(core: &Core, renewed: &Grant, before: Before) {
    let mut st = lock(&core.mcp.oauth.st);
    if st
        .grants
        .get(&renewed.token)
        .is_none_or(|g| g.refresh != renewed.refresh)
    {
        return;
    }
    st.again.remove(&renewed.token);
    st.grants.insert(renewed.token.clone(), before.grant);
    let mut all = lock(&core.tokens);
    let key = all
        .iter()
        .find(|(_, t)| t.id == renewed.token)
        .map(|(k, _)| k.clone());
    if let Some(mut t) = key.and_then(|k| all.remove(&k)) {
        t.hash = before.hash;
        t.expires = before.expires;
        all.insert(t.hash.clone(), t);
    }
}

/// What a refresh request comes to.
enum Renewal {
    /// New tokens, the connection as it is kept from now on, and as it was.
    New(Tokens, Grant, Box<Before>),
    /// The answer of a moment ago, again; whether it is the first time.
    Again(Tokens, bool),
    /// A refresh token of the connection that was replaced.
    Replaced,
    /// Nothing the home knows.
    Unknown,
    Refused(Refusal),
}

/// `grant_type=refresh_token`: new tokens for a connection, its refresh
/// token replaced.
pub async fn refresh(core: &Arc<Core>, f: &HashMap<String, String>) -> Result<Tokens, Refusal> {
    let now = now_ms();
    let Some(presented) = f.get("refresh_token") else {
        return Err(Refusal::new("invalid_request", "refresh_token is needed"));
    };
    let unknown = || Refusal::new("invalid_grant", "the refresh token does not serve: connect again");
    let Some((id, family)) = parse_refresh(presented) else {
        return Err(unknown());
    };
    let hash = hash_secret(presented);
    // The connection's token, as the core has it now: withdrawn, there is none.
    let rec = lock(&core.tokens)
        .values()
        .find(|t| t.id == id && t.kind == KIND)
        .cloned();
    let Some(rec) = rec else {
        lock(&core.mcp.oauth.st).grants.remove(id);
        return Err(unknown());
    };
    if rec.expires.is_some_and(|e| e < now) {
        end(core, id, None).await;
        return Err(unknown());
    }
    let level = level_of(&rec);
    let name = name_in_front(core);
    let renewal = {
        let mut st = lock(&core.mcp.oauth.st);
        st.again.retain(|_, a| now < a.until);
        match st.grants.get(id).cloned() {
            None => Renewal::Unknown,
            Some(g) => {
                let front = if through_gateway(core, &g.resource) {
                    format!("{name}{GATEWAY_MARK}.")
                } else {
                    name
                };
                if f.get("client_id").is_some_and(|c| *c != g.client) {
                    Renewal::Refused(Refusal::new(
                        "invalid_grant",
                        "the refresh token was made for another client",
                    ))
                } else if f
                    .get("resource")
                    .is_some_and(|r| normal(r).as_deref() != Some(g.resource.as_str()))
                {
                    Renewal::Refused(Refusal::new(
                        "invalid_target",
                        "resource is not the one the connection was made for",
                    ))
                } else if f.get("scope").is_some_and(|s| {
                    s.split_whitespace()
                        .any(|v| v == "control" && level < Right::Control)
                }) {
                    Renewal::Refused(Refusal::new(
                        "invalid_scope",
                        "the connection may only view: control was not allowed",
                    ))
                } else if g.refresh == hash {
                    let tokens = Tokens {
                        access: format!("{front}{}", homesm_base::ids::secret(SECRET_LEN)),
                        refresh: format!("{front}{id}{family}{}", homesm_base::ids::secret(SECRET_LEN)),
                        until: now + ACCESS_MS,
                        level,
                    };
                    let renewed = Grant {
                        refresh: hash_secret(&tokens.refresh),
                        access_until: tokens.until,
                        used: now,
                        ..g.clone()
                    };
                    st.grants.insert(id.to_owned(), renewed.clone());
                    st.again.insert(
                        id.to_owned(),
                        Again {
                            replaced: hash.clone(),
                            tokens: tokens.clone(),
                            until: now + AGAIN_MS,
                            said: false,
                        },
                    );
                    // The core's token follows: the new access token's
                    // hash, and 30 days from now.
                    let mut before = Before {
                        grant: g,
                        hash: rec.hash.clone(),
                        expires: rec.expires,
                    };
                    let mut all = lock(&core.tokens);
                    let key = all.iter().find(|(_, t)| t.id == id).map(|(k, _)| k.clone());
                    if let Some(mut t) = key.and_then(|k| all.remove(&k)) {
                        before.hash = std::mem::replace(&mut t.hash, hash_secret(&tokens.access));
                        before.expires = t.expires.replace(now + REFRESH_MS);
                        all.insert(t.hash.clone(), t);
                    }
                    Renewal::New(tokens, renewed, Box::new(before))
                } else if let Some(a) = st.again.get_mut(id).filter(|a| a.replaced == hash) {
                    let first = !std::mem::replace(&mut a.said, true);
                    Renewal::Again(a.tokens.clone(), first)
                } else if g.family == hash_secret(family) {
                    Renewal::Replaced
                } else {
                    Renewal::Unknown
                }
            }
        }
    };
    match renewal {
        Renewal::New(tokens, renewed, before) => {
            let access = hash_secret(&tokens.access);
            let g = renewed.clone();
            let written = core
                .db
                .call(move |dbs| {
                    let e = |e: rusqlite::Error| e.to_string();
                    let tx = dbs.home.transaction().map_err(e)?;
                    tx.execute(
                        "UPDATE token SET hash = ?1, expires = ?2 WHERE id = ?3",
                        params![access, now + REFRESH_MS, g.token],
                    )
                    .map_err(e)?;
                    tx.execute(
                        "UPDATE oauth_grant SET refresh = ?1, access_until = ?2, used = ?3 WHERE token = ?4",
                        params![g.refresh, g.access_until, g.used, g.token],
                    )
                    .map_err(e)?;
                    tx.commit().map_err(e)
                })
                .await;
            // Not written, the renewal did not happen: after a restart the
            // token the client holds now would be read as a replaced one.
            if let Err(e) = written {
                tracing::warn!("a renewed connection of an AI assistant could not be written: {e}");
                put_back(core, &renewed, *before);
                return Err(Refusal::not_now(
                    "the new tokens could not be kept: try again with the same refresh token",
                ));
            }
            Ok(tokens)
        }
        Renewal::Again(tokens, first) => {
            // The client asking twice and a copy of the token riding along
            // look the same here: the person is told, once for each renewal.
            if first {
                core.activity_in(
                    rec.home.as_deref().unwrap_or(crate::model::FIRST_HOME),
                    "person",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("confirmed"),
                    Some(&person_cause(&rec.person)),
                    Some(format!(
                        "the AI assistant “{}” renewed its connection twice within {} seconds and was answered the same tokens",
                        rec.name,
                        AGAIN_MS / 1000
                    )),
                );
            }
            Ok(tokens)
        }
        Renewal::Replaced => {
            end(
                core,
                id,
                Some("a refresh token that had been replaced came again"),
            )
            .await;
            Err(Refusal::new(
                "invalid_grant",
                "the refresh token was replaced by a newer one: the connection is ended",
            ))
        }
        Renewal::Unknown => Err(unknown()),
        Renewal::Refused(r) => Err(r),
    }
}

/// `POST /oauth/revoke`: the connection of an access token or a refresh
/// token made from away ends. Anything else changes nothing.
pub async fn revoke(core: &Arc<Core>, token: &str) {
    let hash = hash_secret(token);
    let by_access = lock(&core.tokens)
        .get(&hash)
        .filter(|t| t.kind == KIND)
        .map(|t| t.id.clone());
    let id = match by_access {
        Some(id) => core.mcp.oauth.access_until(&id).map(|_| id),
        None => parse_refresh(token).and_then(|(id, family)| {
            lock(&core.mcp.oauth.st)
                .grants
                .get(id)
                .filter(|g| g.refresh == hash || g.family == hash_secret(family))
                .map(|g| g.token.clone())
        }),
    };
    if let Some(id) = id
        && let Some(rec) = end(core, &id, None).await
    {
        core.activity_in(
            rec.home.as_deref().unwrap_or(crate::model::FIRST_HOME),
            "person",
            None,
            None,
            None,
            None,
            None,
            Some("confirmed"),
            Some(&person_cause(&rec.person)),
            Some(format!("the AI assistant “{}” disconnected", rec.name)),
        );
    }
}
