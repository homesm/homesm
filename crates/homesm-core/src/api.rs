//! The API (`contracts/api/openapi.yaml`, docs/contracts/api.md).

use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{
    ConnectInfo, FromRequest, FromRequestParts, OptionalFromRequest, Path, Query, Request, State,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json as AxJson, Router};
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{format_rfc3339, now_ms, parse_duration, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use homesm_protocol::method;
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::access::{self, Refusal, SESSION_IDLE_MS};
use crate::commands::{self, Who};
use crate::core::{Core, TokenRec, lock};
use crate::events::Topic;
use crate::history;
use crate::model::{DeviceRec, FIRST_HOME, Model, PartOverride, Person, Place, Right, Rights};
use crate::region::Region;

pub type St = State<Arc<Core>>;
pub type R = Result<Response, ApiError>;

pub const COOKIE: &str = "homesm_session";

// ------------------------------------------------------------------ errors

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub field: Option<String>,
    pub retry_after_s: Option<i64>,
    pub problems: Option<Box<Json>>,
    /// With `outside_hours`: when the person's rights apply next.
    pub opens: Option<i64>,
    /// With `limit_reached`: the limit, by its name.
    pub limit: Option<Limit>,
    /// The objects some errors carry ([`More`]), in one box, so that an
    /// error stays small.
    pub more: Option<Box<More>>,
}

/// The objects an error carries besides its code and message.
#[derive(Debug, Default)]
pub struct More {
    /// With `item_refused`: the code of the first problem HomeSM's own
    /// check found in a description of the item, the item's file it is in,
    /// and for a value the rule of how a value is written refuses its line,
    /// field and sentence (`Error.refusal`), as the object the API answers.
    pub refusal: Option<Json>,
    /// With `conflict` on an edit of a message of chat whose words changed
    /// meanwhile: the message as it is now (`Error.current`).
    pub current: Option<Json>,
}

/// A limit whose name an error says (`Error.limit`): one byte, so that an
/// error stays small.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// A flat's devices.
    Devices,
    /// A flat's values.
    Values,
    /// Event connections.
    Connections,
    /// A network's queue of commands in a building.
    NetworkCommands,
    /// A home's groups of people.
    Groups,
    /// A home's menu presets.
    MenuPresets,
    /// A home's wall panels.
    Panels,
    /// A demo's requests, all visitors' together and each address's
    /// (demo.rs).
    DemoRequests,
    /// Reading the marketplace catalogue again (marketplace.rs).
    CatalogueReads,
    /// The items installed from the marketplace (marketplace.rs).
    InstalledItems,
    /// The runs of rules left out by hand: 20 a rule, 200 a home
    /// (automation/next.rs).
    Skips,
    /// A home's chat conversations: 200, 50 in a flat (chat/conversations.rs).
    ChatConversations,
    /// The people of a chat conversation: 100.
    ChatMembers,
    /// A person's or the installation's pace in chat (chat/pace.rs).
    ChatPace,
    /// The different reactions on a message of chat: 12 (chat/change.rs).
    ChatReactions,
    /// The pins of a chat conversation: 5 (chat/change.rs).
    ChatPins,
    /// Chat's pictures: 2 uploads at once in the installation, 5 unused
    /// for a person (chat/pictures.rs).
    ChatUploads,
    /// Chat's searches: one at a time in the installation (chat/search.rs).
    ChatSearch,
    /// Chat's saved files: one at a time in the installation (chat/save.rs).
    ChatExport,
    /// Show a grown-up of a power hunt: once an hour a mission
    /// (energy/hunt.rs).
    HuntShow,
    /// Phones with the app paired: 10 a person, 100 a home, 16 pairings
    /// at once (app_link.rs).
    Phones,
    /// Cameras asked for a still at once: 16 (stills.rs).
    CameraStills,
    /// A home's pictures for its screens: 60 (screen_pictures.rs).
    ScreenPictures,
    /// The photos a home's wall panels show: 50 (panel_photos.rs).
    PanelPhotos,
    /// The cards people made that an installation keeps: 100 (cards.rs).
    Cards,
    /// The pages made by others that an installation keeps: 100
    /// (shared_pages.rs).
    SharedPages,
}

impl Limit {
    pub fn as_str(self) -> &'static str {
        match self {
            Limit::Devices => "devices",
            Limit::Values => "values",
            Limit::Connections => "connections",
            Limit::NetworkCommands => "network_commands",
            Limit::Groups => "groups",
            Limit::MenuPresets => "menu_presets",
            Limit::Panels => "panels",
            Limit::DemoRequests => "demo_requests",
            Limit::CatalogueReads => "catalogue_reads",
            Limit::InstalledItems => "installed_items",
            Limit::Skips => "skips",
            Limit::ChatConversations => "chat_conversations",
            Limit::ChatMembers => "chat_members",
            Limit::ChatPace => "chat_pace",
            Limit::ChatReactions => "chat_reactions",
            Limit::ChatPins => "chat_pins",
            Limit::ChatUploads => "chat_uploads",
            Limit::ChatSearch => "chat_search",
            Limit::ChatExport => "chat_export",
            Limit::HuntShow => "hunt_show",
            Limit::Phones => "phones",
            Limit::CameraStills => "camera_stills",
            Limit::ScreenPictures => "screen_pictures",
            Limit::PanelPhotos => "panel_photos",
            Limit::Cards => "cards",
            Limit::SharedPages => "pages",
        }
    }
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            code,
            message: message.into(),
            field: None,
            retry_after_s: None,
            problems: None,
            opens: None,
            limit: None,
            more: None,
        }
    }
    /// The objects the error carries, to add one.
    pub fn more(&mut self) -> &mut More {
        self.more.get_or_insert_with(Default::default)
    }
    /// A limit that refuses what is new, by its name.
    pub fn limit_reached(limit: Limit, msg: impl Into<String>) -> ApiError {
        let mut e = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg);
        e.limit = Some(limit);
        e
    }
    /// A person who may not use the home now, and why.
    pub fn refused(r: Refusal) -> ApiError {
        match r {
            Refusal::OutsideHours { opens } => {
                let mut e = ApiError::new(
                    StatusCode::FORBIDDEN,
                    "outside_hours",
                    "your rights do not apply at this time",
                );
                e.opens = opens;
                e
            }
            Refusal::HomeNetworkOnly => ApiError::new(
                StatusCode::FORBIDDEN,
                "home_network_only",
                "you may use this home only from its own network",
            ),
        }
    }
    /// Chat is off in the request's home, or this is a demo.
    pub fn chat_off() -> ApiError {
        ApiError::new(StatusCode::CONFLICT, "chat_off", "chat is off in this home")
    }
    /// A conversation the asker is not in, whether it exists or not.
    pub fn not_member() -> ApiError {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_member",
            "no such conversation of yours",
        )
    }
    /// All of the installation's chat takes its share of the disk.
    pub fn storage_low() -> ApiError {
        ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "storage_low",
            "chat has no more room on the disk",
        )
    }
    pub fn not_found(what: &str) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", format!("no such {what}"))
    }
    pub fn forbidden(msg: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::FORBIDDEN, "forbidden", msg)
    }
    pub fn unauthorized() -> ApiError {
        ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first")
    }
    pub fn bad_request(msg: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", msg)
    }
    /// A request's body that could not be read: `408 body_stopped` when it
    /// stopped arriving (serving.rs), never taken for a request that was not
    /// understood; `400 bad_request` with `msg` for any other failure.
    pub fn body(e: &(dyn std::error::Error + 'static), msg: impl Into<String>) -> ApiError {
        match crate::serving::stopped(e) {
            Some(s) => ApiError::new(StatusCode::REQUEST_TIMEOUT, "body_stopped", s.to_string()),
            None => ApiError::bad_request(msg),
        }
    }
    pub fn conflict(msg: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::CONFLICT, "conflict", msg)
    }
    pub fn unsupported(msg: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_command", msg)
    }
    pub fn internal(msg: impl Into<String>) -> ApiError {
        let msg = msg.into();
        tracing::warn!("internal error: {msg}");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", msg)
    }
    pub fn invalid(field: impl Into<String>, msg: impl Into<String>) -> ApiError {
        let mut e = ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid", msg);
        e.field = Some(field.into());
        e
    }
    pub fn module(e: homesm_protocol::RpcError) -> ApiError {
        match e.code {
            homesm_protocol::code::NOT_READY | homesm_protocol::code::BUSY => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "module_unavailable", e.message)
            }
            homesm_protocol::code::UNKNOWN_DEVICE => {
                ApiError::new(StatusCode::NOT_FOUND, "not_found", e.message)
            }
            homesm_protocol::code::UNSUPPORTED_COMMAND => ApiError::unsupported(e.message),
            homesm_protocol::code::LIMIT => {
                ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", e.message)
            }
            _ => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid", e.message),
        }
    }
    pub fn problems(list: Json) -> ApiError {
        let mut e = ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid",
            "the document failed the check",
        );
        e.problems = Some(Box::new(list));
        e
    }
}

impl From<String> for ApiError {
    fn from(s: String) -> ApiError {
        ApiError::internal(s)
    }
}

impl ApiError {
    /// The `error` object of the answer.
    pub fn error_json(&self) -> Json {
        let mut err = json!({ "code": self.code, "message": self.message });
        if let Some(f) = &self.field {
            err["field"] = json!(f);
        }
        if let Some(r) = self.retry_after_s {
            err["retry_after_s"] = json!(r);
        }
        if let Some(o) = self.opens {
            err["opens"] = json!(format_rfc3339(o));
        }
        if let Some(l) = self.limit {
            err["limit"] = json!(l.as_str());
        }
        if let Some(m) = &self.more {
            if let Some(r) = &m.refusal {
                err["refusal"] = r.clone();
            }
            if let Some(c) = &m.current {
                err["current"] = c.clone();
            }
        }
        err
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(p) = self.problems {
            return (self.status, AxJson(json!({ "problems": *p }))).into_response();
        }
        let err = self.error_json();
        let mut resp = (self.status, AxJson(json!({ "error": err }))).into_response();
        if let Some(r) = self.retry_after_s
            && let Ok(v) = HeaderValue::from_str(&r.to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        resp
    }
}

/// A JSON body whose errors have the API's shape.
pub struct Body<T>(pub T);

impl<T, S> FromRequest<S> for Body<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let most = body_most(&req);
        match <AxJson<T> as FromRequest<S>>::from_request(req, state).await {
            Ok(AxJson(v)) => Ok(Body(v)),
            Err(e) => Err(json_refused(e, most)),
        }
    }
}

/// A JSON body that may be left out: none when the request has no
/// `Content-Type`; refused as [`Body`] is otherwise.
impl<T, S> OptionalFromRequest<S> for Body<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Option<Self>, Self::Rejection> {
        let most = body_most(&req);
        match <AxJson<T> as OptionalFromRequest<S>>::from_request(req, state).await {
            Ok(v) => Ok(v.map(|AxJson(v)| Body(v))),
            Err(e) => Err(json_refused(e, most)),
        }
    }
}

/// How the API refuses a JSON body: `invalid` for one that does not fit,
/// `too_large` for one beyond what a request may carry, `body_stopped` for
/// one that stopped arriving, `bad_request` otherwise.
fn json_refused(e: JsonRejection, most: usize) -> ApiError {
    match e {
        JsonRejection::JsonDataError(e) => ApiError::invalid("", e.body_text()),
        e if e.status() == StatusCode::PAYLOAD_TOO_LARGE => body_too_large(most),
        e => ApiError::body(&e, e.body_text()),
    }
}

/// The largest body of what anyone may send before any sign-in: signing in,
/// the first run, joining a home with a code, accepting an invitation.
pub(crate) const MAX_OPEN_BODY: usize = 16 * 1024;

/// The most a route's body may be where that is less than `MAX_BODY`
/// ([`at_most`]).
#[derive(Clone, Copy)]
struct AtMost(usize);

/// `route` with a body of at most `bytes`, refused past it as one past
/// `MAX_BODY` is.
pub(crate) fn at_most(
    bytes: usize,
    route: axum::routing::MethodRouter<Arc<Core>>,
) -> axum::routing::MethodRouter<Arc<Core>> {
    route.layer((
        axum::extract::DefaultBodyLimit::max(bytes),
        axum::Extension(AtMost(bytes)),
    ))
}

/// The most the body of `req` may be.
fn body_most(req: &Request) -> usize {
    req.extensions().get::<AtMost>().map_or(crate::MAX_BODY, |m| m.0)
}

/// A body beyond what a request may carry (`MAX_BODY`, or what its route
/// takes; api.md, "Bounded bodies"): `413 too_large`.
fn body_too_large(most: usize) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "too_large",
        format!("this request's body is at most {} KiB", most / 1024),
    )
}

/// A body read whole as it came, for a route that reads it itself (a
/// picture, a body that may be left out), within the router's limit, and
/// refused with the API's shape as [`Body`] is: one beyond `MAX_BODY` as
/// `413 too_large`, one that stopped arriving as `408
/// body_stopped` ([`ApiError::body`]), any other failure as `bad_request`.
pub struct Raw(pub axum::body::Bytes);

impl<S: Send + Sync> FromRequest<S> for Raw {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let most = body_most(&req);
        match axum::body::Bytes::from_request(req, state).await {
            Ok(b) => Ok(Raw(b)),
            Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(body_too_large(most)),
            Err(e) => Err(ApiError::body(&e, e.body_text())),
        }
    }
}

pub(crate) fn ok(v: Json) -> R {
    Ok(AxJson(v).into_response())
}
pub(crate) fn created(v: Json) -> R {
    Ok((StatusCode::CREATED, AxJson(v)).into_response())
}
pub(crate) fn accepted(v: Json) -> R {
    Ok((StatusCode::ACCEPTED, AxJson(v)).into_response())
}
pub(crate) fn no_content() -> R {
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ------------------------------------------------------------------ who is asking

#[derive(Debug, Clone)]
pub struct Principal {
    pub person: String,
    pub rights: Rights,
    pub read_all: bool,
    pub token: String,
    pub kind: String,
    /// The home the request is for (docs/contracts/api.md, "Homes of this
    /// installation"): another home's devices and places do not exist for it.
    pub home: String,
    /// In a building: the asker's installation right (a signed-in browser's
    /// only); none otherwise.
    pub installation: Right,
    /// Whether the installation is a building.
    pub building: bool,
}

impl Principal {
    pub fn is_admin(&self) -> bool {
        self.rights.is_admin()
    }
    /// Whether this is a person's own session: a signed-in browser, or a
    /// phone paired with the app (app_link.rs), which is its person's.
    pub fn is_person(&self) -> bool {
        self.kind == "signed_in_device" || self.kind == crate::app_link::KIND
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
    /// The right for a device of the request's home; none for any other.
    pub fn device_right(&self, m: &Model, device: &str) -> Right {
        if m.device_home(device) != Some(self.home.as_str()) {
            // In a building: what the common areas share with this home.
            return crate::building::shared(m, &self.home, device).map_or(Right::None, |s| {
                crate::building::shared_right(&self.rights, s.right)
            });
        }
        m.right_of(Some(&self.person), &self.rights, device)
    }
    /// The right for a place of the request's home; none for any other.
    pub fn place_right(&self, m: &Model, place: &str) -> Right {
        if m.place_home(place) != Some(self.home.as_str()) {
            return Right::None;
        }
        m.right_for_place(&self.rights, place)
    }
    /// Whether a place is in the request's home.
    pub fn has_place(&self, m: &Model, place: &str) -> bool {
        m.place_home(place) == Some(self.home.as_str())
    }
    pub fn cause(&self) -> Cause {
        Cause {
            by: CauseBy::Person,
            id: Some(self.person.clone()),
            parent: None,
        }
    }
    pub(crate) fn need_admin(&self) -> Result<(), ApiError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::forbidden("only an administrator may do this"))
        }
    }
    /// Whether the asker administers the installation: an administrator of
    /// a household, a building's administrator with `administer`.
    pub(crate) fn administers_installation(&self) -> bool {
        if self.building {
            self.installation == Right::Administer
        } else {
            self.is_admin()
        }
    }
    /// What belongs to the installation: an administrator of a household,
    /// or a building's administrator with `level`.
    pub(crate) fn need_installation(&self, level: Right) -> Result<(), ApiError> {
        if !self.building {
            return self.need_admin();
        }
        if self.installation >= level {
            Ok(())
        } else {
            Err(crate::building::installation_only())
        }
    }
}

fn cookie_secret(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| {
            v.split(';').find_map(|kv| {
                let (k, val) = kv.trim().split_once('=')?;
                (k == COOKIE).then(|| val.to_owned())
            })
        })
}

/// The address of the connection a request came on: its own, never one a
/// header names, but for a web server on this machine that the home was told
/// of ([`crate::beside`]). A request the core sends itself has none, and neither has
/// one that arrived through the relay ([`access::Relayed`]) or through a
/// tunnel module's door ([`access::Tunnel`]): the address a relay names is
/// a visitor's somewhere on the internet, or a private one in a test, a
/// tunnel's are private ones, and neither ever says that the visitor is at
/// home.
pub fn peer_of(ext: &axum::http::Extensions) -> Option<IpAddr> {
    if ext.get::<access::Relayed>().is_some() || access::Tunnel::of(ext).is_some() {
        return None;
    }
    ext.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip())
}

/// Where failed attempts of a request are counted (sign-ins, wrong codes):
/// the connection's own address; for a visitor through the relay the
/// address the relay named, and for one through a tunnel the address the
/// tunnel module named, each apart from the home network's addresses and
/// from each other, so that one visitor's failures hold up neither the
/// other visitors nor anyone at home. An IPv6 address counts by its first
/// 64 bits, an IPv4-mapped one as IPv4 ([`access::Net`]).
pub fn attempts_address(ext: &axum::http::Extensions) -> access::Origin {
    if let Some(relayed) = ext.get::<access::Relayed>() {
        return access::Origin::relayed(relayed.remote.ip());
    }
    if let Some(visitor) = access::Tunnel::of(ext) {
        return access::Origin::tunnel(visitor.ip());
    }
    peer_of(ext).map_or(access::Origin::Internal, access::Origin::direct)
}

/// Where a request's failed attempts are counted (see [`attempts_address`]).
pub struct AttemptsFrom(pub access::Origin);

impl<S: Send + Sync> FromRequestParts<S> for AttemptsFrom {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(AttemptsFrom(attempts_address(&parts.extensions)))
    }
}

/// Whether a request came from away: through the relay (Remote Link,
/// [`access::Relayed`]) or through a tunnel module's door (the WireGuard
/// VPN, Tailscale: [`access::Tunnel`]), the two ways in that
/// [`peer_of`] never takes for the home's network.
pub struct FromAway(pub bool);

impl<S: Send + Sync> FromRequestParts<S> for FromAway {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let ext = &parts.extensions;
        Ok(FromAway(
            ext.get::<access::Relayed>().is_some() || access::Tunnel::of(ext).is_some(),
        ))
    }
}

/// Whether the connection of a request that arrived through the relay
/// agreed a post-quantum key exchange ([`access::Relayed`]); none for any
/// other request, which crossed no TLS of the home's.
pub fn post_quantum_of(ext: &axum::http::Extensions) -> Option<bool> {
    ext.get::<access::Relayed>().map(|r| r.post_quantum)
}

/// See [`post_quantum_of`].
pub struct PostQuantum(pub Option<bool>);

impl<S: Send + Sync> FromRequestParts<S> for PostQuantum {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(PostQuantum(post_quantum_of(&parts.extensions)))
    }
}

/// The address a request came from (see [`peer_of`]).
pub struct Peer(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Peer(peer_of(&parts.extensions)))
    }
}

/// Finds who sent a request: over the app's link its phone (`linked`, the
/// request's [`access::Linked`]), else a session cookie or a bearer token,
/// from `peer`. A person outside their hours, or away from the home's
/// network when their rights allow only that, is refused with the reason.
pub fn principal(
    core: &Core,
    headers: &HeaderMap,
    method: &Method,
    peer: Option<IpAddr>,
    linked: Option<&access::Linked>,
) -> Result<Option<Principal>, ApiError> {
    principal_in(core, headers, method, peer, None, None, linked)
}

/// A token's mark (`token.pq`) after a use from outside on a connection
/// that was post-quantum or not (`used`; none for a use at home or through
/// a tunnel, which changes nothing): false from the first connection that
/// was not, true while every one so far was, none while never used from
/// outside.
pub(crate) fn weakest(kept: Option<bool>, used: Option<bool>) -> Option<bool> {
    match (kept, used) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (_, Some(true)) => Some(true),
        (kept, None) => kept,
    }
}

/// As [`principal`], for a request whose path names a home (`named`): in a
/// household, where a person's rights are the installation's, their hours
/// are judged in the time zone of the home the request is for. `pq`: for a
/// request that arrived through the relay, whether its connection agreed a
/// post-quantum key exchange ([`post_quantum_of`]); the token keeps the
/// weakest it was used on ([`weakest`]), written with `last_used`, and at
/// once when it drops to false. `linked`: a request over the app's link
/// ([`access::Linked`]) is its phone's, a token of the kind `phone`,
/// whatever cookie or bearer token it carries; none when the phone was
/// removed. A phone's token is found by no cookie and no bearer token.
pub fn principal_in(
    core: &Core,
    headers: &HeaderMap,
    method: &Method,
    peer: Option<IpAddr>,
    named: Option<&str>,
    pq: Option<bool>,
    linked: Option<&access::Linked>,
) -> Result<Option<Principal>, ApiError> {
    // In a demo every request is a guest's: no credential is read, and a
    // cookie names whom they look as (demo.rs). Whether anything may be
    // changed is the demo's rule.
    if let Some(demo) = &core.demo {
        return match demo.visitor(headers) {
            Some(tok) => of_token(core, &tok, peer, now_ms(), named),
            None => Ok(None),
        };
    }
    let (hash, via_cookie) = match linked {
        Some(l) => (crate::app_link::token_hash(&l.phone), false),
        None => {
            let bearer = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer ").map(str::to_owned));
            let (secret, via_cookie) = match (bearer, cookie_secret(headers)) {
                (Some(b), _) => (b, false),
                (None, Some(c)) => (c, true),
                (None, None) => return Ok(None),
            };
            (access::hash_secret(&secret), via_cookie)
        }
    };
    let now = now_ms();
    let tok = {
        let mut tokens = lock(&core.tokens);
        let Some(t) = tokens.get_mut(&hash) else {
            return Ok(None);
        };
        // A phone is the app's link's alone, and the link its phone's alone.
        if (t.kind == crate::app_link::KIND) != linked.is_some() {
            return Ok(None);
        }
        if t.expires.is_some_and(|e| e < now) {
            return Ok(None);
        }
        // A connection for an AI assistant is for the MCP server only.
        if t.kind == crate::mcp::KIND {
            return Ok(None);
        }
        let stale = t
            .last_used
            .is_none_or(|l| now - l > 10 * homesm_base::time::MINUTE);
        t.last_used = Some(now);
        // The mark sticks to the weakest: once used from outside on a
        // connection that was not post-quantum, a token stays marked so
        // until it ends; that drop is written at once.
        let dropped = pq == Some(false) && t.pq != Some(false);
        t.pq = weakest(t.pq, pq);
        if t.kind == "signed_in_device" {
            t.expires = Some(now + SESSION_IDLE_MS);
        }
        if dropped && !stale {
            let id = t.id.clone();
            core.db.post(move |dbs| {
                let _ = dbs
                    .home
                    .execute("UPDATE token SET pq = 0 WHERE id = ?1", params![id]);
            });
        }
        if stale {
            let (id, exp, pq) = (t.id.clone(), t.expires, t.pq);
            core.db.post(move |dbs| {
                let _ = dbs.home.execute(
                    "UPDATE token SET last_used = ?1, expires = ?2, pq = ?3 WHERE id = ?4",
                    params![now, exp, pq, id],
                );
            });
        }
        t.clone()
    };
    if via_cookie
        && !matches!(*method, Method::GET | Method::HEAD)
        && !headers.contains_key("x-requested-with")
    {
        return Err(ApiError::forbidden(
            "a changing request from a browser needs the X-Requested-With header",
        ));
    }
    of_token(core, &tok, peer, now, named)
}

/// Who a token is, once found: its person, with the token's rights, unless
/// the person may not use the home now. `named`: the home the request's
/// path names, whose time zone a household's hours are judged in.
fn of_token(
    core: &Core,
    tok: &TokenRec,
    peer: Option<IpAddr>,
    now: i64,
    named: Option<&str>,
) -> Result<Option<Principal>, ApiError> {
    let m = lock(&core.model);
    let Some(person) = m.people.get(&tok.person) else {
        return Ok(None);
    };
    // A token acts in the home it was made in; a signed-in browser's plain
    // paths answer for the person's own home.
    let home = tok
        .home
        .clone()
        .filter(|h| m.is_home(h))
        .unwrap_or_else(|| crate::installation::own_home(&m, &person.id, &person.rights));
    // In a building the person's rights are their membership in that home,
    // with its hours (another home's are judged on entering it); in a
    // household the hours are the installation's, judged in the time zone
    // of the home the request is for.
    let Some(base) = crate::building::rights_in(&m, person, &home) else {
        return Ok(None);
    };
    let zone_home = named
        .filter(|h| !m.building.on && m.is_home(h))
        .unwrap_or(home.as_str());
    let tz = m.tz_of(zone_home);
    if let Some(r) = access::refusal(&base, tz, peer, crate::demo::judged_at(core, &base, tz, now)) {
        return Err(ApiError::refused(r));
    }
    // A signed-in browser and a paired phone act with their person's rights.
    let rights = if tok.kind == "signed_in_device" || tok.kind == crate::app_link::KIND {
        base.clone()
    } else if tok.kind == crate::homes::KIND {
        // A link comes from another machine, which is not a person at home.
        if base.home_network_only {
            return Err(ApiError::refused(Refusal::HomeNetworkOnly));
        }
        crate::homes::narrowed(&base)
    } else {
        if !tok.rights.within(&base, &m) {
            return Err(ApiError::forbidden(
                "this token's rights are wider than its person's now; create a new token",
            ));
        }
        tok.rights.clone().following(&base)
    };
    let installation =
        if m.building.on && (tok.kind == "signed_in_device" || tok.kind == crate::app_link::KIND) {
            m.building.installation(&person.id)
        } else {
            Right::None
        };
    Ok(Some(Principal {
        person: person.id.clone(),
        rights,
        read_all: tok.kind != crate::homes::KIND && (tok.read_all || base.is_admin()),
        token: tok.id.clone(),
        kind: tok.kind.clone(),
        home,
        installation,
        building: m.building.on,
    }))
}

/// Whether a connection that was let in may go on: its token has not ended,
/// and its person may use the home now from `peer`. Answers who it is now,
/// with the rights as they are now. `home`: the home it is in, as for
/// [`principal_in`].
pub fn still(
    core: &Core,
    token: &str,
    peer: Option<IpAddr>,
    home: Option<&str>,
) -> Result<Principal, ApiError> {
    let now = now_ms();
    let tok = lock(&core.tokens)
        .values()
        .find(|t| t.id == token && t.expires.is_none_or(|e| e >= now))
        .cloned()
        .ok_or_else(ApiError::unauthorized)?;
    of_token(core, &tok, peer, now, home)?.ok_or_else(ApiError::unauthorized)
}

/// The home a request's path names, if it names one.
fn named(parts: &Parts) -> Option<&str> {
    parts
        .extensions
        .get::<crate::installation::InHome>()
        .map(|h| h.0.as_str())
}

pub struct Auth(pub Principal);

impl FromRequestParts<Arc<Core>> for Auth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, core: &Arc<Core>) -> Result<Self, Self::Rejection> {
        match principal_in(
            core,
            &parts.headers,
            &parts.method,
            peer_of(&parts.extensions),
            named(parts),
            post_quantum_of(&parts.extensions),
            access::Linked::of(&parts.extensions),
        )? {
            Some(p)
                if p.kind == crate::homes::KIND
                    && !crate::homes::link_may(&parts.method, parts.uri.path()) =>
            {
                Err(ApiError::forbidden(
                    "a link from another home reads and controls, and changes nothing else",
                ))
            }
            Some(mut p) => {
                crate::installation::enter(core, &mut p, parts.extensions.get(), peer_of(&parts.extensions))?;
                Ok(Auth(p))
            }
            None => {
                if !lock(&core.model).meta.setup_done {
                    return Err(ApiError::new(
                        StatusCode::UNAUTHORIZED,
                        "setup_needed",
                        "the home is not set up yet",
                    ));
                }
                Err(ApiError::unauthorized())
            }
        }
    }
}

pub struct MaybeAuth(pub Option<Principal>);

impl FromRequestParts<Arc<Core>> for MaybeAuth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, core: &Arc<Core>) -> Result<Self, Self::Rejection> {
        let mut p = principal_in(
            core,
            &parts.headers,
            &parts.method,
            peer_of(&parts.extensions),
            named(parts),
            post_quantum_of(&parts.extensions),
            access::Linked::of(&parts.extensions),
        )
        .ok()
        .flatten();
        if let Some(x) = &mut p
            && crate::installation::enter(core, x, parts.extensions.get(), peer_of(&parts.extensions))
                .is_err()
        {
            return Err(ApiError::not_found("home"));
        }
        Ok(MaybeAuth(p))
    }
}

// ------------------------------------------------------------------ routes

#[cfg(test)]
thread_local! {
    /// The API's routers built on this thread: the program builds one.
    static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The API's routers built so far on this thread.
#[cfg(test)]
pub fn routers_built() -> usize {
    BUILT.with(std::cell::Cell::get)
}

pub fn routes() -> Router<Arc<Core>> {
    #[cfg(test)]
    BUILT.with(|b| b.set(b.get() + 1));
    Router::new()
        .route("/health", get(health))
        .route("/system", get(system).patch(system_patch))
        .route("/system/setup", at_most(MAX_OPEN_BODY, post(setup)))
        .route("/system/safe-mode", post(safe_mode))
        .route(
            "/system/backups",
            get(crate::backup::list).post(crate::backup::create),
        )
        .route(
            "/system/backups/{id}",
            get(crate::backup::download).delete(crate::backup::delete),
        )
        .route("/system/backups/{id}/restore", post(crate::backup::restore_kept))
        .route("/system/restore", post(crate::backup::restore_upload))
        .route("/system/interfaces", get(system_interfaces))
        .route("/session", get(session))
        .route("/session/sign-in", at_most(MAX_OPEN_BODY, post(sign_in)))
        .route("/session/sign-out", post(sign_out))
        .route("/people", get(people).post(person_add))
        .route(
            "/people/{id}",
            get(person_get).patch(person_patch).delete(person_delete),
        )
        .route(
            "/people/{id}/second-step",
            post(second_step_start).delete(second_step_delete),
        )
        .route("/people/{id}/second-step/confirm", post(second_step_confirm))
        .route("/tokens", get(tokens).post(token_add))
        .route("/tokens/{id}", axum::routing::delete(token_delete))
        .route("/places", get(places).post(place_add))
        .route(
            "/places/{id}",
            get(place_get).patch(place_patch).delete(place_delete),
        )
        .route("/places/{id}/command", post(place_command))
        .route("/devices", get(devices))
        .route("/devices/helpers", post(helper_add))
        .route("/devices/{id}/helper", axum::routing::patch(helper_patch))
        .route("/system/screen", get(system_screen).put(system_screen_put))
        .route(
            "/people/{id}/screen",
            get(person_screen)
                .put(person_screen_put)
                .delete(person_screen_delete),
        )
        .route(
            "/devices/{id}",
            get(device_get).patch(device_patch).delete(device_delete),
        )
        .route("/devices/{id}/values", get(device_values))
        .route("/devices/{id}/command", post(device_command))
        .route("/devices/{id}/say", post(crate::speech::device_say))
        .route("/devices/{id}/library", get(crate::library::device_library))
        .route("/devices/{id}/still", get(crate::stills::device_still))
        .route("/operations", get(operations))
        .route("/operations/{id}", get(operation_get))
        .route("/operations/{id}/cancel", post(operation_cancel))
        .route("/modules", get(modules))
        .route("/modules/{id}", get(module_get).patch(module_patch))
        .route("/modules/{id}/restart", post(module_restart))
        .route("/modules/{id}/pairing", post(module_pairing))
        .route("/modules/{id}/setup", post(module_setup))
        .route(
            "/modules/{id}/networks/{network}/radios/{radio}",
            axum::routing::patch(radio_patch),
        )
        .route("/setup/{flow_id}/step", post(setup_step))
        .route("/catalogue", get(catalogue))
        .route("/notifications", get(notifications))
        .route("/notifications/{id}/answer", post(notification_answer))
        .route("/history/samples", get(history_samples))
        .route("/history/activity", get(history_activity))
        .merge(crate::automation::routes())
        .merge(crate::pictures::routes())
        .merge(crate::screen_pictures::routes())
        .merge(crate::page_drafts::routes())
        .merge(crate::panel_photos::routes())
        .merge(crate::cards::routes())
        .merge(crate::shared_pages::routes())
        .merge(crate::maps::routes())
        .merge(crate::radar::routes())
        .merge(crate::plan::routes())
        .merge(crate::lists::routes())
        .merge(crate::holidays::routes())
        .merge(crate::calendars::api::routes())
        .merge(crate::calendars::synced::routes())
        .merge(crate::calendars::feeds::routes())
        .merge(crate::calendars::passwords::routes())
        .merge(crate::chat::routes())
        .merge(crate::bot_commands::routes())
        .merge(crate::mcp::api_routes())
        .merge(crate::changes::routes())
        .merge(crate::messaging::routes())
        .merge(crate::qr::routes())
        .merge(crate::replace::routes())
        .merge(crate::health::routes())
        .merge(crate::reconnect::routes())
        .merge(crate::networks::routes())
        .merge(crate::homes::routes())
        .merge(crate::installation::routes())
        .merge(crate::building::routes())
        .merge(crate::firmware::routes())
        .merge(crate::update::routes())
        .merge(crate::presence::routes())
        .merge(crate::groups::routes())
        .merge(crate::menus::routes())
        .merge(crate::region::routes())
        .merge(crate::panels::routes())
        .merge(crate::screens::routes())
        .merge(crate::quiet::routes())
        .merge(crate::zones::routes())
        .merge(crate::adaptive::routes())
        .merge(crate::room_lighting::routes())
        .merge(crate::hunches::routes())
        .merge(crate::moving::routes())
        .merge(crate::energy::routes())
        .merge(crate::energy::alerts::routes())
        .merge(crate::energy::hunt::routes())
        .merge(crate::marketplace::routes())
        .merge(crate::remote_link::routes())
        .merge(crate::app_link::routes())
}

// ------------------------------------------------------------------ system

async fn health(State(core): St) -> R {
    let mut v = json!({ "status": if core.is_safe_mode() { "safe_mode" } else { "ok" } });
    if core.is_demo() {
        v["demo"] = json!(true);
    }
    ok(v)
}

/// The build this program is ([`crate::this_build`]): when it was made, and the commit it was
/// made from when the build knew it, marked when the tree had changes not committed.
fn build() -> Json {
    let b = crate::this_build::get();
    let built = i64::try_from(b.built).unwrap_or(0);
    let mut v = json!({ "built": format_rfc3339(built.saturating_mul(1000)) });
    if let Some(commit) = crate::this_build::commit() {
        v["commit"] = json!(commit);
        if b.modified {
            v["modified"] = json!(true);
        }
    }
    v
}

/// The machine this program was built for, as `System.machine.target` and a channel
/// document's `platform` name it.
pub(crate) fn target() -> &'static str {
    if cfg!(target_os = "windows") {
        "x86_64-windows"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "aarch64-macos"
        } else {
            "x86_64-macos"
        }
    } else if cfg!(target_os = "android") {
        if cfg!(target_arch = "aarch64") {
            "aarch64-android"
        } else {
            "armv7-android"
        }
    } else if cfg!(target_arch = "riscv64") {
        "riscv64-linux-musl"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-linux-musl"
    } else if cfg!(target_arch = "arm") {
        "armv7-linux-musl"
    } else {
        "x86_64-linux-musl"
    }
}

/// The machine for `System`. A demo says the build's target and the memory,
/// which its machine device shows too, and not the model.
fn machine(demo: bool) -> Json {
    let mut v = json!({ "target": target() });
    #[cfg(target_os = "linux")]
    {
        if let Ok(m) = std::fs::read_to_string("/proc/meminfo")
            && let Some(kib) = m
                .lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|x| x.parse::<u64>().ok())
        {
            v["memory_bytes"] = json!(kib * 1024);
        }
        let model = std::fs::read_to_string("/proc/device-tree/model")
            .ok()
            .filter(|_| !demo)
            .map(|s| s.trim_end_matches('\0').trim().to_owned())
            .filter(|s| !s.is_empty());
        v["model"] = json!(model.unwrap_or_else(|| crate::machine::UNKNOWN_MODEL.into()));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = demo;
        v["model"] = json!(crate::machine::UNKNOWN_MODEL);
    }
    v
}

/// The machine's model as `System.machine.model` names it, for the account
/// pages of Remote Link.
pub(crate) fn machine_model() -> String {
    machine(false)["model"]
        .as_str()
        .unwrap_or(crate::machine::UNKNOWN_MODEL)
        .to_owned()
}

/// Who `System` is answered to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asker {
    /// Nobody who is signed in: the page that asks for the password, and
    /// any stranger at the home's public address.
    Stranger,
    /// A person who is signed in.
    Person,
    /// An administrator of the request's home who does not administer the
    /// installation: a flat's administrator in a building.
    Administrator,
    /// An administrator of the installation: every administrator of a
    /// household, a building's administrator.
    Installation,
}

impl Asker {
    pub fn of(p: Option<&Principal>) -> Asker {
        match p {
            None => Asker::Stranger,
            Some(p) if p.administers_installation() => Asker::Installation,
            Some(p) if p.is_admin() => Asker::Administrator,
            Some(_) => Asker::Person,
        }
    }
}

/// `System` for the request's home (the first home's without one). The
/// licence is for a person who is signed in: a stranger is answered as by a
/// home that has none.
pub fn system_json(core: &Core, asker: Asker, home: Option<&str>) -> Json {
    let admin = matches!(asker, Asker::Administrator | Asker::Installation);
    let m = lock(&core.model);
    let home = home.unwrap_or(FIRST_HOME);
    let name = if home == FIRST_HOME {
        m.meta.name.clone()
    } else {
        m.home_name(home)
    };
    // The home's own time zone and location, else the installation's.
    let own = m.home_time.get(home);
    let time_zone = match own.and_then(|o| o.tz.as_ref()) {
        Some(z) => z.name.clone(),
        None => m.meta.time_zone.clone(),
    };
    let mut v = json!({
        "name": name, "version": crate::this_build::version(),
        "setup_needed": !m.meta.setup_done, "safe_mode": core.is_safe_mode(),
        "machine": machine(core.is_demo()), "build": build(), "time_zone": time_zone,
        "languages": homesm_words::LANGUAGES,
        "licence": crate::remote_link::licence_json(core, asker != Asker::Stranger),
    });
    if m.is_home(home) {
        v["home"] = json!(home);
    }
    if let Some(demo) = &core.demo {
        v["demo"] = json!(true);
        v["demo_since"] = json!(format_rfc3339(demo.since()));
        let visitors = demo.visitors(&m);
        if !visitors.is_empty() {
            v["demo_visitors"] = json!(visitors);
        }
        if let Some(texts) = demo.languages() {
            v["demo_texts"] = texts;
        }
        if demo.has_cities()
            && let Some((lat, lon)) = m.location_of(FIRST_HOME)
        {
            v["demo_cities"] = json!({ "latitude": lat, "longitude": lon });
        }
    }
    // A program of the administrator's own is attached: every page a person
    // who is signed in sees says so. A stranger at the home's address does
    // not learn it.
    if asker != Asker::Stranger && crate::host::Host::developer_mode(core) {
        v["developer_mode"] = json!(true);
    }
    // What was named on the machine and not taken is the installation's
    // administrators' to know: a flat's administrator in a building is not
    // told which programs someone named there.
    if asker == Asker::Installation && !core.host.developer.refused.is_empty() {
        v["developer_refused"] = core
            .host
            .developer
            .refused
            .iter()
            .map(|r| json!({ "id": r.id, "reason": r.reason.as_str() }))
            .collect();
    }
    // What runs beside HomeSM on this machine is its administrators' too (beside.rs).
    if asker == Asker::Installation {
        let given = &core.cfg.beside;
        v["behind_web_server"] = json!(given.behind_web_server || m.meta.behind_web_server);
        if let Some(page) = given.own_page.as_ref().or(m.meta.own_page.as_ref()) {
            v["own_page"] = json!(page);
        }
        let named: Vec<&str> = [
            ("behind_web_server", given.behind_web_server),
            ("own_page", given.own_page.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, is)| is.then_some(name))
        .collect();
        if !named.is_empty() {
            v["given_at_start"] = json!(named);
        }
    }
    if own.is_some_and(|o| o.tz.is_some()) {
        v["own_time_zone"] = json!(true);
    }
    // Whether energy is on in this home, to a person who is signed in
    // (energy/switch.rs).
    if asker != Asker::Stranger {
        v["energy_on"] = json!(m.energy.on(home));
    }
    // Whether chat is on in this home, to a person who is signed in; never
    // in a demo without chat.
    if asker != Asker::Stranger && !core.demo_without_chat() && m.chat.on(home) {
        v["chat"] = json!(true);
    }
    if admin && own.is_some_and(|o| o.location.is_some()) {
        v["own_location"] = json!(true);
    }
    v["maps"] = json!({
        "source": m.meta.map_source.as_deref().unwrap_or(crate::maps::OPENFREEMAP),
        "search": m.meta.map_search.unwrap_or(true),
        "radar": m.meta.map_radar.as_deref().filter(|v| crate::radar::valid_setting(v)).unwrap_or(crate::radar::AUTO),
    });
    if !core.maps.has_tiles() {
        v["maps"]["drawn"] = json!(true);
    }
    if let Some(u) = &m.meta.temperature_unit {
        v["units"] = json!({ "temperature": u });
    }
    // The home's electricity tariff in force today, as a summary.
    if let Some(e) = crate::energy::tariffs::summary(&m, home, now_ms()) {
        v["energy"] = e;
    }
    if let Some((lat, lon)) = m.location_of(home) {
        // Whether the sun is up, for everyone: the home screen's cards and the wall panel.
        let (up, next) = homesm_rules::sun_state(now_ms(), lat, lon);
        v["sun"] = json!({ "up": up });
        if let Some(n) = next {
            v["sun"]["changes"] = json!(format_rfc3339(n));
        }
        if admin {
            v["location"] = json!({ "latitude": lat, "longitude": lon });
        }
    }
    v
}

async fn system(State(core): St, MaybeAuth(p): MaybeAuth) -> R {
    ok(system_json(
        &core,
        Asker::of(p.as_ref()),
        p.as_ref().map(|p| p.home.as_str()),
    ))
}

/// This machine's cable ports and Wi-Fi adapters, read now: for a person
/// who may configure the home, as the Networks page is.
async fn system_interfaces(Auth(p): Auth) -> R {
    if p.building {
        p.need_installation(Right::Configure)?;
    } else if !p.is_admin() && p.rights.home < Right::Configure {
        return Err(ApiError::forbidden("you may not see this machine's connections"));
    }
    let list = tokio::task::spawn_blocking(crate::interfaces::read)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    ok(crate::interfaces::to_json(&list))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Units {
    temperature: Option<String>,
}

/// The maps' settings (docs/maps.md, "Settings").
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MapSettings {
    source: Option<String>,
    search: Option<bool>,
    radar: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemSettings {
    name: Option<String>,
    time_zone: Option<String>,
    location: Option<Option<Location>>,
    maps: Option<MapSettings>,
    units: Option<Units>,
    energy: Option<Energy>,
    /// The home's energy switch (energy/switch.rs).
    energy_on: Option<bool>,
    /// What runs beside HomeSM on this machine (beside.rs).
    behind_web_server: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    own_page: Option<Json>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Energy {
    price_per_kwh: f64,
    currency: String,
    /// Left out: as it was; 0: none.
    daily_charge: Option<f64>,
}

fn check_location(l: &Location) -> Result<(), ApiError> {
    if !(-90.0..=90.0).contains(&l.latitude) {
        return Err(ApiError::invalid("/location/latitude", "between -90 and 90"));
    }
    if !(-180.0..=180.0).contains(&l.longitude) {
        return Err(ApiError::invalid("/location/longitude", "between -180 and 180"));
    }
    Ok(())
}

pub(crate) fn check_name(field: &str, s: &str) -> Result<String, ApiError> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 60 {
        return Err(ApiError::invalid(field, "a name of 1 to 60 characters is needed"));
    }
    Ok(t.to_owned())
}

/// Characters of what the children call a person (`Person.kids_name`).
pub const MAX_KIDS_NAME: usize = 30;

/// What the children call a person, as `PATCH` gives it: a text of at most
/// [`MAX_KIDS_NAME`] characters, its spaces made single; null or empty
/// takes it away (`None`).
fn check_kids_name(v: &Json) -> Result<Option<String>, ApiError> {
    let text = match v {
        Json::Null => return Ok(None),
        Json::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        _ => return Err(ApiError::invalid("/kids_name", "a text or null")),
    };
    match text.chars().count() {
        0 => Ok(None),
        n if n > MAX_KIDS_NAME => Err(ApiError::invalid("/kids_name", "at most 30 characters")),
        _ => Ok(Some(text)),
    }
}

async fn system_patch(State(core): St, Auth(p): Auth, Body(b): Body<SystemSettings>) -> R {
    // The energy switch alone is the home's: its administrators turn it,
    // a flat's too (energy/switch.rs).
    let only_switch = b.name.is_none()
        && b.time_zone.is_none()
        && b.location.is_none()
        && b.maps.is_none()
        && b.units.is_none()
        && b.energy.is_none()
        && b.behind_web_server.is_none()
        && b.own_page.is_none();
    if only_switch {
        p.need_admin()?;
        if let Some(on) = b.energy_on {
            crate::energy::switch::turn(&core, &p.home, on, Some(&p.person)).await?;
        }
        return ok(system_json(&core, Asker::of(Some(&p)), Some(&p.home)));
    }
    p.need_installation(Right::Administer)?;
    // The installation's time zone and location are changed in the first
    // home only: another home's are its own (`PATCH /installation/homes/{id}`).
    if p.home != FIRST_HOME {
        let field = if b.time_zone.is_some() {
            Some("/time_zone")
        } else if b.maps.is_some() {
            Some("/maps")
        } else {
            b.location.as_ref().map(|_| "/location")
        };
        if let Some(f) = field {
            return Err(ApiError::invalid(
                f,
                "this home's time zone and location are its own: they are changed with PATCH /installation/homes/{id}, the installation's in the first home",
            ));
        }
    }
    // The electricity price in the simple form: the home's tariffs with
    // today's set, none when they stay as they are (tariffs.rs); read and
    // written under the tariffs' guard, so a `PUT /energy/tariffs` meanwhile
    // is never written over with the copy read before it.
    let _writing = match &b.energy {
        Some(_) => Some(crate::energy::tariffs::WRITING.lock().await),
        None => None,
    };
    let tariffs = match &b.energy {
        Some(e) => {
            // In the home's currency, whatever it is: a rupiah or a won bill
            // runs to thousands a kWh, as a price device's `price` may; below
            // 0 as every price may be.
            if !(-100_000.0..=100_000.0).contains(&e.price_per_kwh) {
                return Err(ApiError::invalid(
                    "/energy/price_per_kwh",
                    "between -100,000 and 100,000",
                ));
            }
            if e.currency.len() != 3 || !e.currency.bytes().all(|c| c.is_ascii_uppercase()) {
                return Err(ApiError::invalid(
                    "/energy/currency",
                    "an ISO 4217 code such as EUR",
                ));
            }
            if let Some(d) = e.daily_charge
                && !(0.0..=1_000_000.0).contains(&d)
            {
                return Err(ApiError::invalid(
                    "/energy/daily_charge",
                    "between 0 and 1,000,000",
                ));
            }
            crate::energy::tariffs::simple_form(
                &lock(&core.model),
                &p.home,
                now_ms(),
                e.price_per_kwh,
                &e.currency,
                e.daily_charge,
            )?
        }
        None => None,
    };
    let mut sets: Vec<(&'static str, Option<String>)> = Vec::new();
    if let Some(n) = &b.name {
        sets.push(("name", Some(check_name("/name", n)?)));
    }
    let mut tz = None;
    if let Some(z) = &b.time_zone {
        tz = Some(TimeZone::named(z).ok_or_else(|| ApiError::invalid("/time_zone", "unknown time zone"))?);
        sets.push(("time_zone", Some(z.clone())));
    }
    if let Some(l) = &b.location {
        match l {
            Some(l) => {
                check_location(l)?;
                sets.push(("location", Some(format!("{},{}", l.latitude, l.longitude))));
            }
            None => sets.push(("location", None)),
        }
    }
    if let Some(u) = &b.units
        && let Some(t) = &u.temperature
    {
        if t != "celsius" && t != "fahrenheit" {
            return Err(ApiError::invalid("/units/temperature", "celsius or fahrenheit"));
        }
        sets.push(("temperature_unit", Some(t.clone())));
    }
    if let Some(mp) = &b.maps {
        if let Some(s) = &mp.source {
            if s != crate::maps::OPENFREEMAP && s != crate::maps::OPENSTREETMAP {
                return Err(ApiError::invalid("/maps/source", "openfreemap or openstreetmap"));
            }
            sets.push(("map_source", Some(s.clone())));
        }
        if let Some(on) = mp.search {
            sets.push(("map_search", Some(if on { "1" } else { "0" }.to_owned())));
        }
        if let Some(r) = &mp.radar {
            if !crate::radar::valid_setting(r) {
                return Err(ApiError::invalid(
                    "/maps/radar",
                    "auto, off, noaa, geomet, dwd or arso",
                ));
            }
            sets.push(("map_radar", Some(r.clone())));
        }
    }
    // What was given when HomeSM was started is changed there.
    if let Some(on) = b.behind_web_server {
        if core.cfg.beside.behind_web_server {
            return Err(ApiError::conflict(
                "behind_web_server was given when HomeSM was started",
            ));
        }
        sets.push(("behind_web_server", on.then(|| "1".to_owned())));
    }
    if let Some(page) = &b.own_page {
        if core.cfg.beside.own_page.is_some() {
            return Err(ApiError::conflict("own_page was given when HomeSM was started"));
        }
        let page = if page.is_null() {
            None
        } else {
            let page: crate::beside::OwnPage = serde_json::from_value(page.clone())
                .map_err(|_| ApiError::invalid("/own_page", "{name, address}, or null"))?;
            let page = page
                .checked()
                .map_err(|(field, why)| ApiError::invalid(format!("/own_page/{field}"), why))?;
            Some(json!(page).to_string())
        };
        sets.push(("own_page", page));
    }
    // In another home than the first, the name is that home's.
    let home_name = if p.home == FIRST_HOME {
        None
    } else {
        let i = sets.iter().position(|(k, _)| *k == "name");
        i.map(|i| sets.remove(i).1)
    };
    if let Some(Some(n)) = &home_name {
        let m = lock(&core.model);
        if m.homes()
            .iter()
            .any(|h| h.id != p.home && m.home_name(&h.id).to_lowercase() == n.to_lowercase())
        {
            return Err(ApiError::conflict("another home has this name"));
        }
    }
    let by = p.person.clone();
    let sets2 = sets.clone();
    let (home2, name2, tariffs2) = (p.home.clone(), home_name.clone().flatten(), tariffs.clone());
    // What the energy day documents rest on, before (energy/days.rs).
    let tariffs_set = tariffs.is_some();
    let (priced_before, zones_before) = {
        let m = lock(&core.model);
        (
            crate::energy::days::tariffs_now(&m),
            crate::energy::days::zones(&m),
        )
    };
    // The settings and the tariffs in one transaction, each recorded; the
    // model only after it.
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            if let Some(n) = &name2 {
                tx.execute("UPDATE place SET name = ?1 WHERE id = ?2", params![n, home2])
                    .map_err(e)?;
            }
            let before = crate::changes::snap(&tx, "system", "home");
            for (k, v) in sets2 {
                match v {
                    Some(v) => tx.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                        params![k, v],
                    ),
                    None => tx.execute("DELETE FROM meta WHERE key = ?1", params![k]),
                }
                .map_err(e)?;
            }
            crate::changes::record(&tx, Some(&by), "system.changed", "home", before)?;
            if let Some(t) = &tariffs2 {
                crate::energy::tariffs::write_recorded(&tx, &home2, Some(&by), Some(t))?;
            }
            tx.commit().map_err(e)
        })
        .await?;
    if let Some(t) = tariffs {
        lock(&core.model).tariffs.set(&p.home, Some(t));
        core.bus.send(Topic::System, Json::Null);
    }
    {
        let mut m = lock(&core.model);
        for (k, v) in sets {
            match k {
                "name" => m.meta.name = v.unwrap_or_default(),
                "time_zone" => {
                    if let (Some(v), Some(tz)) = (v, tz.clone()) {
                        m.meta.time_zone = v;
                        m.meta.tz = tz;
                    }
                }
                "location" => {
                    m.meta.location = v.and_then(|s| {
                        let (a, b) = s.split_once(',')?;
                        Some((a.parse().ok()?, b.parse().ok()?))
                    })
                }
                "temperature_unit" => m.meta.temperature_unit = v,
                "map_source" => m.meta.map_source = v,
                "map_search" => m.meta.map_search = v.map(|s| s != "0"),
                "map_radar" => m.meta.map_radar = v,
                "behind_web_server" => m.meta.behind_web_server = v.is_some(),
                "own_page" => m.meta.own_page = v.and_then(|v| crate::beside::OwnPage::kept(&v)),
                _ => {}
            }
        }
    }
    // The energy days priced otherwise, or of another time zone, are made
    // again (energy/days.rs).
    if tariffs_set {
        crate::energy::days::tariffs_changed(&core, priced_before).await;
    }
    if tz.is_some() {
        crate::energy::days::zones_changed(&core, zones_before).await;
    }
    // A place or the radar's source changed: the rain radar devices follow.
    core.radar.wake.notify_one();
    if let Some(Some(n)) = home_name {
        let place = {
            let mut m = lock(&core.model);
            m.places.get_mut(&p.home).map(|pl| {
                pl.name = n;
                pl.json()
            })
        };
        if let Some(j) = place {
            core.bus.send(Topic::Places { home: p.home.clone() }, json!([j]));
        }
    }
    // The installation's time zone or location: every home that uses it
    // works its times out again, and no home that has its own.
    let zone = b.time_zone.is_some();
    let place = b.location.is_some();
    if zone || place {
        let homes: Vec<String> = {
            let m = lock(&core.model);
            m.homes()
                .iter()
                .filter(|h| {
                    let own = m.home_time.get(&h.id);
                    (zone && own.is_none_or(|o| o.tz.is_none()))
                        || (place && own.is_none_or(|o| o.location.is_none()))
                })
                .map(|h| h.id.clone())
                .collect()
        };
        core.time_changed(&homes);
    } else {
        core.recheck_automation();
    }
    if let Some(on) = b.energy_on {
        crate::energy::switch::turn(&core, &p.home, on, Some(&p.person)).await?;
    }
    let v = system_json(&core, Asker::of(Some(&p)), Some(&p.home));
    core.bus.send(Topic::System, v.clone());
    ok(v)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonNew {
    name: String,
    user: Option<String>,
    password: Option<String>,
    rights: Option<Rights>,
    colour: Option<String>,
    /// The groups of the home to be in from the start (not at the first run).
    #[serde(default)]
    groups: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstRun {
    home_name: String,
    person: PersonNew,
    time_zone: String,
    location: Option<Location>,
    language: Option<String>,
    /// A building with several flats: its common areas are the first home.
    #[serde(default)]
    building: bool,
    /// The weather for the home's place, added once the home is set up
    /// (crate::first_weather); needs `location`.
    weather: Option<WeatherAsked>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeatherAsked {
    /// The weather device's name, in the person's language.
    name: String,
}

pub(crate) fn check_user(u: &str) -> Result<(), ApiError> {
    let ok = (2..=32).contains(&u.len())
        && u.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(ApiError::invalid(
            "/user",
            "2 to 32 lower-case letters, digits, dots, dashes or underscores",
        ))
    }
}

pub(crate) fn check_password(field: &str, pw: &str) -> Result<(), ApiError> {
    let n = pw.chars().count();
    if !(10..=256).contains(&n) {
        return Err(ApiError::invalid(
            field,
            "a password of at least 10 characters is needed",
        ));
    }
    Ok(())
}

async fn setup(
    State(core): St,
    AttemptsFrom(from): AttemptsFrom,
    PostQuantum(pq): PostQuantum,
    headers: HeaderMap,
    Body(b): Body<FirstRun>,
) -> R {
    if lock(&core.model).meta.setup_done {
        return Err(ApiError::conflict("the home is already set up"));
    }
    let home_name = check_name("/home_name", &b.home_name)?;
    let name = check_name("/person/name", &b.person.name)?;
    let (Some(first_user), Some(first_password)) = (b.person.user.clone(), b.person.password.clone()) else {
        return Err(ApiError::invalid(
            "/person/user",
            "the first administrator signs in: a user name and a password are needed",
        ));
    };
    check_user(&first_user).map_err(|mut e| {
        e.field = Some("/person/user".into());
        e
    })?;
    check_password("/person/password", &first_password)?;
    let tz =
        TimeZone::named(&b.time_zone).ok_or_else(|| ApiError::invalid("/time_zone", "unknown time zone"))?;
    if let Some(l) = &b.location {
        check_location(l)?;
    }
    if let Some(w) = &b.weather {
        if b.location.is_none() {
            return Err(ApiError::invalid(
                "/weather",
                "the weather needs the home's location",
            ));
        }
        check_name("/weather/name", &w.name)?;
    }
    let hash = password_turn(&core, access::Asker::Visitor(from))
        .await?
        .hash(&first_password)
        .await?;
    let pid = format!("u_{}", homesm_base::ids::slug(&first_user, 30));
    let user2 = first_user.clone();
    let home_id = "p_home".to_string();
    let rights = Rights::administrator();
    let rights_json = serde_json::to_string(&rights).unwrap_or_default();
    let location = b
        .location
        .as_ref()
        .map(|l| format!("{},{}", l.latitude, l.longitude));
    let (user, tzname) = (first_user, b.time_zone.clone());
    // The home's language: what is said to someone who chose none of their own
    // is said in it. One picked on the page becomes the person's as they come
    // in (`PUT /region`); the browser's own does not.
    let language = b.language.as_deref().and_then(homesm_words::known);
    let (pid2, home2, hn2, name2) = (pid.clone(), home_id.clone(), home_name.clone(), name.clone());
    let building = b.building;
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let now = now_ms();
            tx.execute("INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?2, 'home', NULL, 0)", params![home2, hn2])
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![pid2, name2, user, hash, rights_json, now],
            )
            .map_err(|e| e.to_string())?;
            for (k, v) in [
                ("name", Some(hn2.clone())),
                ("time_zone", Some(tzname)),
                ("location", location),
                ("language", language.map(str::to_owned)),
                ("setup_done", Some("1".into())),
            ] {
                if let Some(v) = v {
                    tx.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", params![k, v]).map_err(|e| e.to_string())?;
                }
            }
            if building {
                crate::building::first_run(&tx, &pid2)?;
            }
            crate::db::record_change(&tx, Some(&pid2), "setup", None, None, Some(&hn2))?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.meta.name = home_name.clone();
        m.meta.time_zone = b.time_zone.clone();
        m.meta.tz = tz;
        m.meta.location = b.location.as_ref().map(|l| (l.latitude, l.longitude));
        m.meta.setup_done = true;
        m.meta.language = language.map(str::to_owned);
        m.places.insert(
            home_id.clone(),
            Place {
                id: home_id.clone(),
                name: home_name,
                kind: "home".into(),
                parent: None,
                order: 0,
                icon: None,
                home: home_id,
            },
        );
        m.people.insert(
            pid.clone(),
            Person {
                id: pid.clone(),
                name,
                user: Some(user2),
                rights: rights.clone(),
                own: rights,
                region: Region::default(),
                second_step: false,
                colour: b.person.colour.clone().filter(|c| crate::presence::is_colour(c)),
                kids_name: None,
            },
        );
    }
    if b.building {
        // The common areas have no household: their administrator is no resident.
        lock(&core.model).building = crate::building::first_run_model(&pid);
    } else {
        crate::presence::person_added(&core, FIRST_HOME, &pid, false);
    }
    // The four ready-made groups; the first administrator of a home is one of its Hosts.
    crate::groups::settle(&core).await?;
    if !b.building {
        crate::groups::first_host(&core, &pid).await?;
    }
    if let (Some(w), Some(l)) = (&b.weather, &b.location) {
        crate::first_weather::add(
            &core,
            crate::first_weather::FirstWeather {
                person: pid.clone(),
                home: FIRST_HOME.to_owned(),
                latitude: l.latitude,
                longitude: l.longitude,
                time_zone: b.time_zone.clone(),
                language: language.map(str::to_owned),
                name: w.name.trim().to_owned(),
            },
        );
    }
    // The home's Energy device from the first answer on, not a minute later
    // when the Energy device's own round would make it.
    crate::energy::device::ensure(&core);
    core.bus
        .send(Topic::System, system_json(&core, Asker::Installation, None));
    start_session(&core, &pid, device_name(&headers, None), pq).await
}

pub(crate) fn device_name(headers: &HeaderMap, given: Option<String>) -> String {
    if let Some(g) = given.filter(|g| !g.trim().is_empty()) {
        return g.chars().take(60).collect();
    }
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let browser = ["Edg/", "Firefox/", "Chrome/", "Safari/"]
        .iter()
        .find(|b| ua.contains(*b))
        .map(|b| match *b {
            "Edg/" => "Edge",
            "Firefox/" => "Firefox",
            "Chrome/" => "Chrome",
            _ => "Safari",
        })
        .unwrap_or("Browser");
    let os = ["Windows", "Android", "iPhone", "iPad", "Mac OS", "Linux"]
        .iter()
        .find(|o| ua.contains(*o))
        .copied()
        .unwrap_or("");
    if os.is_empty() {
        browser.to_owned()
    } else {
        format!("{browser} on {os}")
    }
}

/// Signs `person` in on a new device. `pq`: for a sign-in through the
/// relay, whether its connection agreed a post-quantum key exchange.
pub(crate) async fn start_session(core: &Arc<Core>, person: &str, name: String, pq: Option<bool>) -> R {
    let (secret, hash) = access::new_secret();
    let now = now_ms();
    let rec = TokenRec {
        id: homesm_base::ids::new("t_"),
        person: person.into(),
        kind: "signed_in_device".into(),
        name,
        hash: hash.clone(),
        rights: Rights::default(),
        read_all: false,
        created: now,
        last_used: Some(now),
        expires: Some(now + SESSION_IDLE_MS),
        home: None,
        pq,
    };
    save_token(core, &rec).await?;
    lock(&core.tokens).insert(hash, rec.clone());
    let body =
        session_json(core, person, rec.expires).ok_or_else(|| ApiError::internal("the person vanished"))?;
    let cookie = format!(
        "{COOKIE}={secret}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        SESSION_IDLE_MS / 1000
    );
    let mut resp = AxJson(body).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub(crate) async fn save_token(core: &Core, t: &TokenRec) -> Result<(), ApiError> {
    let t = t.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO token (id, person, kind, name, hash, rights, read_all, created, last_used, expires, home, pq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        t.id,
                        t.person,
                        t.kind,
                        t.name,
                        t.hash,
                        serde_json::to_string(&t.rights).unwrap_or_default(),
                        t.read_all as i64,
                        t.created,
                        t.last_used,
                        t.expires,
                        t.home,
                        t.pq
                    ],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)
}

pub(crate) fn session_json(core: &Core, person: &str, expires: Option<i64>) -> Option<Json> {
    let active = crate::presence::active_json(core, person);
    let mut v = {
        let m = lock(&core.model);
        let p = m.people.get(person)?;
        let homes = crate::installation::homes_for(&m, &p.id, &p.rights);
        let home = homes.first().cloned().unwrap_or_else(|| FIRST_HOME.to_owned());
        let pj = crate::presence::person_json(&m, p, &home, crate::presence::Seen::Full, Some(active))?;
        let rights = crate::building::rights_in(&m, p, &home).unwrap_or_default();
        let mut v = json!({ "person": pj, "rights": rights, "region": p.region });
        if crate::chat::gate::has_chat(core, &m, &home, &p.id) {
            v["chat"] = json!(true);
        }
        if let Some(h) = homes.first() {
            v["home"] = json!(h);
            v["homes"] = json!(homes.len());
        }
        if m.building.on {
            v["use"] = json!("building");
            let r = m.building.installation(&p.id);
            if r > Right::None {
                v["installation"] = json!(r);
            }
        }
        v
    };
    if let Some(e) = expires {
        v["expires"] = json!(format_rfc3339(e));
    }
    if core.homes.lock().on.contains(person) {
        v["multihome"] = json!(true);
    }
    Some(v)
}

#[derive(Deserialize)]
struct SafeMode {
    on: bool,
}

async fn safe_mode(State(core): St, Auth(p): Auth, Body(b): Body<SafeMode>) -> R {
    p.need_installation(Right::Administer)?;
    let mut op = crate::ops::Op::new("safe_mode", p.cause(), Some(p.person.clone()));
    core.set_safe_mode(b.on).await?;
    op.finish(
        "done",
        Some(if b.on {
            "every module and rule is off".into()
        } else {
            "modules and rules are on again".into()
        }),
        None,
    );
    let j = op.json();
    lock(&core.ops).insert(op);
    core.bus
        .send(Topic::System, system_json(&core, Asker::Installation, None));
    accepted(j)
}

// ------------------------------------------------------------------ session

async fn session(
    State(core): St,
    Peer(peer): Peer,
    PostQuantum(pq): PostQuantum,
    FromAway(away): FromAway,
    crate::app_link::LinkMark(linked): crate::app_link::LinkMark,
    Auth(p): Auth,
) -> R {
    let (exp, link) = lock(&core.tokens)
        .values()
        .find(|t| t.id == p.token)
        .map(|t| (t.expires, (t.kind == crate::homes::KIND).then(|| t.name.clone())))
        .unwrap_or_default();
    let mut v = session_json(&core, &p.person, exp).ok_or_else(ApiError::unauthorized)?;
    // A token acts in the home it was made in.
    if !p.is_person() {
        v["home"] = json!(p.home);
    }
    // In a building the rights are those of the request's home.
    if p.building {
        v["rights"] = json!(p.rights);
    }
    // Chat in the request's home, for a person's session only.
    let chat = p.is_person() && {
        let m = lock(&core.model);
        crate::chat::gate::has_chat(&core, &m, &p.home, &p.person)
    };
    if let Some(o) = v.as_object_mut() {
        if chat {
            o.insert("chat".into(), json!(true));
        } else {
            o.remove("chat");
        }
    }
    v["home_network"] = json!(peer.is_some_and(access::is_home_network));
    // Through the relay or a tunnel, where this machine's other ports are not.
    if away {
        v["from_away"] = json!(true);
    }
    // This very connection: null where no TLS of the home's was crossed.
    v["post_quantum"] = json!(pq);
    // Over the app's link: a paired phone.
    if linked.is_some() {
        v["linked"] = json!(true);
    }
    // A browser of the person sends where it is while they let it.
    if lock(&core.model).presence.home(&p.home).is_some_and(|hp| {
        hp.settings
            .get(&p.person)
            .is_some_and(|s| s.tracking && s.own_location)
    }) {
        v["own_location"] = json!(true);
    }
    // Every group of the home the person is in, for the home screen's
    // conditions for a group.
    v["groups"] = {
        let m = lock(&core.model);
        let s = crate::groups::scope(&m, &p.home);
        json!(
            m.groups
                .all_of(&s, &p.person)
                .iter()
                .map(|g| g.id.as_str())
                .collect::<Vec<_>>()
        )
    };
    if let Some(home) = link {
        // Through a link: the link's rights, narrowed to seeing and controlling.
        v["rights"] = json!(p.rights);
        v["link"] = json!(home);
        if let Some(o) = v.as_object_mut() {
            o.remove("multihome");
        }
    }
    ok(v)
}

#[derive(Deserialize)]
struct SignIn {
    user: String,
    password: String,
    code: Option<String>,
    device_name: Option<String>,
}

/// The keys sign-in failures are counted under: the user name and the
/// network. A name of this installation's people has an entry nothing else
/// pushes out; any other name is counted as such a name is, by its hash
/// alone ([`access::Key`]).
fn attempt_keys(user: &str, known: bool, from: access::Origin) -> Vec<access::Key> {
    let name = if known {
        access::Key::User(user.to_owned())
    } else {
        access::Key::Unknown(user.to_owned())
    };
    vec![name, access::Key::From(access::Kind::SignIn, from)]
}

pub(crate) fn too_many(wait: i64) -> ApiError {
    let mut e = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_attempts",
        "too many failed sign-ins; wait and try again",
    );
    e.retry_after_s = Some(wait);
    e
}

fn person_cause(person: &str) -> Cause {
    Cause {
        by: CauseBy::Person,
        id: Some(person.to_owned()),
        parent: None,
    }
}

/// A turn at the work a password takes ([`access::Passwords`]), or
/// `too_many_attempts` when too many wait.
pub(crate) async fn password_turn(core: &Core, asker: access::Asker) -> Result<access::Turn, ApiError> {
    core.passwords.turn(asker).await.ok_or_else(|| {
        let mut e = too_many(access::TURN_RETRY_S);
        e.message = "too many passwords are being checked; try again in a moment".into();
        e
    })
}

/// A turn at checking a password whose failures count under `keys`. They
/// are looked at before the wait, and again once it is the turn: those
/// ahead may have failed meanwhile.
async fn turn_to_try(
    core: &Core,
    asker: access::Asker,
    keys: &[access::Key],
) -> Result<access::Turn, ApiError> {
    let open = || match lock(&core.attempts).wait_s(keys, now_ms()) {
        Some(wait) => Err(too_many(wait)),
        None => Ok(()),
    };
    open()?;
    let turn = password_turn(core, asker).await?;
    open()?;
    Ok(turn)
}

/// Whether `password` is the person's. The hash is read from the
/// database, never kept in memory.
async fn password_is(
    core: &Core,
    turn: &access::Turn,
    person: &str,
    password: &str,
) -> Result<bool, ApiError> {
    let id = person.to_owned();
    let stored: Option<String> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT password_hash FROM person WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await?;
    // A person without a sign-in has no password, and none is theirs.
    let Some(stored) = stored.filter(|s| !s.is_empty()) else {
        return Ok(false);
    };
    Ok(turn.verify(password, stored).await)
}

/// A signed-in person's own password, asked again before a change to how
/// they sign in; wrong ones count with the sign-in's failures. The turn is
/// given back for the hash of a new one.
async fn check_current_password(
    core: &Core,
    p: &Principal,
    password: Option<&str>,
) -> Result<access::Turn, ApiError> {
    let pw =
        password.ok_or_else(|| ApiError::invalid("/current_password", "your current password is needed"))?;
    let user = lock(&core.model)
        .people
        .get(&p.person)
        .and_then(|x| x.user.clone())
        .ok_or_else(ApiError::unauthorized)?;
    let keys = [access::Key::User(user)];
    let turn = turn_to_try(core, access::Asker::Person(p.person.clone()), &keys).await?;
    if !password_is(core, &turn, &p.person, pw).await? {
        lock(&core.attempts).failed(&keys, now_ms());
        return Err(ApiError::invalid(
            "/current_password",
            "the current password is wrong",
        ));
    }
    Ok(turn)
}

/// How a second step's code was taken.
enum Taken {
    Code,
    /// A recovery code, which ended; how many are left.
    Recovery(usize),
    No,
}

/// Takes `code` as the person's second step at `now`: a code of the app,
/// each once, or a recovery code, which then ends. One call on the writer
/// thread, so that a code cannot be taken twice at once.
async fn take_code(core: &Core, person: &str, code: &str, now: i64) -> Result<Taken, ApiError> {
    let (person, code) = (person.to_owned(), code.to_owned());
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let set_at: Option<i64> = dbs
                .home
                .query_row(
                    "SELECT set_at FROM second_step WHERE person = ?1",
                    params![person],
                    |r| r.get(0),
                )
                .ok();
            let Some(set_at) = set_at else {
                return Ok(Taken::No);
            };
            let row: Option<(Vec<u8>, String, i64)> = dbs
                .secrets
                .query_row(
                    "SELECT secret, recovery, last_step FROM second_step WHERE person = ?1 AND set_at = ?2",
                    params![person, set_at],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            let Some((secret, recovery, last)) = row else {
                return Ok(Taken::No);
            };
            if access::is_totp_code(&code) {
                let Some(step) = access::check_totp(&secret, &code, now, last) else {
                    return Ok(Taken::No);
                };
                dbs.secrets
                    .execute(
                        "UPDATE second_step SET last_step = ?1 WHERE person = ?2",
                        params![step, person],
                    )
                    .map_err(e)?;
                return Ok(Taken::Code);
            }
            let Some(hash) = access::recovery_hash(&code) else {
                return Ok(Taken::No);
            };
            let mut left: Vec<String> = serde_json::from_str(&recovery).unwrap_or_default();
            let Some(i) = left.iter().position(|h| *h == hash) else {
                return Ok(Taken::No);
            };
            left.remove(i);
            dbs.secrets
                .execute(
                    "UPDATE second_step SET recovery = ?1 WHERE person = ?2",
                    params![serde_json::to_string(&left).unwrap_or_default(), person],
                )
                .map_err(e)?;
            Ok(Taken::Recovery(left.len()))
        })
        .await
        .map_err(ApiError::internal)
}

async fn sign_in(
    State(core): St,
    Peer(peer): Peer,
    PostQuantum(pq): PostQuantum,
    AttemptsFrom(from): AttemptsFrom,
    headers: HeaderMap,
    Body(b): Body<SignIn>,
) -> R {
    let user = b.user.trim().to_lowercase();
    let found = {
        let m = lock(&core.model);
        m.people
            .values()
            .find(|p| p.user.as_deref() == Some(user.as_str()))
            .map(|p| p.id.clone())
    };
    let known = found.is_some();
    let keys = attempt_keys(&user, known, from);
    // Held until the attempt is counted, the second step's code too.
    let turn = turn_to_try(&core, access::Asker::Visitor(from), &keys).await?;
    let now = now_ms();
    let good = match &found {
        Some(id) => password_is(&core, &turn, id, &b.password).await.unwrap_or(false),
        None => {
            // Spend the same time as a real check.
            let _ = turn.hash(&b.password).await;
            false
        }
    };
    let Some(person) = found.filter(|_| good) else {
        lock(&core.attempts).failed(&keys, now);
        // The typed name only when it is one of the installation's: any
        // other text may be a password typed in the wrong field.
        let (named, text) = if known {
            (Some(user.as_str()), format!("a sign-in as {user} failed"))
        } else {
            (
                None,
                "a sign-in with a user name the installation does not have failed".to_owned(),
            )
        };
        core.activity(
            "person",
            None,
            None,
            None,
            named,
            None,
            Some("failed"),
            None,
            Some(text),
        );
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "the user name or password is wrong",
        ));
    };
    // The password is right: the person's hours and network, then the
    // second step. A failure is counted only for a wrong code, and the count
    // starts again only when everything was right.
    let (refused, second_step) = {
        let m = lock(&core.model);
        let p = m.people.get(&person).ok_or_else(ApiError::unauthorized)?;
        // In the time zone of the home the person lands in.
        let own = crate::installation::own_home(&m, &p.id, &p.rights);
        (
            access::refusal(&p.rights, m.tz_of(&own), peer, now),
            p.second_step,
        )
    };
    if let Some(r) = refused {
        let why = match &r {
            Refusal::OutsideHours { .. } => "outside the hours their rights apply",
            Refusal::HomeNetworkOnly => "not from the home's network",
        };
        core.activity(
            "person",
            None,
            None,
            None,
            None,
            None,
            Some("failed"),
            Some(&person_cause(&person)),
            Some(format!("a sign-in was refused: {why}")),
        );
        return Err(ApiError::refused(r));
    }
    if second_step {
        let Some(code) = b.code.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
            let mut e = ApiError::new(
                StatusCode::UNAUTHORIZED,
                "second_step_needed",
                "the code of the second step is needed",
            );
            e.field = Some("/code".into());
            return Err(e);
        };
        match take_code(&core, &person, code, now).await? {
            Taken::Code => {}
            Taken::Recovery(left) => {
                core.activity(
                    "person",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("confirmed"),
                    Some(&person_cause(&person)),
                    Some(format!("a recovery code was used; {left} left")),
                );
            }
            Taken::No => {
                lock(&core.attempts).failed(&keys, now);
                core.activity(
                    "person",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("failed"),
                    Some(&person_cause(&person)),
                    Some("a sign-in failed: the second step's code was wrong".into()),
                );
                let mut e = ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "the code is wrong");
                e.field = Some("/code".into());
                return Err(e);
            }
        }
    }
    lock(&core.attempts).succeeded(&keys);
    drop(turn);
    core.activity(
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&person_cause(&person)),
        Some("signed in".into()),
    );
    start_session(&core, &person, device_name(&headers, b.device_name), pq).await
}

// ------------------------------------------------------------------ the second step

/// Changes to how a person signs in, and every credential made (a token, an
/// assistant's connection, a calendar app password or feed, a person's
/// sign-in), are made from a signed-in browser or device, never with a
/// tool's token: one made with it could reach further than the token does,
/// and outlive it.
pub(crate) fn need_session(p: &Principal) -> Result<(), ApiError> {
    if p.kind == "signed_in_device" {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "this is done from a signed-in browser or device, not with a token",
        ))
    }
}

/// Refuses a phone, then a tool's token, what sets a user name or a
/// password.
fn makes_a_sign_in(p: &Principal) -> Result<(), ApiError> {
    if p.kind == crate::app_link::KIND {
        return Err(ApiError::forbidden("a phone makes no other credentials"));
    }
    need_session(p)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepStart {
    current_password: String,
}

async fn second_step_start(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<StepStart>,
) -> R {
    need_session(&p)?;
    if p.person != id {
        return Err(ApiError::forbidden("you may set up only your own second step"));
    }
    let (user, home, set) = {
        let m = lock(&core.model);
        let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        let user = x
            .user
            .clone()
            .ok_or_else(|| ApiError::conflict("this person does not sign in"))?;
        (user, m.meta.name.clone(), x.second_step)
    };
    if set {
        return Err(ApiError::conflict(
            "a second step is set already; turn it off first",
        ));
    }
    check_current_password(&core, &p, Some(&b.current_password)).await?;
    let secret = access::new_totp_secret()?;
    let expires = now_ms() + access::ENROL_MS;
    let answer = json!({
        "secret": access::base32(&secret),
        "address": access::otpauth(&secret, &user, &home),
        "expires": format_rfc3339(expires),
    });
    lock(&core.enrolling).insert(
        id,
        access::Enrolling {
            secret,
            expires,
            tries: 0,
        },
    );
    created(answer)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepConfirm {
    code: String,
}

async fn second_step_confirm(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<StepConfirm>,
) -> R {
    need_session(&p)?;
    if p.person != id {
        return Err(ApiError::forbidden("you may set up only your own second step"));
    }
    let now = now_ms();
    let (secret, step) = {
        let mut all = lock(&core.enrolling);
        all.retain(|_, e| e.expires >= now);
        let e = all
            .get_mut(&id)
            .ok_or_else(|| ApiError::conflict("start setting up the second step first"))?;
        match access::check_totp(&e.secret, &b.code, now, 0) {
            Some(step) => (e.secret.clone(), step),
            None => {
                e.tries += 1;
                if e.tries >= access::ENROL_TRIES {
                    all.remove(&id);
                }
                return Err(ApiError::invalid("/code", "the code is wrong"));
            }
        }
    };
    lock(&core.enrolling).remove(&id);
    let (shown, hashes) = access::new_recovery_codes()?;
    let (id2, by) = (id.clone(), p.person.clone());
    let recovery = serde_json::to_string(&hashes).unwrap_or_default();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.secrets
                .execute(
                    "INSERT OR REPLACE INTO second_step (person, set_at, secret, recovery, last_step)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id2, now, secret, recovery, step],
                )
                .map_err(e)?;
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO second_step (person, set_at) VALUES (?1, ?2)",
                    params![id2, now],
                )
                .map_err(e)?;
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                "person.second_step_on",
                Some(&id2),
                None,
                None,
            )
        })
        .await?;
    if let Some(x) = lock(&core.model).people.get_mut(&id) {
        x.second_step = true;
    }
    core.activity(
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&person_cause(&id)),
        Some("turned on the second step for signing in".into()),
    );
    ok(json!({ "recovery_codes": shown }))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StepOff {
    current_password: Option<String>,
}

async fn second_step_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>, Raw(body): Raw) -> R {
    need_session(&p)?;
    let own = p.person == id;
    if !own && p.building {
        p.need_installation(Right::Administer)?;
    } else if !own && !p.is_admin() {
        return Err(ApiError::forbidden(
            "only the person or an administrator may turn it off",
        ));
    }
    let b: StepOff = if body.iter().all(u8::is_ascii_whitespace) {
        StepOff::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::invalid("", e.to_string()))?
    };
    let name = {
        let m = lock(&core.model);
        let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        if !x.second_step {
            return Err(ApiError::not_found("second step"));
        }
        x.name.clone()
    };
    if own {
        check_current_password(&core, &p, b.current_password.as_deref()).await?;
    }
    let (id2, by, core2) = (id.clone(), p.person.clone(), core.clone());
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.secrets
                .execute("DELETE FROM second_step WHERE person = ?1", params![id2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM second_step WHERE person = ?1", params![id2])
                .map_err(e)?;
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                crate::chat::person::SECOND_STEP_OFF,
                Some(&id2),
                None,
                None,
            )?;
            // Someone else's: kept in the person's chat settings until they
            // acknowledge it.
            crate::chat::person::keep_reset(&dbs.home, &core2.model, &id2, &by)
        })
        .await?;
    if let Some(x) = lock(&core.model).people.get_mut(&id) {
        x.second_step = false;
    }
    lock(&core.enrolling).remove(&id);
    let text = if own {
        "turned off the second step for signing in".to_owned()
    } else {
        format!("turned off the second step of {name}")
    };
    core.activity(
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&p.cause()),
        Some(text),
    );
    no_content()
}

async fn sign_out(State(core): St, headers: HeaderMap) -> R {
    if let Some(secret) = cookie_secret(&headers) {
        let hash = access::hash_secret(&secret);
        let ended = lock(&core.tokens).remove(&hash);
        if let Some(t) = ended {
            let id = t.id;
            core.db.post(move |dbs| {
                let _ = dbs.home.execute("DELETE FROM token WHERE id = ?1", params![id]);
            });
            core.access_changed();
        }
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

// ------------------------------------------------------------------ people

/// Whether a person is one of the request's home's people: everyone in a
/// household; in a building its members, and the asker.
pub(crate) fn of_home(m: &Model, p: &Principal, id: &str) -> bool {
    !m.building.on || id == p.person || m.building.membership(&p.home, id).is_some()
}

/// Whether `GET /people` lists a person to the asker (`panel`: the asker is
/// a wall panel's own person): by what of their presence the asker sees,
/// or named by a calendar to one who learns a calendar's people. A wish's
/// answer names only these.
pub(crate) fn listed(m: &Model, p: &Principal, panel: bool, id: &str) -> bool {
    let Some(x) = m.people.get(id) else {
        return false;
    };
    of_home(m, p, id)
        && (crate::presence::person_json(m, x, &p.home, crate::presence::seen(m, &p.home, p, id), None)
            .is_some()
            || crate::calendars::kids::named(m, p, panel, id))
}

async fn people(State(core): St, Auth(p): Auth) -> R {
    // A wall panel's own person, for everyone: no event or item is for them.
    let panels = crate::panels::people_of(&core, &p.home).await;
    let ids: Vec<String> = {
        let m = lock(&core.model);
        m.people
            .keys()
            .filter(|id| of_home(&m, &p, id))
            .cloned()
            .collect()
    };
    // Active now and last active: for the person and administrators.
    let active: BTreeMap<String, Json> = ids
        .iter()
        .filter(|id| p.is_admin() || **id == p.person)
        .map(|id| (id.clone(), crate::presence::active_json(&core, id)))
        .collect();
    let panel = panels.contains(&p.person);
    let m = lock(&core.model);
    let list: Vec<Json> = ids
        .iter()
        .filter_map(|id| m.people.get(id))
        .filter_map(|x| {
            let seen = crate::presence::seen(&m, &p.home, &p, &x.id);
            let mut v = match crate::presence::person_json(&m, x, &p.home, seen, active.get(&x.id).cloned()) {
                Some(v) => v,
                // Named by a calendar the asker sees, to one who lives here or a
                // wall panel: who they are, no presence.
                None if crate::calendars::kids::named(&m, &p, panel, &x.id) => {
                    crate::presence::named_json(&m, x)
                }
                None => return None,
            };
            if panels.contains(&x.id) {
                v["panel"] = json!(true);
            }
            // A child of the home: a wall panel's wish card asks which child wishes.
            if crate::calendars::kids::is_child(&m, &p.home, &x.id) {
                v["child"] = json!(true);
            }
            Some(v)
        })
        .collect();
    ok(json!(list))
}

/// A person's rights as the API takes them: their hours, and at most
/// [`crate::model::MAX_DEVICE_RIGHTS`] single devices.
fn check_rights(r: &Rights, at: &str) -> Result<(), ApiError> {
    if r.devices.len() > crate::model::MAX_DEVICE_RIGHTS {
        return Err(ApiError::invalid(
            format!("{at}/devices"),
            format!("at most {} devices", crate::model::MAX_DEVICE_RIGHTS),
        ));
    }
    if let Some(v) = &r.valid {
        v.check(&format!("{at}/valid"))
            .map_err(|(field, msg)| ApiError::invalid(field, msg))?;
    }
    Ok(())
}

fn check_colour(c: Option<&String>) -> Result<(), ApiError> {
    match c {
        Some(c) if !crate::presence::is_colour(c) => {
            Err(ApiError::invalid("/colour", "one of the twelve colours"))
        }
        _ => Ok(()),
    }
}

/// The rights of a person without a sign-in: none.
fn no_rights() -> Rights {
    Rights {
        home: Right::None,
        ..Default::default()
    }
}

/// A person's id from their user name or, without one, from their name.
fn new_person_id(m: &Model, base: &str) -> String {
    let slug = homesm_base::ids::slug(base, 30);
    if slug.is_empty() {
        return homesm_base::ids::new("u_");
    }
    let first = format!("u_{slug}");
    if !m.people.contains_key(&first) {
        return first;
    }
    (2..1000)
        .map(|n| format!("u_{slug}_{n}"))
        .find(|id| !m.people.contains_key(id))
        .unwrap_or_else(|| homesm_base::ids::new("u_"))
}

async fn person_add(State(core): St, Auth(p): Auth, Body(b): Body<PersonNew>) -> R {
    p.need_admin()?;
    // No person with a sign-in by a phone (app_link.rs) or a tool's token.
    if b.user.is_some() || b.password.is_some() {
        makes_a_sign_in(&p)?;
    }
    let name = check_name("/name", &b.name)?;
    check_colour(b.colour.as_ref())?;
    let sign_in = match (&b.user, &b.password) {
        (Some(u), Some(pw)) => {
            check_user(u)?;
            check_password("/password", pw)?;
            Some((u.clone(), pw.clone()))
        }
        (None, None) => None,
        (Some(_), None) => return Err(ApiError::invalid("/password", "a user name needs a password")),
        (None, Some(_)) => return Err(ApiError::invalid("/user", "a password needs a user name")),
    };
    let (groups, scope) = {
        let m = lock(&core.model);
        (
            crate::groups::check_groups(&m, &p.home, &b.groups)?,
            crate::groups::scope(&m, &p.home),
        )
    };
    let rights = match (&sign_in, b.rights) {
        (Some(_), Some(r)) => r,
        // In a group: nothing besides the group's, unless given.
        (Some(_), None) if !groups.is_empty() => no_rights(),
        (Some(_), None) => Rights {
            home: Right::Control,
            ..Default::default()
        },
        (None, Some(r)) if r != no_rights() && r.widest() > Right::None => {
            return Err(ApiError::invalid(
                "/rights",
                "a person without a sign-in has no rights: give them a user name and a password first",
            ));
        }
        (None, _) => no_rights(),
    };
    check_rights(&rights, "/rights")?;
    {
        let m = lock(&core.model);
        crate::chat::rights::check(&m, &crate::groups::scope(&m, &p.home), &rights, "/rights")?;
    }
    // Before the limits and the names taken, which are looked at last.
    let hash = match &sign_in {
        Some((_, pw)) => Some(
            password_turn(&core, access::Asker::Person(p.person.clone()))
                .await?
                .hash(pw)
                .await?,
        ),
        None => None,
    };
    let building = lock(&core.model).building.on;
    if building {
        let m = lock(&core.model);
        check_rights_in_home(&m, &rights, &p.home)?;
        let members = m.building.members_of(&p.home).len();
        if members >= crate::building::MAX_MEMBERS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!(
                    "a home of a building has at most {} members",
                    crate::building::MAX_MEMBERS
                ),
            ));
        }
        let signing_in = m.people.values().filter(|x| x.user.is_some()).count();
        if sign_in.is_some() && signing_in >= crate::building::MAX_PEOPLE {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!(
                    "a building has at most {} people who sign in",
                    crate::building::MAX_PEOPLE
                ),
            ));
        }
        // The building's administrators see no more inside a flat once it is
        // occupied: its first member runs it.
        let group_rights = crate::groups::rights_of(&m.groups, &groups);
        let eff = crate::groups::effective(&rights, group_rights.as_ref(), sign_in.is_some());
        if m.building.kind(&p.home) == crate::building::Kind::Residence
            && members == 0
            && !(eff.is_admin() && eff.valid.is_none())
        {
            return Err(ApiError::invalid(
                "/rights",
                "the first member of a flat is its administrator, at all hours, with a sign-in",
            ));
        }
    }
    let id = {
        let m = lock(&core.model);
        // A household's limit. A building holds its own, checked above: 20
        // members a home and 500 people with a sign-in.
        if !m.building.on && m.people.len() >= crate::presence::MAX_PEOPLE {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!("a home has at most {} people", crate::presence::MAX_PEOPLE),
            ));
        }
        match &sign_in {
            Some((u, _)) => {
                let id = format!("u_{}", homesm_base::ids::slug(u, 30));
                if m.people.values().any(|x| x.user.as_deref() == Some(u.as_str()))
                    || m.people.contains_key(&id)
                {
                    return Err(ApiError::conflict("this user name is taken"));
                }
                id
            }
            None => new_person_id(&m, &name),
        }
    };
    let none = no_rights();
    let (id2, name2, user2, rj, by, colour2) = (
        id.clone(),
        name.clone(),
        sign_in.as_ref().map(|(u, _)| u.clone()),
        // In a building a person's rights are their memberships'.
        serde_json::to_string(if building { &none } else { &rights }).unwrap_or_default(),
        p.person.clone(),
        b.colour.clone(),
    );
    let (groups2, scope2) = (groups.clone(), scope.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, user, password_hash, rights, created, colour) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id2, name2, user2, hash, rj, now_ms(), colour2],
                )
                .map_err(|e| e.to_string())?;
            if !groups2.is_empty() {
                crate::groups::write_member(&dbs.home, &scope2, &id2, &groups2)?;
            }
            crate::changes::record(&dbs.home, Some(&by), "person.added", &id2, None)
        })
        .await?;
    // Someone whose rights have hours visits: a cleaner, a guest for a weekend.
    let visitor = rights.valid.is_some();
    let person = Person {
        id: id.clone(),
        name,
        user: sign_in.map(|(u, _)| u),
        rights: if building { none.clone() } else { rights.clone() },
        own: if building { none } else { rights.clone() },
        region: Default::default(),
        second_step: false,
        colour: b.colour,
        kids_name: None,
    };
    {
        let mut m = lock(&core.model);
        m.people.insert(id.clone(), person);
        m.groups.set(&scope, &id, &groups);
    }
    if building {
        crate::building::set_member(&core, &p.home, &id, rights).await?;
    }
    crate::presence::person_added(&core, &p.home, &id, visitor);
    crate::groups::changed(&core);
    let j = {
        let m = lock(&core.model);
        m.people
            .get(&id)
            .and_then(|x| crate::presence::person_json(&m, x, &p.home, crate::presence::Seen::Full, None))
            .ok_or_else(|| ApiError::internal("the person vanished"))?
    };
    core.bus
        .send(Topic::Presence { home: p.home.clone() }, Json::Null);
    created(j)
}

/// In a building, the rights of a membership name only its home's places
/// and devices.
fn check_rights_in_home(m: &Model, r: &Rights, home: &str) -> Result<(), ApiError> {
    if let Some(pl) = r.places.keys().find(|pl| m.place_home(pl) != Some(home)) {
        return Err(ApiError::invalid(
            format!("/rights/places/{pl}"),
            "not a place of this home",
        ));
    }
    if let Some(d) = r.devices.keys().find(|d| m.device_home(d) != Some(home)) {
        return Err(ApiError::invalid(
            format!("/rights/devices/{d}"),
            "not a device of this home",
        ));
    }
    Ok(())
}

async fn person_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let active = (p.is_admin() || p.person == id).then(|| crate::presence::active_json(&core, &id));
    let m = lock(&core.model);
    let x = m
        .people
        .get(&id)
        .filter(|_| of_home(&m, &p, &id))
        .ok_or_else(|| ApiError::not_found("person"))?;
    let seen = crate::presence::seen(&m, &p.home, &p, &id);
    crate::presence::person_json(&m, x, &p.home, seen, active)
        .map(ok)
        .unwrap_or_else(|| Err(ApiError::forbidden("you may not see this person")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonChange {
    name: Option<String>,
    /// What the children call the person; null or empty takes it away.
    #[serde(default, deserialize_with = "present")]
    kids_name: Option<Json>,
    colour: Option<String>,
    home: Option<bool>,
    asleep: Option<bool>,
    rights: Option<Rights>,
    /// The groups of the home to be in from now on; empty: in none.
    groups: Option<Vec<String>>,
    user: Option<String>,
    password: Option<String>,
    current_password: Option<String>,
}

fn admins_left(m: &Model, without: &str) -> usize {
    m.people
        .values()
        .filter(|x| x.id != without && x.rights.is_admin())
        .count()
}

/// Administrators besides `without` whose rights apply at all hours, so
/// the home can always be reached.
fn admins_at_all_hours(m: &Model, without: &str) -> usize {
    m.people
        .values()
        .filter(|x| x.id != without && x.rights.is_admin() && x.rights.valid.is_none())
        .count()
}

async fn person_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<PersonChange>,
) -> R {
    let own = p.person == id;
    if !p.is_admin() && !own {
        return Err(ApiError::forbidden("you may change only yourself"));
    }
    // No password and no user name by a phone (app_link.rs) or a tool's token.
    if b.user.is_some() || b.password.is_some() {
        makes_a_sign_in(&p)?;
    }
    let name = b.name.as_ref().map(|n| check_name("/name", n)).transpose()?;
    let kids_name = b.kids_name.as_ref().map(check_kids_name).transpose()?;
    check_colour(b.colour.as_ref())?;
    if (b.rights.is_some() || b.groups.is_some()) && !p.is_admin() {
        return Err(ApiError::forbidden("only an administrator may change rights"));
    }
    if b.home == Some(false) && b.asleep == Some(true) {
        return Err(ApiError::invalid("/asleep", "asleep is at home"));
    }
    // Giving a person without a sign-in one: a user name with a password.
    let grant = {
        let m = lock(&core.model);
        let x = m
            .people
            .get(&id)
            .filter(|_| of_home(&m, &p, &id))
            .ok_or_else(|| ApiError::not_found("person"))?;
        let grant = match (&b.user, x.user.is_some()) {
            (Some(_), true) => return Err(ApiError::invalid("/user", "this person signs in already")),
            (Some(u), false) => {
                p.need_admin()?;
                check_user(u)?;
                if b.password.is_none() {
                    return Err(ApiError::invalid("/password", "a user name needs a password"));
                }
                if m.people.values().any(|o| o.user.as_deref() == Some(u.as_str())) {
                    return Err(ApiError::conflict("this user name is taken"));
                }
                Some(u.clone())
            }
            (None, false) if b.password.is_some() => {
                return Err(ApiError::invalid("/user", "a password needs a user name"));
            }
            (None, _) => None,
        };
        let signs_in = x.user.is_some() || grant.is_some();
        if let Some(r) = &b.rights {
            check_rights(r, "/rights")?;
            crate::chat::rights::check(&m, &crate::groups::scope(&m, &p.home), r, "/rights")?;
            if !signs_in && r.widest() > Right::None {
                return Err(ApiError::invalid(
                    "/rights",
                    "a person without a sign-in has no rights: give them a user name and a password first",
                ));
            }
            if m.building.on {
                check_rights_in_home(&m, r, &p.home)?;
            }
        }
        let scope = crate::groups::scope(&m, &p.home);
        let to = match &b.groups {
            Some(list) => Some(crate::groups::check_groups(&m, &p.home, list)?),
            None => None,
        };
        if let Some(to) = &to {
            crate::groups::keeps_a_host(&m, &scope, &id, to)?;
        }
        if b.rights.is_some() || b.groups.is_some() {
            // What the person would have with their group: the home keeps an
            // administrator at all hours.
            let own = b.rights.clone().unwrap_or_else(|| {
                if m.building.on {
                    m.building
                        .membership(&p.home, &id)
                        .map(|x| x.own.clone())
                        .unwrap_or_default()
                } else {
                    x.own.clone()
                }
            });
            let ids = to.clone().unwrap_or_else(|| m.groups.ids_of(&scope, &id));
            let gr = crate::groups::rights_of(&m.groups, &ids);
            let r = crate::groups::effective(&own, gr.as_ref(), signs_in);
            if m.building.on {
                if crate::building::leaves_no_admin(&m, &p.home, &id, Some(&r)) {
                    return Err(ApiError::conflict(
                        "an occupied flat keeps an administrator at all hours",
                    ));
                }
            } else if !r.is_admin() && admins_left(&m, &id) == 0 {
                return Err(ApiError::conflict("the home needs at least one administrator"));
            }
            if !m.building.on && !(r.is_admin() && r.valid.is_none()) && admins_at_all_hours(&m, &id) == 0 {
                return Err(ApiError::conflict(
                    "the home needs at least one administrator at all hours",
                ));
            }
        }
        if (b.home.is_some() || b.asleep.is_some())
            && !m
                .presence
                .home(&p.home)
                .and_then(|hp| hp.settings.get(&id))
                .is_none_or(|s| s.tracking)
        {
            return Err(crate::presence::presence_off(&x.name));
        }
        grant
    };
    let password_set = b.password.is_some();
    let mut new_hash = None;
    if let Some(pw) = &b.password {
        check_password("/password", pw)?;
        let turn = if own {
            check_current_password(&core, &p, b.current_password.as_deref()).await?
        } else {
            password_turn(&core, access::Asker::Person(p.person.clone())).await?
        };
        new_hash = Some(turn.hash(pw).await?);
    }
    let rights_changed = b.rights.is_some() || grant.is_some() || b.groups.is_some();
    let (building, scope) = {
        let m = lock(&core.model);
        (m.building.on, crate::groups::scope(&m, &p.home))
    };
    let name_or_colour = b.name.is_some() || b.colour.is_some() || kids_name.is_some();
    let kids2 = kids_name.clone();
    let (id2, name2, rights2, colour2, user2, by) = (
        id.clone(),
        name.clone(),
        b.rights.clone().filter(|_| !building),
        b.colour.clone(),
        grant.clone(),
        p.person.clone(),
    );
    // The groups asked for, checked above, in the home's order.
    let groups_to = match &b.groups {
        Some(l) => Some(crate::groups::check_groups(&lock(&core.model), &p.home, l)?),
        None => None,
    };
    let (group2, group2b, scope2) = (groups_to.clone(), groups_to, scope.clone());
    let (core3, asking) = (core.clone(), p.token.clone());
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "person", &id2);
            // A person's name, colour and rights are the changes made most:
            // their statements are prepared once.
            if let Some(n) = &name2 {
                crate::db::exec_cached(
                    &dbs.home,
                    "UPDATE person SET name = ?1 WHERE id = ?2",
                    params![n, id2],
                )
                .map_err(|e| e.to_string())?;
            }
            if let Some(c) = &colour2 {
                crate::db::exec_cached(
                    &dbs.home,
                    "UPDATE person SET colour = ?1 WHERE id = ?2",
                    params![c, id2],
                )
                .map_err(|e| e.to_string())?;
            }
            if let Some(k) = &kids2 {
                dbs.home
                    .execute("UPDATE person SET kids_name = ?1 WHERE id = ?2", params![k, id2])
                    .map_err(|e| e.to_string())?;
            }
            if let Some(r) = &rights2 {
                crate::db::exec_cached(
                    &dbs.home,
                    "UPDATE person SET rights = ?1 WHERE id = ?2",
                    params![serde_json::to_string(r).unwrap_or_default(), id2],
                )
                .map_err(|e| e.to_string())?;
            }
            if let Some(u) = &user2 {
                dbs.home
                    .execute("UPDATE person SET user = ?1 WHERE id = ?2", params![u, id2])
                    .map_err(|e| e.to_string())?;
            }
            if let Some(h) = &new_hash {
                // The sessions opened with the password before it end with
                // it, but the one that asks: first, so that none is left
                // when the new hash is written.
                dbs.home
                    .execute(
                        "DELETE FROM token WHERE person = ?1 AND kind = 'signed_in_device' AND id <> ?2",
                        params![id2, asking],
                    )
                    .map_err(|e| e.to_string())?;
                dbs.home
                    .execute(
                        "UPDATE person SET password_hash = ?1 WHERE id = ?2",
                        params![h, id2],
                    )
                    .map_err(|e| e.to_string())?;
                // Who set it, the person or someone else; not undone. A
                // person's chat settings read it when someone else did.
                crate::db::record_change(
                    &dbs.home,
                    Some(&by),
                    crate::chat::person::PASSWORD_SET,
                    Some(&id2),
                    None,
                    None,
                )?;
                crate::chat::person::keep_reset(&dbs.home, &core3.model, &id2, &by)?;
            }
            if let Some(g) = &group2 {
                crate::groups::write_member(&dbs.home, &scope2, &id2, g)?;
            }
            crate::changes::record(&dbs.home, Some(&by), "person.changed", &id2, before)
        })
        .await?;
    if password_set {
        // Whoever knew the old password, or holds a cookie made with it, is
        // out at once, their open event connections too. Tools' tokens,
        // paired phones and assistants were not made with the password.
        lock(&core.tokens).retain(|_, t| t.person != id || t.kind != "signed_in_device" || t.id == p.token);
        core.access_changed();
    }
    let mut renamed = false;
    {
        let mut m = lock(&core.model);
        let person = m
            .people
            .get_mut(&id)
            .ok_or_else(|| ApiError::not_found("person"))?;
        if let Some(n) = name {
            renamed = person.name != n;
            person.name = n;
        }
        if let Some(c) = b.colour {
            person.colour = Some(c);
        }
        if let Some(k) = kids_name {
            person.kids_name = k;
        }
        if let Some(r) = b.rights.clone().filter(|_| !building) {
            person.own = r;
        }
        if let Some(u) = grant {
            person.user = Some(u);
        }
        if let Some(g) = &group2b {
            m.groups.set(&scope, &id, g);
        }
    }
    if let Some(r) = b.rights.filter(|_| building) {
        crate::building::set_member(&core, &p.home, &id, r).await?;
    }
    if rights_changed {
        crate::groups::changed(&core);
    }
    // Open pages of the conversations that show the name show the new one.
    if renamed {
        crate::chat::members::renamed(&core, crate::chat::members::Named::Person, &id);
    }
    // Presence by hand: by whoever set it, as the activity log records.
    let by = crate::presence::By::Manual {
        person: Some(p.person.clone()),
    };
    let home = p.home.as_str();
    match (b.home, b.asleep) {
        (Some(false), _) => {
            crate::presence::set(&core, home, &id, crate::presence::Set::Away, by, p.cause())?;
        }
        (_, Some(true)) => {
            crate::presence::set(&core, home, &id, crate::presence::Set::Asleep, by, p.cause())?;
        }
        (Some(true), awake) => {
            crate::presence::set(
                &core,
                home,
                &id,
                crate::presence::Set::Home,
                by.clone(),
                p.cause(),
            )?;
            if awake == Some(false) {
                crate::presence::set(&core, home, &id, crate::presence::Set::Awake, by, p.cause())?;
            }
        }
        (None, Some(false)) => {
            crate::presence::set(&core, home, &id, crate::presence::Set::Awake, by, p.cause())?;
        }
        (None, None) => {}
    }
    if name_or_colour {
        core.bus.send(Topic::Presence { home: home.into() }, Json::Null);
    }
    let active = crate::presence::active_json(&core, &id);
    let m = lock(&core.model);
    let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
    let j = crate::presence::person_json(&m, x, &p.home, crate::presence::Seen::Full, Some(active))
        .ok_or_else(|| ApiError::not_found("person"))?;
    ok(j)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonDelete {
    #[serde(default)]
    chat_messages: Option<String>,
}

async fn person_delete(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<PersonDelete>,
) -> R {
    p.need_admin()?;
    let messages = crate::chat::gone::Messages::parse(q.chat_messages.as_deref())?;
    // What chat keeps of them where their messages stay: their name as it is
    // now, in each home whose chat they leave.
    let (name, colour, chat_homes) = {
        let m = lock(&core.model);
        let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        (
            x.name.clone(),
            crate::presence::colour(x),
            crate::chat::gone::homes_left(&m, &p.home),
        )
    };
    let building = {
        let m = lock(&core.model);
        if !m.people.contains_key(&id) || !of_home(&m, &p, &id) {
            return Err(ApiError::not_found("person"));
        }
        crate::groups::keeps_a_host(&m, &crate::groups::scope(&m, &p.home), &id, &[])?;
        if m.building.on {
            if m.building.membership(&p.home, &id).is_none() {
                return Err(ApiError::not_found("person"));
            }
            if crate::building::leaves_no_admin(&m, &p.home, &id, None) {
                return Err(ApiError::conflict(
                    "an occupied flat keeps an administrator at all hours",
                ));
            }
        } else if admins_left(&m, &id) == 0 {
            return Err(ApiError::conflict("the home needs at least one administrator"));
        }
        m.building.on
    };
    // What chat keeps of them is written before they go, so that a stop in
    // between leaves their name and their erase to go on.
    crate::chat::gone::ahead(&core, &chat_homes, &id, &name, &colour, messages, now_ms()).await;
    // In a building the membership ends; a person left with nothing goes.
    if building && !crate::building::end_membership(&core, &p.home, &id).await? {
        let by = p.person.clone();
        let id2 = id.clone();
        core.db
            .call(move |dbs| {
                crate::db::record_change(&dbs.home, Some(&by), "person.removed", Some(&id2), None, None)
            })
            .await?;
        core.bus
            .send(Topic::Presence { home: p.home.clone() }, Json::Null);
        crate::chat::gone::person(&core, &chat_homes, &id, &name, &colour, messages, now_ms()).await;
        return no_content();
    }
    remove_person(&core, &id, Some(&p.person)).await?;
    crate::chat::gone::person(&core, &chat_homes, &id, &name, &colour, messages, now_ms()).await;
    no_content()
}

/// Removes a person with everything that is theirs: tokens, sessions, the
/// second step, presence, links, the second step being set up.
pub(crate) async fn remove_person(core: &Arc<Core>, id: &str, by: Option<&str>) -> Result<(), ApiError> {
    let (id2, by) = (id.to_owned(), by.map(str::to_owned));
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "person", &id2);
            dbs.home
                .execute("DELETE FROM token WHERE person = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute("DELETE FROM person WHERE id = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            dbs.secrets
                .execute("DELETE FROM second_step WHERE person = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, by.as_deref(), "person.removed", &id2, before)
        })
        .await?;
    let sources: Vec<String> = {
        let m = lock(&core.model);
        m.presence
            .homes
            .values()
            .filter_map(|hp| hp.settings.get(id))
            .flat_map(|s| s.sources.iter().map(|(d, _)| d.clone()))
            .collect()
    };
    {
        let mut m = lock(&core.model);
        m.people.remove(id);
        // Their own chat settings went with their row (ON DELETE CASCADE).
        m.chat.people.remove(id);
        m.groups.person_gone(id);
        m.menus.person_gone(id);
    }
    lock(&core.tokens).retain(|_, t| t.person != id);
    crate::presence::person_removed(core, id);
    for d in sources {
        core.device_changed(&d);
    }
    crate::homes::person_removed(core, id).await;
    // Their phones with the app, and their links, end (app_link.rs).
    crate::app_link::forget_person(core, id).await;
    // Their personal calendars are hidden, their synced ones removed.
    crate::calendars::person_left(core, None, id).await;
    lock(&core.enrolling).remove(id);
    crate::groups::changed(core);
    Ok(())
}

// ------------------------------------------------------------------ tokens

async fn tokens(State(core): St, Auth(p): Auth) -> R {
    let t = lock(&core.tokens);
    // Signed-in devices, and the tokens made in this home.
    let mut list: Vec<&TokenRec> = t
        .values()
        .filter(|t| t.person == p.person && t.home.as_ref().is_none_or(|h| *h == p.home))
        .collect();
    list.sort_by_key(|t| -t.created);
    ok(json!(
        list.into_iter()
            .map(|t| {
                let mut j = t.json();
                if t.id == p.token {
                    j["this_device"] = json!(true);
                }
                j
            })
            .collect::<Vec<_>>()
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenNew {
    name: String,
    rights: Rights,
    #[serde(default)]
    read_all: bool,
    expires: Option<String>,
}

async fn token_add(State(core): St, Auth(p): Auth, Body(b): Body<TokenNew>) -> R {
    need_session(&p)?;
    let name = check_name("/name", &b.name)?;
    {
        let m = lock(&core.model);
        let person = m.people.get(&p.person).ok_or_else(ApiError::unauthorized)?;
        if !b.rights.within(&person.rights, &m) {
            return Err(ApiError::invalid(
                "/rights",
                "a token's rights may not be wider than your own",
            ));
        }
    }
    if b.read_all && !p.is_admin() {
        return Err(ApiError::invalid(
            "/read_all",
            "only an administrator may create a token that reads everything",
        ));
    }
    if b.rights.valid.is_some() || b.rights.home_network_only {
        return Err(ApiError::invalid(
            "/rights",
            "a token follows its person's hours and network, and has none of its own",
        ));
    }
    let expires = match &b.expires {
        Some(s) => Some(
            parse_rfc3339(s).ok_or_else(|| ApiError::invalid("/expires", "an RFC 3339 instant is needed"))?,
        ),
        None => None,
    };
    let (secret, hash) = access::new_secret();
    let rec = TokenRec {
        id: homesm_base::ids::new("t_"),
        person: p.person.clone(),
        kind: "tool".into(),
        name,
        hash: hash.clone(),
        rights: b.rights,
        read_all: b.read_all,
        created: now_ms(),
        last_used: None,
        expires,
        home: Some(p.home.clone()),
        pq: None,
    };
    save_token(&core, &rec).await?;
    let mut j = rec.json();
    j["secret"] = json!(secret);
    lock(&core.tokens).insert(hash, rec);
    created(j)
}

async fn token_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let found = {
        let mut t = lock(&core.tokens);
        let key = t
            .iter()
            .find(|(_, x)| x.id == id && (x.person == p.person || p.is_admin()))
            .map(|(k, _)| k.clone());
        key.and_then(|k| t.remove(&k))
    };
    let Some(found) = found else {
        return Err(ApiError::not_found("token"));
    };
    // A phone's token is the phone: removing it removes the phone.
    if found.kind == crate::app_link::KIND {
        crate::app_link::forget(&core, &found.id).await?;
        return no_content();
    }
    core.access_changed();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM token WHERE id = ?1", params![id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    no_content()
}

// ------------------------------------------------------------------ places

async fn places(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(json!(
        m.places_sorted()
            .into_iter()
            .filter(|x| x.home == p.home)
            .map(Place::json)
            .collect::<Vec<_>>()
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceNew {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    parent: String,
    icon: Option<String>,
}

async fn place_add(State(core): St, Auth(p): Auth, Body(b): Body<PlaceNew>) -> R {
    let name = check_name("/name", &b.name)?;
    if !["floor", "room", "zone"].contains(&b.kind.as_str()) {
        return Err(ApiError::invalid("/type", "floor, room or zone"));
    }
    let id = {
        let m = lock(&core.model);
        if !p.has_place(&m, &b.parent) {
            return Err(ApiError::invalid("/parent", "no such place"));
        }
        if p.place_right(&m, &b.parent) < Right::Configure {
            return Err(ApiError::forbidden("you may not change this place"));
        }
        let base = format!("p_{}", homesm_base::ids::slug(&name, 40));
        let mut id = base.clone();
        let mut n = 2;
        while m.places.contains_key(&id) {
            id = format!("{base}_{n}");
            n += 1;
        }
        id
    };
    let order = lock(&core.model)
        .places
        .values()
        .filter(|x| x.parent.as_deref() == Some(&b.parent))
        .count() as i64;
    let place = Place {
        id: id.clone(),
        name,
        kind: b.kind,
        parent: Some(b.parent),
        order,
        icon: b.icon,
        home: p.home.clone(),
    };
    let (pl, by) = (place.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord, icon) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![pl.id, pl.name, pl.kind, pl.parent, pl.order, pl.icon],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "place.added", &pl.id, None)
        })
        .await?;
    let j = place.json();
    lock(&core.model).places.insert(id, place);
    place_devices_follow(&core);
    core.bus
        .send(Topic::Places { home: p.home.clone() }, json!([j.clone()]));
    created(j)
}

/// Devices in no room (without a place, or in the whole home) whose
/// suggested room now exists go there.
fn place_devices_follow(core: &Arc<Core>) {
    let moved: Vec<String> = {
        let mut m = lock(&core.model);
        let rooms: Vec<(String, String, String)> = m
            .places
            .values()
            .filter(|p| p.kind == "room")
            .map(|p| (p.name.to_lowercase(), p.id.clone(), p.home.clone()))
            .collect();
        let mut moved = Vec::new();
        for d in m.devices.values_mut() {
            if !d.in_no_room() || d.part_of.is_some() {
                continue;
            }
            let Some(s) = &d.info.suggested_room else { continue };
            if let Some((_, pid, _)) = rooms
                .iter()
                .find(|(n, _, h)| *h == d.home && *n == s.to_lowercase())
            {
                d.place = Some(pid.clone());
                moved.push(d.id.clone());
            }
        }
        moved
    };
    for id in moved {
        let (pid, did) = (
            lock(&core.model).devices.get(&id).and_then(|d| d.place.clone()),
            id.clone(),
        );
        core.db.post(move |dbs| {
            let _ = dbs
                .home
                .execute("UPDATE device SET place = ?1 WHERE id = ?2", params![pid, did]);
        });
        core.device_changed(&id);
    }
    core.parts_follow();
}

async fn place_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let m = lock(&core.model);
    ok(m.places
        .get(&id)
        .filter(|x| x.home == p.home)
        .map(Place::json)
        .ok_or_else(|| ApiError::not_found("place"))?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceChange {
    name: Option<String>,
    parent: Option<String>,
    order: Option<i64>,
    icon: Option<String>,
}

async fn place_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<PlaceChange>,
) -> R {
    let name = b.name.as_ref().map(|n| check_name("/name", n)).transpose()?;
    let place = {
        let m = lock(&core.model);
        let place = m
            .places
            .get(&id)
            .filter(|x| x.home == p.home)
            .ok_or_else(|| ApiError::not_found("place"))?;
        if p.place_right(&m, &id) < Right::Configure {
            return Err(ApiError::forbidden("you may not change this place"));
        }
        if let Some(n) = &name
            && place.kind == "home"
            && m.homes()
                .iter()
                .any(|h| h.id != id && m.home_name(&h.id).to_lowercase() == n.to_lowercase())
        {
            return Err(ApiError::conflict("another home has this name"));
        }
        if let Some(parent) = &b.parent {
            if place.kind == "home" {
                return Err(ApiError::invalid("/parent", "the home has no parent"));
            }
            if !p.has_place(&m, parent) || m.place_contains(&id, parent) {
                return Err(ApiError::invalid("/parent", "not a place this one can move into"));
            }
        }
        let mut place = place.clone();
        if let Some(n) = name {
            place.name = n;
        }
        if let Some(pa) = b.parent {
            place.parent = Some(pa);
        }
        if let Some(o) = b.order {
            place.order = o;
        }
        if let Some(i) = b.icon {
            place.icon = Some(i);
        }
        place
    };
    let (pl, by) = (place.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "place", &pl.id);
            dbs.home
                .execute(
                    "UPDATE place SET name = ?1, parent = ?2, ord = ?3, icon = ?4 WHERE id = ?5",
                    params![pl.name, pl.parent, pl.order, pl.icon, pl.id],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "place.changed", &pl.id, before)
        })
        .await?;
    let j = place.json();
    if place.id == FIRST_HOME {
        lock(&core.model).meta.name = place.name.clone();
    }
    lock(&core.model).places.insert(id, place);
    place_devices_follow(&core);
    core.bus
        .send(Topic::Places { home: p.home.clone() }, json!([j.clone()]));
    ok(j)
}

async fn place_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    {
        let m = lock(&core.model);
        let place = m
            .places
            .get(&id)
            .filter(|x| x.home == p.home)
            .ok_or_else(|| ApiError::not_found("place"))?;
        if place.kind == "home" {
            return Err(ApiError::conflict("the home cannot be removed"));
        }
        if p.place_right(&m, &id) < Right::Configure {
            return Err(ApiError::forbidden("you may not change this place"));
        }
        if m.places.values().any(|x| x.parent.as_deref() == Some(&id))
            || m.devices.values().any(|d| d.place.as_deref() == Some(&id))
        {
            return Err(ApiError::conflict("only an empty place can be removed"));
        }
    }
    let (id2, by) = (id.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "place", &id2);
            dbs.home
                .execute("DELETE FROM place WHERE id = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "place.removed", &id2, before)
        })
        .await?;
    // Radios in it are in no room now, as home.db's rows went with it.
    let radios = {
        let mut m = lock(&core.model);
        m.places.remove(&id);
        let before = m.radio_places.len();
        m.radio_places.retain(|_, p| *p != id);
        before != m.radio_places.len()
    };
    core.bus.send(
        Topic::Places { home: p.home.clone() },
        json!([{ "id": id, "removed": true }]),
    );
    if radios {
        core.bus.send(Topic::Modules, json!(core.host.list_json(&core)));
    }
    core.recheck_automation();
    no_content()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceCommand {
    kind: String,
    #[serde(default)]
    include_inner_places: bool,
    capability: String,
    command: String,
    #[serde(default)]
    args: Map<String, Json>,
}

async fn place_command(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<PlaceCommand>,
) -> R {
    let op = commands::group_command(
        &core,
        &p.who(),
        &id,
        &b.kind,
        b.include_inner_places,
        &b.capability,
        &b.command,
        &b.args,
        p.cause(),
    )
    .await?;
    accepted(op)
}

// ------------------------------------------------------------------ devices

#[derive(Deserialize)]
struct DeviceQuery {
    place: Option<String>,
    kind: Option<String>,
}

async fn devices(State(core): St, Auth(p): Auth, Query(q): Query<DeviceQuery>) -> R {
    let m = lock(&core.model);
    let list = devices_seen(&m, &p, |d| {
        q.place
            .as_ref()
            .is_none_or(|pl| d.place.as_ref().is_some_and(|dp| m.place_contains(pl, dp)))
            && q.kind.as_ref().is_none_or(|k| &d.kind == k)
    });
    Ok(AxJson(list).into_response())
}

/// A device as the asker's home sees it ([`device_json`]), its own written
/// straight from the model.
#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Seen<'a> {
    Own(crate::model::Shown<'a>),
    Shared(Json),
}

/// The devices of `of` that the asker sees.
pub(crate) fn devices_seen<'a>(
    m: &'a Model,
    p: &Principal,
    of: impl Fn(&DeviceRec) -> bool,
) -> Vec<Seen<'a>> {
    m.devices
        .values()
        .filter(|d| of(d) && p.device_right(m, &d.id) >= Right::See)
        .map(|d| {
            if d.home == p.home {
                Seen::Own(crate::model::Shown(d))
            } else {
                Seen::Shared(device_json(m, p, d))
            }
        })
        .collect()
}

/// A device as the asker's home sees it: in a building, one the common
/// areas share with it carries `shared` and only the parts shared.
pub(crate) fn device_json(m: &Model, p: &Principal, d: &DeviceRec) -> Json {
    let mut v = d.json();
    if d.home != p.home {
        crate::building::shared_json(m, &p.home, &d.id, &mut v);
    }
    v
}

pub(crate) fn visible_device(core: &Core, p: &Principal, id: &str, need: Right) -> Result<(), ApiError> {
    let m = lock(&core.model);
    if !m.devices.contains_key(id) {
        return Err(ApiError::not_found("device"));
    }
    let r = p.device_right(&m, id);
    if r < Right::See {
        return Err(ApiError::not_found("device"));
    }
    if r < need {
        return Err(ApiError::forbidden("you may not change this device"));
    }
    Ok(())
}

/// A surplus manager's loads are parts the person saving it may control.
fn surplus_loads_controlled(
    core: &Arc<Core>,
    p: &Principal,
    s: &crate::helpers::Settings,
) -> Result<(), ApiError> {
    if s.kind != crate::energy::surplus::KIND {
        return Ok(());
    }
    let m = lock(&core.model);
    for (i, l) in s.loads.iter().flatten().enumerate() {
        if p.device_right(&m, &l.device) < Right::Control {
            return Err(ApiError::invalid(format!("/loads/{i}"), "a part you may control"));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct HelperNew {
    name: String,
    place: Option<String>,
    #[serde(flatten)]
    settings: crate::helpers::Settings,
}

async fn helper_add(State(core): St, Auth(p): Auth, Body(b): Body<HelperNew>) -> R {
    // A wake-up alarm of one's own needs no right to configure the home.
    let own_alarm = b.settings.kind == crate::helpers::alarm::KIND
        && b.settings.person.as_deref() == Some(p.person.as_str());
    if !p.is_admin() && p.rights.home < Right::Configure && !own_alarm {
        return Err(ApiError::forbidden("you may not add devices"));
    }
    crate::building::room(&lock(&core.model), &p.home)?;
    let name = check_name("/name", &b.name)?;
    if let Some(pl) = &b.place
        && !p.has_place(&lock(&core.model), pl)
    {
        return Err(ApiError::invalid("/place", "no such place"));
    }
    let mut settings = b.settings;
    // A schedule from a calendar reads at the level of who saved it; a
    // surplus manager switches with their rights.
    settings.saved_by = matches!(
        settings.kind.as_str(),
        "calendar_schedule" | crate::energy::surplus::KIND
    )
    .then(|| p.person.clone());
    surplus_loads_controlled(&core, &p, &settings)?;
    let id = crate::helpers::add(&core, &p.home, &name, b.place.clone(), settings).await?;
    let j = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.json())
        .ok_or_else(|| ApiError::internal("the helper vanished"))?;
    created(j)
}

async fn helper_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<Map<String, Json>>,
) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    // The fields given replace those of the current settings; a field set to null is removed.
    let mut merged = match lock(&core.helpers).settings.get(&id) {
        Some(s) => serde_json::to_value(s).unwrap_or(Json::Null),
        None => return Err(ApiError::not_found("helper")),
    };
    let alarm = merged["type"] == crate::helpers::alarm::KIND;
    if let Some(o) = merged.as_object_mut() {
        for (k, v) in b {
            // An alarm's `early` given as null turns ringing earlier off.
            if v.is_null() && !(alarm && k == "early") {
                o.remove(&k);
            } else {
                o.insert(k, v);
            }
        }
    }
    let mut settings: crate::helpers::Settings =
        serde_json::from_value(merged).map_err(|e| ApiError::invalid("", e.to_string()))?;
    // A schedule from a calendar reads at the level of who saved it last.
    let kind = lock(&core.helpers).settings.get(&id).map(|s| s.kind.clone());
    settings.saved_by = matches!(
        kind.as_deref(),
        Some("calendar_schedule" | crate::energy::surplus::KIND)
    )
    .then(|| p.person.clone());
    surplus_loads_controlled(&core, &p, &settings)?;
    crate::helpers::change(&core, &id, settings).await?;
    let j = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.json())
        .ok_or_else(|| ApiError::not_found("helper"))?;
    ok(j)
}

// ------------------------------------------------------------------ screens

/// An empty layer: what a layer nobody arranged reads as.
pub(crate) fn empty_layer() -> Json {
    json!({ "format": crate::screen::FORMAT })
}

/// Checks a layer before it is saved (`crate::screen`): one of format 1 is
/// converted over the layers below it, for an owner who sees every device
/// or not.
pub(crate) fn check_screen(
    core: &Core,
    home: &str,
    doc: &Json,
    below: &[Json],
    sees_all: bool,
) -> Result<(Json, String), ApiError> {
    let generated = if doc.get("format").and_then(Json::as_i64) == Some(1) {
        crate::screen::Generated::of(&lock(&core.model), home)
    } else {
        crate::screen::Generated::default()
    };
    crate::screen::check_any(doc, below, &generated, sees_all).map_err(|p| ApiError::invalid(p.at, p.message))
}

/// Refuses a layer in which someone places a Chat card of a conversation
/// they are not in (`not_member`, the card's place as `field`), whether
/// chat is on or not. A card kept as it was is not asked again: one placed
/// by a member stays when another person arranges the rest, or when its
/// member has left (it then shows them nothing).
pub(crate) async fn may_place_chats(
    core: &Arc<Core>,
    p: &Principal,
    owner: &str,
    doc: &Json,
) -> Result<(), ApiError> {
    use crate::chat::{members, store};
    if crate::screen::placed_chats(doc, None).is_empty() {
        return Ok(());
    }
    let before = read_screen(core, &p.home, owner.to_owned()).await?;
    let placed = crate::screen::placed_chats(doc, before.as_ref());
    if placed.is_empty() {
        return Ok(());
    }
    let refused = |at: &str| {
        let mut e = ApiError::not_member();
        e.field = Some(at.to_owned());
        e
    };
    let first = placed[0].at.clone();
    // A token of a program is in no conversation.
    if !p.is_person() {
        return Err(refused(&first));
    }
    let person = p.person.clone();
    let not_in = members::on_file(core, &p.home, members::Want::Existing, move |on| {
        for c in placed {
            if !store::load(&on.file.conn, &c.conversation)?.is_some_and(|l| l.is_in(&person)) {
                return Ok(Ok(Some(c.at)));
            }
        }
        Ok(Ok(None))
    })
    .await?;
    match not_in {
        Some(None) => Ok(()),
        Some(Some(at)) => Err(refused(&at)),
        // No chat in this home yet: no conversation to be in.
        None => Err(refused(&first)),
    }
}

async fn read_screen(core: &Core, home: &str, owner: String) -> Result<Option<Json>, ApiError> {
    let home = home.to_owned();
    let text: Option<String> = core
        .db
        .call(move |dbs| {
            Ok(dbs
                .home
                .query_row(
                    "SELECT document FROM screen WHERE home = ?1 AND owner = ?2",
                    params![home, owner],
                    |r| r.get(0),
                )
                .ok())
        })
        .await?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
}

/// A layer as it is kept. One of format 1 (brought in with a home since the
/// core started) is converted once and kept as format 2; one that does not
/// read reads as empty.
pub(crate) async fn read_layer(
    core: &Core,
    home: &str,
    owner: &str,
    below: &[Json],
) -> Result<Option<Json>, ApiError> {
    let Some(doc) = read_screen(core, home, owner.to_owned()).await? else {
        return Ok(None);
    };
    match doc.get("format").and_then(Json::as_i64) {
        Some(crate::screen::FORMAT) => Ok(Some(doc)),
        Some(1) => {
            let sees = match owner.strip_prefix("person:") {
                Some(p) => crate::screen::sees_all(&lock(&core.model), p, home),
                None => true,
            };
            let Ok((doc, text)) = check_screen(core, home, &doc, below, sees) else {
                return Ok(Some(empty_layer()));
            };
            let (h, o) = (home.to_owned(), owner.to_owned());
            core.db
                .call(move |dbs| crate::screen::write_upgraded(&dbs.home, &[(h, o, text)]))
                .await
                .map_err(ApiError::internal)?;
            Ok(Some(doc))
        }
        _ => Ok(Some(empty_layer())),
    }
}

/// The home's layer, empty when nobody arranged it.
pub(crate) async fn home_layer(core: &Core, home: &str) -> Result<Json, ApiError> {
    Ok(read_layer(core, home, "home", &[])
        .await?
        .unwrap_or_else(empty_layer))
}

/// Saves a layer (`None` drops it), kept in the record of changes, and
/// tells the home's open pages.
pub(crate) async fn write_screen(
    core: &Core,
    home: &str,
    owner: Option<String>,
    text: Option<String>,
) -> Result<(), ApiError> {
    let owner = owner.unwrap_or_else(|| "home".into());
    let (h, o) = (home.to_owned(), owner.clone());
    let home = home.to_owned();
    let r = core
        .db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "screen", &owner);
            let what = if text.is_some() {
                "screen.changed"
            } else {
                "screen.removed"
            };
            match text {
                Some(t) => dbs.home.execute(
                    "INSERT OR REPLACE INTO screen (home, owner, document, changed) VALUES (?1, ?2, ?3, ?4)",
                    params![home, owner, t, now_ms()],
                ),
                None => dbs.home.execute(
                    "DELETE FROM screen WHERE home = ?1 AND owner = ?2",
                    params![home, owner],
                ),
            }
            .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, None, what, &owner, before)
        })
        .await
        .map_err(ApiError::internal);
    if r.is_ok() {
        crate::screens::changed(core, &h, &o);
    }
    r
}

async fn system_screen(State(core): St, Auth(p): Auth) -> R {
    ok(home_layer(&core, &p.home).await?)
}

async fn system_screen_put(State(core): St, Auth(p): Auth, Body(doc): Body<Json>) -> R {
    p.need_admin()?;
    let (doc, text) = check_screen(&core, &p.home, &doc, &[], true)?;
    may_place_chats(&core, &p, "home", &doc).await?;
    write_screen(&core, &p.home, None, Some(text)).await?;
    ok(doc)
}

fn may_arrange(p: &Principal, person: &str) -> Result<(), ApiError> {
    if p.person == person || p.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden("you may arrange only your own screen"))
    }
}

/// The layers below a person's, in order: the home's, then the group's
/// whose screen they follow; with that group and the choice behind it.
async fn below_person(core: &Core, home: &str, id: &str) -> Result<BelowPerson, ApiError> {
    let h = home_layer(core, home).await?;
    let (group, chosen) = crate::screens::follows(core, home, id).await?;
    let mut list = vec![("home".to_owned(), h.clone())];
    if let Some(g) = &group {
        let owner = format!("group:{g}");
        let l = read_layer(core, home, &owner, std::slice::from_ref(&h))
            .await?
            .unwrap_or_else(empty_layer);
        list.push((owner, l));
    }
    Ok((list, group, chosen))
}

/// The layers below a person's, by owner, the group they follow and the
/// choice behind it.
type BelowPerson = (Vec<(String, Json)>, Option<String>, Option<String>);

/// A person's layer with the layers below it, for the browser to merge,
/// and the group whose screen they follow.
async fn person_screen(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_arrange(&p, &id)?;
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    let (below, group, chosen) = below_person(&core, &p.home, &id).await?;
    let docs: Vec<Json> = below.iter().map(|(_, l)| l.clone()).collect();
    let own = read_layer(&core, &p.home, &format!("person:{id}"), &docs).await?;
    let mut v = crate::screens::follow_json(group, chosen);
    v["own"] = json!(own.is_some());
    v["screen"] = own.unwrap_or_else(empty_layer);
    v["layers"] = json!(
        below
            .into_iter()
            .map(|(owner, screen)| json!({ "owner": owner, "screen": screen }))
            .collect::<Vec<_>>()
    );
    // What an AI assistant drafted for them, which only they are told.
    if p.person == id {
        let n = crate::page_drafts::count(&core, &p.home, &id).await?;
        if n > 0 {
            v["drafts"] = json!(n);
        }
    }
    ok(v)
}

async fn person_screen_put(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(doc): Body<Json>,
) -> R {
    may_arrange(&p, &id)?;
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    let below = if doc.get("format").and_then(Json::as_i64) == Some(1) {
        below_person(&core, &p.home, &id)
            .await?
            .0
            .into_iter()
            .map(|(_, l)| l)
            .collect()
    } else {
        Vec::new()
    };
    let sees = crate::screen::sees_all(&lock(&core.model), &id, &p.home);
    let (doc, text) = check_screen(&core, &p.home, &doc, &below, sees)?;
    let owner = format!("person:{id}");
    may_place_chats(&core, &p, &owner, &doc).await?;
    write_screen(&core, &p.home, Some(owner), Some(text)).await?;
    ok(doc)
}

async fn person_screen_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_arrange(&p, &id)?;
    write_screen(&core, &p.home, Some(format!("person:{id}")), None).await?;
    no_content()
}

async fn device_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    visible_device(&core, &p, &id, Right::See)?;
    let m = lock(&core.model);
    ok(m.devices
        .get(&id)
        .map(|d| device_json(&m, &p, d))
        .ok_or_else(|| ApiError::not_found("device"))?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceChange {
    name: Option<String>,
    /// Another home of this installation, by an administrator.
    home: Option<String>,
    place: Option<String>,
    kind: Option<String>,
    hidden: Option<bool>,
    icon: Option<String>,
    parts: Option<BTreeMap<String, PartChange>>,
}

/// A part's name and kind, which replace those it had, its estimate of
/// energy and its energy settings (`PartEnergy`): left out they stay, null
/// removes them. Other fields are passed over, as they always were.
#[derive(Deserialize)]
struct PartChange {
    name: Option<String>,
    kind: Option<String>,
    #[serde(default, deserialize_with = "present")]
    estimate: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    energy: Option<Json>,
}

/// A field that is given, null included.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(d).map(Some)
}

/// An icon's name: `^[a-z][a-z0-9_]{0,39}$`, or empty for none.
fn check_icon(icon: &str) -> Result<Option<String>, ApiError> {
    if icon.is_empty() {
        return Ok(None);
    }
    let mut c = icon.chars();
    let ok = icon.len() <= 40
        && c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_');
    if ok {
        Ok(Some(icon.to_owned()))
    } else {
        Err(ApiError::invalid("/icon", "an icon's name"))
    }
}

async fn device_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<DeviceChange>,
) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    crate::energy::device::stays(&lock(&core.model), &id, b.home.as_deref(), b.place.as_deref())?;
    let name = b.name.as_ref().map(|n| check_name("/name", n)).transpose()?;
    let icon = b.icon.as_deref().map(check_icon).transpose()?;
    if let Some(k) = &b.kind
        && Catalogue::get().kind(k).is_none()
    {
        return Err(ApiError::invalid("/kind", "unknown kind"));
    }
    let moving = b.home.clone().filter(|h| *h != p.home);
    if let Some(h) = &moving {
        // In a building the building's administrators give devices to homes.
        p.need_installation(Right::Configure)?;
        crate::building::room(&lock(&core.model), h)?;
    }
    let before: Option<crate::model::DeviceRec>;
    let rec = {
        let mut m = lock(&core.model);
        if let Some(h) = &moving
            && !m.is_home(h)
        {
            return Err(ApiError::invalid("/home", "no such home"));
        }
        // The home it ends in: its own, or the one it moves to.
        let home = moving.clone().unwrap_or_else(|| p.home.clone());
        // As it was, for the energy days it changes (energy/days.rs).
        before = m.devices.get(&id).cloned();
        if let Some(pl) = &b.place
            && !pl.is_empty()
        {
            if m.place_home(pl) != Some(home.as_str()) {
                return Err(ApiError::invalid("/place", "no such place"));
            }
            if m.right_for_place(&p.rights, pl) < Right::Configure {
                return Err(ApiError::forbidden("you may not put devices in that place"));
            }
            // A device shown from another home is in that home, not in a room here.
            if m.devices
                .get(&id)
                .is_some_and(|d| d.module == crate::homes::MODULE)
            {
                return Err(ApiError::invalid(
                    "/place",
                    "a device of another home has no room here",
                ));
            }
        }
        // The parts' energy settings (energy/roles.rs): the role, the parent
        // and the exclusion by someone who configures the home, checked
        // against the home's device tree as the change leaves it.
        let mut energy = std::collections::HashMap::new();
        if let Some(parts) = &b.parts {
            let dev = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
            let mut needs_home = false;
            for (part, o) in parts {
                let Some(v) = &o.energy else { continue };
                if dev.part(part).is_none() {
                    return Err(ApiError::invalid(format!("/parts/{part}"), "no such part"));
                }
                let cur = dev.parts.get(part).and_then(|x| x.energy.as_ref());
                let (next, home_part) = crate::energy::roles::changed(cur, dev, part, v)?;
                needs_home |= home_part;
                energy.insert(crate::energy::roles::PartRef::new(&id, part), next);
            }
            if needs_home && m.right_for_place(&p.rights, &home) < Right::Configure {
                return Err(ApiError::forbidden(
                    "only someone who configures the home sets a part's energy role, parent or exclusion",
                ));
            }
            if !energy.is_empty() {
                let changed: Vec<_> = energy.keys().cloned().collect();
                crate::energy::roles::check_tree(&m, &home, &energy, &changed)?;
            }
        }
        let d = m
            .devices
            .get_mut(&id)
            .ok_or_else(|| ApiError::not_found("device"))?;
        if let Some(n) = name {
            d.name = n;
        }
        if let Some(h) = &moving {
            // It leaves its room, unless a room in the new home is given.
            d.home = h.clone();
            d.place = None;
        }
        if let Some(pl) = b.place {
            d.place = if pl.is_empty() { None } else { Some(pl) };
        }
        if let Some(k) = b.kind {
            d.kind = k;
            d.kind_declared_by = Some("person".into());
        }
        if let Some(h) = b.hidden {
            d.hidden = h;
        }
        if let Some(i) = icon {
            d.icon = i;
        }
        if let Some(parts) = b.parts {
            for (part, o) in parts {
                if d.part(&part).is_none() {
                    return Err(ApiError::invalid(format!("/parts/{part}"), "no such part"));
                }
                let mut estimate = d.parts.get(&part).and_then(|x| x.estimate);
                if let Some(e) = o.estimate {
                    estimate = crate::energy::check_estimate(d, &part, &e)?;
                }
                let energy = match energy.remove(&crate::energy::roles::PartRef::new(&id, &part)) {
                    Some(next) => next,
                    None => d.parts.get(&part).and_then(|x| x.energy.clone()),
                };
                d.parts.insert(
                    part,
                    PartOverride {
                        name: o.name,
                        kind: o.kind,
                        estimate,
                        energy,
                    },
                );
            }
        }
        d.clone()
    };
    // The energy days it changes: its home's every day for an estimate, the
    // whole-home meter or its kind; both homes' from its first hourly row
    // when it moves (energy/days.rs).
    // Each home with its zone and the days to redo; None for every day.
    type Redo = Vec<(String, Option<(homesm_base::tz::TimeZone, Vec<i64>)>)>;
    let redo: Redo = match &before {
        Some(b) if b.home != rec.home => {
            let m = lock(&core.model);
            let values = crate::energy::days::energy_values(&m, &rec.id);
            [b.home.clone(), rec.home.clone()]
                .into_iter()
                .map(|h| {
                    let tz = m.tz_of(&h).clone();
                    (h, Some((tz, values.clone())))
                })
                .collect()
        }
        Some(b) if crate::energy::days::device_counts_otherwise(b, &rec) => vec![(rec.home.clone(), None)],
        _ => Vec::new(),
    };
    // And a constant estimate's from the day its device was added
    // (energy/constant.rs).
    let constant = crate::energy::constant::redo_days(&lock(&core.model), before.as_ref(), Some(&rec));
    let (r2, by) = (rec.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            for (home, from) in &redo {
                let day = match from {
                    None => Some(i64::MIN),
                    Some((tz, values)) => crate::energy::days::first_day(&dbs.stats, tz, values)?,
                };
                if let Some(day) = day {
                    crate::energy::days::redo_from(dbs, home, day)?;
                }
            }
            for (home, day) in &constant {
                crate::energy::days::redo_from(dbs, home, *day)?;
            }
            let before = crate::changes::snap(&dbs.home, "device", &r2.id);
            dbs.home
                .execute(
                    "UPDATE device SET name = ?1, kind = ?2, kind_declared_by = ?3, place = ?4, hidden = ?5, parts = ?6, home = ?7 WHERE id = ?8",
                    params![r2.name, r2.kind, r2.kind_declared_by, r2.place, r2.hidden as i64, serde_json::to_string(&r2.parts).unwrap_or_default(), r2.home, r2.id],
                )
                .map_err(|e| e.to_string())?;
            match &r2.icon {
                Some(i) => dbs.home.execute(
                    "INSERT INTO device_icon (device, icon) VALUES (?1, ?2) ON CONFLICT(device) DO UPDATE SET icon = ?2",
                    params![r2.id, i],
                ),
                None => dbs.home.execute("DELETE FROM device_icon WHERE device = ?1", params![r2.id]),
            }
            .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "device.changed", &r2.id, before)
        })
        .await?;
    if moving.is_some() {
        // Screens of the home it left drop it; those of the new home add it.
        core.device_removed(&id);
    }
    core.device_changed(&id);
    core.parts_follow();
    core.recheck_automation();
    ok(rec.json())
}

async fn device_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    let (module, mdev) = {
        let m = lock(&core.model);
        let d = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
        (d.module.clone(), d.module_device.clone())
    };
    if module == crate::machine::MODULE {
        return Err(ApiError::conflict(
            "the machine HomeSM runs on cannot be removed; hide it instead",
        ));
    }
    if module == crate::energy::device::MODULE {
        return Err(ApiError::conflict(
            "the home's Energy device cannot be removed; hide it instead",
        ));
    }
    let mut op = crate::ops::Op::new("removal", p.cause(), Some(p.person.clone()));
    if core.host.is_running(&module) {
        match core
            .host
            .call(&module, method::DEVICE_REMOVE, json!({ "device": mdev }), 5000)
            .await
        {
            Ok(_) => op.finish(
                "done",
                Some("the module removed the device from its network".into()),
                None,
            ),
            Err(e) => op.finish(
                "done",
                Some(format!("removed from the home; the module said: {}", e.message)),
                None,
            ),
        }
    } else {
        op.finish(
            "done",
            Some("removed from the home; its module is not running".into()),
            None,
        );
    }
    core.forget_device(&id);
    core.recheck_automation();
    let j = op.json();
    lock(&core.ops).insert(op);
    accepted(j)
}

async fn device_values(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    visible_device(&core, &p, &id, Right::See)?;
    let m = lock(&core.model);
    // Of a device the common areas share, only the parts shared.
    let shared = crate::building::shared(&m, &p.home, &id);
    let list = m.readings(|k| k.0 == id && shared.as_ref().is_none_or(|s| s.covers(&k.1)));
    Ok(AxJson(list).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandBody {
    part: String,
    capability: String,
    command: String,
    #[serde(default)]
    args: Map<String, Json>,
    timeout: Option<String>,
}

async fn device_command(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<CommandBody>,
) -> R {
    visible_device(&core, &p, &id, Right::See)?;
    let timeout = match &b.timeout {
        Some(t) => {
            parse_duration(t).ok_or_else(|| ApiError::invalid("/timeout", "a duration such as PT10S"))? as u64
        }
        None => commands::DEFAULT_TIMEOUT_MS,
    };
    if timeout > commands::MAX_TIMEOUT_MS {
        return Err(ApiError::invalid("/timeout", "at most PT60S"));
    }
    let op = commands::command(
        &core,
        &p.who(),
        &id,
        &b.part,
        &b.capability,
        &b.command,
        &b.args,
        timeout,
        p.cause(),
        None,
    )
    .await?;
    accepted(op)
}

// ------------------------------------------------------------------ operations

async fn operations(State(core): St, Auth(p): Auth) -> R {
    let ops = lock(&core.ops);
    Ok(AxJson(operations_seen(&ops, &p)).into_response())
}

/// The operations the asker sees: an administrator all, anyone else their
/// own.
pub(crate) fn operations_seen<'a>(ops: &'a crate::ops::Ops, p: &Principal) -> Vec<&'a crate::ops::Op> {
    ops.iter()
        .filter(|o| p.is_admin() || o.person.as_deref() == Some(&p.person))
        .collect()
}

async fn operation_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let ops = lock(&core.ops);
    let o = ops
        .get(&id)
        .filter(|o| p.is_admin() || o.person.as_deref() == Some(&p.person))
        .ok_or_else(|| ApiError::not_found("operation"))?;
    ok(o.json())
}

async fn operation_cancel(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let (module, kind) = {
        let ops = lock(&core.ops);
        let o = ops
            .get(&id)
            .filter(|o| p.is_admin() || o.person.as_deref() == Some(&p.person))
            .ok_or_else(|| ApiError::not_found("operation"))?;
        if o.is_final() {
            return no_content();
        }
        (o.module.clone(), o.kind.clone())
    };
    if kind == "firmware_update"
        && let Some(m) = module
    {
        // An update the device installs already goes on.
        if let Err(e) = core
            .host
            .call(&m, method::OPERATION_CANCEL, json!({ "op": id }), 5000)
            .await
        {
            return Err(ApiError::conflict(format!(
                "the update cannot be stopped now: {}",
                e.message
            )));
        }
    } else if kind != "command"
        && let Some(m) = module
    {
        let _ = core
            .host
            .call(&m, method::OPERATION_CANCEL, json!({ "op": id }), 5000)
            .await;
    }
    commands::finish(
        &core,
        &id,
        "cancelled",
        Some("cancelled by a person".into()),
        None,
    );
    no_content()
}

// ------------------------------------------------------------------ modules

async fn modules(State(core): St, Auth(p): Auth) -> R {
    let mut list = json!(core.host.list_json(&core));
    crate::networks::for_asker(&core, &p, &mut list);
    ok(list)
}

async fn module_get(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let mut j = core
        .host
        .json(&core, &id)
        .ok_or_else(|| ApiError::not_found("module"))?;
    crate::networks::for_asker(&core, &p, &mut j);
    ok(j)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleChange {
    enabled: Option<bool>,
}

async fn module_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ModuleChange>,
) -> R {
    p.need_installation(Right::Configure)?;
    if core.host.json(&core, &id).is_none() {
        return Err(ApiError::not_found("module"));
    }
    if id == crate::commands::PROGRAMS {
        p.need_admin()?;
    }
    // A program of the administrator's own is the installation's
    // administrators' to connect and to disconnect.
    let developer = core.host.is_developer(&id);
    if developer {
        p.need_installation(Right::Administer)?;
    }
    if id == crate::homes::MODULE && b.enabled.is_some() {
        return Err(ApiError::conflict(
            "the module of other homes runs while this home holds a link, and only then",
        ));
    }
    if let Some(en) = b.enabled {
        if en {
            // An app the catalogue withdrew or blocks stays stopped.
            crate::apps::may_start(&core, &id)?;
        }
        turn_module(&core, &id, en, &p.person).await?;
        if developer {
            // Whether a program of the person's own is attached changed:
            // every page says so, or stops saying so.
            core.bus.send(Topic::System, Json::Null);
        }
    }
    let mut j = core
        .host
        .json(&core, &id)
        .ok_or_else(|| ApiError::not_found("module"))?;
    crate::networks::for_asker(&core, &p, &mut j);
    ok(j)
}

/// Turns a module on or off for `by`: kept in the database with the change,
/// started or stopped (not started in safe mode), and said on the events.
pub(crate) async fn turn_module(core: &Arc<Core>, id: &str, en: bool, by: &str) -> Result<(), ApiError> {
    let (id2, by) = (id.to_owned(), by.to_owned());
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "module", &id2);
            dbs.home
                .execute(
                    "INSERT INTO module (id, enabled, added) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET enabled = ?2",
                    params![id2, en as i64, now_ms()],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), if en { "module.on" } else { "module.off" }, &id2, before)
        })
        .await?;
    if let Some(m) = lock(&core.host.mods).get_mut(id) {
        m.enabled = en;
    }
    if en {
        if !core.is_safe_mode() {
            crate::host::Host::start(core, id);
        }
    } else {
        crate::host::Host::stop(core, id).await;
    }
    if let Some(j) = core.host.json(core, id) {
        core.bus.send(Topic::Modules, json!([j]));
    }
    Ok(())
}

async fn module_restart(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_installation(Right::Configure)?;
    if core.host.json(&core, &id).is_none() {
        return Err(ApiError::not_found("module"));
    }
    if core.host.is_developer(&id) {
        p.need_installation(Right::Administer)?;
    }
    if core.is_safe_mode() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "safe_mode",
            "leave the safe mode first",
        ));
    }
    // A restart starts nothing that is turned off: the module's switch is
    // the one way to turn it on, and what it says stays true.
    if !core.host.is_enabled(&id) {
        return Err(ApiError::conflict("the module is turned off: turn it on first"));
    }
    crate::apps::may_start(&core, &id)?;
    crate::host::Host::restart(&core, &id).await;
    let mut op = crate::ops::Op::new("module_restart", p.cause(), Some(p.person.clone()));
    op.module = Some(id);
    op.finish("done", Some("the module is starting again".into()), None);
    let j = op.json();
    lock(&core.ops).insert(op);
    accepted(j)
}

#[derive(Deserialize, Default)]
struct Pairing {
    duration: Option<String>,
    /// The module's network to open it on, when it has several.
    network: Option<String>,
}

async fn module_pairing(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    b: Option<Body<Pairing>>,
) -> R {
    if !p.is_admin() && p.rights.home < Right::Configure {
        return Err(ApiError::forbidden("you may not add devices"));
    }
    let b = b.map(|Body(x)| x).unwrap_or_default();
    let ms = match &b.duration {
        Some(d) => {
            parse_duration(d).ok_or_else(|| ApiError::invalid("/duration", "a duration such as PT3M"))?
        }
        None => 180_000,
    };
    if !(1000..=600_000).contains(&ms) {
        return Err(ApiError::invalid("/duration", "at most PT10M"));
    }
    if let Some(n) = &b.network {
        known_network(&core, &p, &id, n)?;
    } else if let Some(only) = only_pairing(&core, &id) {
        // The module's one network that pairs.
        known_network(&core, &p, &id, &only)?;
    }
    if crate::networks::stopped(&core, &id, b.network.as_deref()) {
        return Err(ApiError::conflict("the network is stopped: start it first"));
    }
    crate::building::room(&lock(&core.model), &p.home)?;
    // The window is this home's; one home holds a network's at a time.
    let now = now_ms();
    if let Err(end) = lock(&core.adding).pairing(&id, b.network.as_deref(), &p.home, now + ms, now) {
        let mut e = ApiError::new(
            StatusCode::CONFLICT,
            "pairing_busy",
            "this network is adding devices to another home",
        );
        e.retry_after_s = Some(((end - now) / 1000).max(1));
        return Err(e);
    }
    let mut op = crate::ops::Op::new("pairing_window", p.cause(), Some(p.person.clone()));
    op.module = Some(id.clone());
    let opid = op.id.clone();
    lock(&core.ops).insert(op);
    let mut params = json!({ "op": opid, "kind": "pairing_window", "duration_s": ms / 1000 });
    if let Some(n) = &b.network {
        params["options"] = json!({ "network": n });
    }
    let r = core.host.call(&id, method::OPERATION_START, params, 5000).await;
    if let Err(e) = r {
        commands::finish(&core, &opid, "failed", None, Some(e.message.clone()));
        return Err(ApiError::module(e));
    }
    let j = lock(&core.ops).get(&opid).map(|o| o.json()).unwrap_or(Json::Null);
    accepted(j)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RadioChange {
    /// The room it is in; empty takes it away.
    place: String,
}

/// Puts a radio of a module's network in a room, or takes it out (`""`).
async fn radio_patch(
    State(core): St,
    Auth(p): Auth,
    Path((id, network, radio)): Path<(String, String, String)>,
    Body(b): Body<RadioChange>,
) -> R {
    // In a building, networks that serve several homes are the building's
    // administrators'; one that serves a flat alone is the flat's.
    crate::networks::may_place_radios(&core, &p, &id, &network)?;
    let reported = lock(&core.host.mods).get(&id).is_some_and(|m| {
        m.networks
            .iter()
            .any(|n| n.id == network && n.radios.iter().any(|r| r.id == radio))
    });
    if !reported || !crate::networks::serves(&core, &id, &network, &p.home) {
        return Err(ApiError::not_found("radio"));
    }
    let place = Some(b.place).filter(|x| !x.is_empty());
    if let Some(pl) = &place {
        let m = lock(&core.model);
        if !m.places.contains_key(pl) {
            return Err(ApiError::invalid("/place", "no such place"));
        }
        if p.place_right(&m, pl) < Right::Configure {
            return Err(ApiError::forbidden("you may not put things in that place"));
        }
    }
    let key = (id.clone(), network, radio);
    let (k2, pl2, by) = (key.clone(), place.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let subject = crate::model::radio_subject(&k2);
            let before = crate::changes::snap(&dbs.home, "radio", &subject);
            match &pl2 {
                Some(pl) => dbs.home.execute(
                    "INSERT INTO radio_place (module, network, radio, place) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(module, network, radio) DO UPDATE SET place = ?4",
                    params![k2.0, k2.1, k2.2, pl],
                ),
                None => dbs.home.execute(
                    "DELETE FROM radio_place WHERE module = ?1 AND network = ?2 AND radio = ?3",
                    params![k2.0, k2.1, k2.2],
                ),
            }
            .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "radio.changed", &subject, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        match place {
            Some(pl) => m.radio_places.insert(key, pl),
            None => m.radio_places.remove(&key),
        };
    }
    let mut j = core
        .host
        .json(&core, &id)
        .ok_or_else(|| ApiError::not_found("module"))?;
    core.bus.send(Topic::Modules, json!([j.clone()]));
    crate::networks::for_asker(&core, &p, &mut j);
    ok(j)
}

/// Refuses a network the module does not report, and one that does not
/// serve the request's home.
fn known_network(core: &Core, p: &Principal, module: &str, network: &str) -> Result<(), ApiError> {
    let known = lock(&core.host.mods)
        .get(module)
        .is_some_and(|m| m.networks.iter().any(|x| x.id == network));
    if known && crate::networks::serves(core, module, network, &p.home) {
        Ok(())
    } else {
        Err(ApiError::invalid("/network", "a network of this module"))
    }
}

/// A module's one network that pairs, when it has one.
fn only_pairing(core: &Core, module: &str) -> Option<String> {
    let mods = lock(&core.host.mods);
    let mut pairing = mods.get(module)?.networks.iter().filter(|x| x.pairing);
    match (pairing.next(), pairing.next()) {
        (Some(only), None) => Some(only.id.clone()),
        _ => None,
    }
}

#[derive(Deserialize)]
struct SetupStart {
    flow: String,
    /// The module's network the conversation is for.
    network: Option<String>,
    /// `calsync`'s `link_calendar`: whose the calendars it adds are, `me`
    /// (the default) or `home`.
    owner: Option<String>,
}

/// External calendars a home links at most (api.md, "Limits").
pub(crate) const HOME_CALENDARS: usize = 20;

/// The language of a text made for the person who asks (a set-up
/// conversation, a reconnect conversation, a list written out or read in):
/// the first tag of the request's `Accept-Language`, in the order it is
/// written and with its q-values not read, whose first part is a language
/// HomeSM is shown in, as HomeSM names it (`de-AT` is `de`); else the
/// person's stored language; else none (api.md, "One rule for the
/// language of a text the core makes for the person who asks"). The app
/// sends the language it is shown in.
pub(crate) fn language(core: &Core, p: &Principal, headers: &HeaderMap) -> Option<String> {
    shown_language(headers).or_else(|| stored_language(core, p))
}

/// The first language in a request's `Accept-Language`, in the order it is
/// written, that HomeSM is shown in, by its first part.
pub(crate) fn shown_language(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::ACCEPT_LANGUAGE)?.to_str().ok()?;
    homesm_words::asked(value).map(str::to_owned)
}

/// The language the person chose, as HomeSM names it.
fn stored_language(core: &Core, p: &Principal) -> Option<String> {
    let m = lock(&core.model);
    m.people.get(&p.person)?.region.language.clone()
}

/// The address of the person's device for a module's set-up conversation:
/// only one that came straight from the home network, not from this
/// machine itself (a browser on the machine), not through the relay and not
/// through a tunnel module (module-protocol.md, "Set-up conversations"):
/// `peer` is none for the last two.
fn client_address(peer: Option<IpAddr>) -> Option<String> {
    let ip = peer?.to_canonical();
    (!ip.is_loopback() && !ip.is_unspecified() && access::is_home_network(ip)).then(|| ip.to_string())
}

/// The module of synced calendars.
const CALSYNC: &str = "calsync";

async fn module_setup(
    State(core): St,
    Auth(p): Auth,
    Peer(peer): Peer,
    FromAway(away): FromAway,
    headers: HeaderMap,
    Path(id): Path<String>,
    Body(b): Body<SetupStart>,
) -> R {
    // Linking a calendar needs Control of the home: the calendars it adds
    // are the asker's own, or the home's for one who may configure it
    // (api.md, "Synced calendars"). It makes the hub read an address the
    // asker gives, so never for a person whose rights hold only at some
    // hours (a guest) and never from away (through Remote Link or a
    // tunnel's door).
    let linking = id == CALSYNC && b.flow == "link_calendar" && !p.person.is_empty();
    if linking {
        if away {
            return Err(ApiError::forbidden(
                "a calendar is linked at home, not through Remote Link or a VPN",
            ));
        }
        if p.rights.valid.is_some() {
            return Err(ApiError::forbidden(
                "a person whose rights hold only at some hours does not link calendars",
            ));
        }
        if !p.is_admin() && p.rights.home < Right::Control {
            return Err(ApiError::forbidden(
                "linking a calendar needs the right to control the home",
            ));
        }
    }
    let may_configure = p.is_admin() || p.rights.home >= Right::Configure;
    let link_owner = match b.owner.as_deref() {
        _ if !linking => crate::calendar::Owner::Home,
        None | Some("me") => crate::calendar::Owner::Person(p.person.clone()),
        Some("home") if may_configure => crate::calendar::Owner::Home,
        Some("home") => {
            return Err(ApiError::forbidden(
                "only a person who may configure the home links a calendar as the home's",
            ));
        }
        Some(_) => return Err(ApiError::invalid("/owner", "me or home")),
    };
    // A home links at most 20 calendars; the conversation adds at most what
    // is left.
    let room = linking.then(|| {
        let m = lock(&core.model);
        let have = m
            .devices
            .values()
            .filter(|d| d.module == CALSYNC && d.home == p.home)
            .count();
        HOME_CALENDARS.saturating_sub(have)
    });
    if room == Some(0) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "limit",
            "a home links at most 20 calendars: remove one first",
        ));
    }
    if !linking
        && !p.is_admin()
        && p.rights.home < Right::Configure
        && !(p.building && p.installation >= Right::Configure)
    {
        return Err(ApiError::forbidden("you may not set up modules"));
    }
    // The module of synced calendars runs only while a home has one: "Link a
    // calendar" starts it when it is stopped, and keeps it a while.
    if id == CALSYNC {
        crate::calendars::handover::touched(&core);
    }
    if id == CALSYNC && !core.host.is_running(CALSYNC) && !core.is_safe_mode() {
        if !core.host.is_enabled(CALSYNC) {
            // Recorded as module.on, but not as this answer's change: the
            // person linked a calendar, and the page offers no Undo for it.
            crate::changes::in_home(
                Some(p.person.clone()),
                &p.home,
                turn_module(&core, CALSYNC, true, &p.person),
            )
            .await?;
        }
        // However long its start takes on a busy machine: only a start
        // that failed is refused.
        if !crate::host::Host::wait_started(&core, CALSYNC, crate::host::START_WAIT_MS).await {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "module_unavailable",
                "the calendars' module did not start; try again in a moment",
            ));
        }
    }
    // Programs on this machine are an administrator's to define.
    if id == crate::commands::PROGRAMS {
        p.need_admin()?;
    }
    // In a building, networks and the conversations that find devices are
    // the building's administrators'; a flat's people start one that proves
    // they hold what it adds (module-protocol.md, "Who holds the device").
    let held = if p.building && p.installation < Right::Configure {
        let possession = lock(&core.host.mods).get(&id).and_then(|m| {
            m.setup
                .iter()
                .find(|f| f.id == b.flow && f.purpose.as_deref() == Some(homesm_protocol::purpose::ADD))
                .and_then(|f| f.possession.clone())
        });
        match possession.as_deref() {
            Some(homesm_protocol::possession::ALWAYS) => Some(false),
            Some(homesm_protocol::possession::ON_REQUEST) => Some(true),
            _ => return Err(crate::building::installation_only()),
        }
    } else {
        None
    };
    if let Some(n) = &b.network {
        known_network(&core, &p, &id, n)?;
    }
    crate::building::room(&lock(&core.model), &p.home)?;
    let lang = language(&core, &p, &headers);
    let flow_asked = b.flow.clone();
    let mut params = json!({ "flow": b.flow });
    if held == Some(true) {
        params["possession"] = json!(true);
    }
    if let Some(l) = lang {
        params["language"] = json!(l);
    }
    if let Some(n) = b.network {
        params["network"] = json!(n);
    }
    if let Some(a) = client_address(peer) {
        params["client_address"] = json!(a);
    }
    if let Some(r) = room {
        params["room"] = json!(r);
    }
    let mut step = core
        .host
        .setup_call(&id, method::SETUP_START, params)
        .await
        .map_err(ApiError::module)?;
    if let Some(f) = step.get("flow_id").and_then(Json::as_str) {
        core.host.remember_flow(f, &id, Some(&p.person));
        if linking {
            crate::calendars::linking(&core, f, link_owner, &p.person);
        }
        // What the conversation adds is this home's.
        lock(&core.adding).flow(&id, f, &p.home, now_ms(), Some(held.is_some()));
    }
    // A network it sets up is this home's.
    crate::networks::began(&core, &id, &flow_asked, &p.home, &step);
    crate::building::step_for(&lock(&core.model), &id, &p.home, &mut step);
    ok(step)
}

#[derive(Deserialize)]
struct StepBody {
    input: Map<String, Json>,
}

async fn setup_step(State(core): St, Auth(p): Auth, Path(flow): Path<String>, Body(b): Body<StepBody>) -> R {
    // A conversation of the synced calendars' module is its starter's: one
    // who links their own calendar, or allows writing into their account.
    let own_calsync = core.host.flow_module(&flow).as_deref() == Some(CALSYNC)
        && core.host.flow_person(&flow).as_deref() == Some(p.person.as_str());
    if own_calsync {
        crate::calendars::handover::touched(&core);
        crate::calendars::linking_moved(&core, &flow);
    }
    // A reconnect conversation is for one device: configuring it is enough.
    match crate::reconnect::device_of(&core, &flow) {
        _ if own_calsync => {}
        Some(device) => visible_device(&core, &p, &device, Right::Configure)?,
        // A conversation a flat's people started in their flat.
        None if p.building
            && p.installation < Right::Configure
            && (p.is_admin() || p.rights.home >= Right::Configure)
            && lock(&core.adding).held(&flow, &p.home, now_ms()) => {}
        None if p.building && p.installation < Right::Configure => {
            return Err(crate::building::installation_only());
        }
        None if !p.is_admin() && p.rights.home < Right::Configure => {
            return Err(ApiError::forbidden("you may not set up modules"));
        }
        None => {}
    }
    let module = core
        .host
        .flow_module(&flow)
        .ok_or_else(|| ApiError::not_found("set-up conversation"))?;
    // The core alone marks a description as the marketplace's, when it
    // installs an item, and asks for the check for sharing.
    if module == crate::marketplace::DESCRIBED
        && (b.input.contains_key("marketplace") || b.input.contains_key("share"))
    {
        return Err(ApiError::bad_request(
            "marketplace and share are answers of the core's alone: a description is marked as the marketplace's when \
             an item is installed, and checked for sharing with POST /marketplace/share",
        ));
    }
    // A progress step that moved on by itself is answered from what the
    // module sent, when the input is empty. An answer to anything else means
    // that step was seen (on the event connection): it is dropped.
    let kept = lock(&core.host.flow_steps).remove(&flow);
    if b.input.is_empty()
        && let Some(mut step) = kept
    {
        crate::building::step_for(&lock(&core.model), &module, &p.home, &mut step);
        return ok(step);
    }
    let mut step = core
        .host
        .setup_call(
            &module,
            method::SETUP_STEP,
            json!({ "flow_id": flow, "input": b.input }),
        )
        .await
        .map_err(ApiError::module)?;
    if let Some(f) = step.get("flow_id").and_then(Json::as_str) {
        core.host.remember_flow(f, &module, Some(&p.person));
        let mut a = lock(&core.adding);
        let now = now_ms();
        // A module may answer under a new id: it is the same conversation.
        let home = a
            .flow_home(f)
            .or_else(|| a.flow_home(&flow))
            .unwrap_or_else(|| p.home.clone());
        let held = a.held(&flow, &home, now) || a.held(f, &home, now);
        a.flow(&module, f, &home, now, Some(held));
    }
    crate::reconnect::step(&core, &step);
    crate::networks::followed(&core, &module, Some(&flow), &step);
    // A conversation of the module for described devices that ended may
    // have saved or removed one of the home's own descriptions.
    if module == crate::marketplace::DESCRIBED && step["step"]["kind"] == "done" {
        tokio::spawn(crate::marketplace::refresh_own_brands(core.clone()));
    }
    crate::building::step_for(&lock(&core.model), &module, &p.home, &mut step);
    ok(step)
}

/// The catalogue changes only with the program, and every page that opens
/// asks for it: a page that has it is told so (`304`), and it is
/// compressed once, on the first request.
async fn catalogue(headers: HeaderMap) -> R {
    static SERVED: std::sync::OnceLock<(String, bytes::Bytes)> = std::sync::OnceLock::new();
    let plain = || serde_json::to_vec(Catalogue::get()).map_err(|e| ApiError::internal(e.to_string()));
    let (tag, gz) = match SERVED.get() {
        Some(s) => s,
        None => {
            let text = plain()?;
            // Weak: the same for the compressed text and the plain one.
            let tag = format!("W/{}", homesm_dav::etag(&text));
            SERVED.get_or_init(|| (tag, crate::maps::gzip(&text).into()))
        }
    };
    let has_it = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|m| m.split(',').any(|t| t.trim() == tag || t.trim() == "*"));
    let kept = [
        (header::ETAG, tag.as_str()),
        // Kept, and asked about each time it is used.
        (header::CACHE_CONTROL, "no-cache"),
        (header::VARY, "Accept-Encoding"),
    ];
    if has_it {
        return Ok((StatusCode::NOT_MODIFIED, kept).into_response());
    }
    let json = [(header::CONTENT_TYPE, "application/json")];
    Ok(if crate::web::takes_gzip(&headers) {
        (kept, json, [(header::CONTENT_ENCODING, "gzip")], gz.clone()).into_response()
    } else {
        (kept, json, plain()?).into_response()
    })
}

// ------------------------------------------------------------------ notifications

async fn notifications(State(core): St, Auth(p): Auth) -> R {
    let from = now_ms() - crate::core::KEEP_NOTIFICATIONS_MS;
    let n = lock(&core.notifications);
    let list: Vec<Json> = n
        .iter()
        .rev()
        .filter(|x| x.person == p.person && x.at >= from)
        .take(200)
        .map(|x| x.json())
        .collect();
    ok(json!(list))
}

/// An answer the rules took that could not be written: the same answer sent
/// again is written, and taken no second time.
pub(crate) fn answer_not_kept(e: String) -> ApiError {
    ApiError::internal(format!(
        "the answer was taken but could not be saved, send it again: {e}"
    ))
}

#[derive(Deserialize, Default)]
struct Answer {
    action: Option<String>,
}

async fn notification_answer(
    State(core): St,
    Auth(p): Auth,
    Peer(peer): Peer,
    Path(id): Path<String>,
    Body(b): Body<Answer>,
) -> R {
    let answer = b
        .action
        .clone()
        .unwrap_or_else(|| crate::notifications::NO_ANSWER.into());
    let (rec, first) = {
        let mut n = lock(&core.notifications);
        let rec = n
            .iter_mut()
            .find(|x| x.id == id && x.person == p.person)
            .ok_or_else(|| ApiError::not_found("notification"))?;
        if let Some(a) = &b.action {
            let known = rec
                .body
                .get("actions")
                .and_then(Json::as_array)
                .is_some_and(|acts| acts.iter().any(|x| x["id"] == json!(a)));
            if !known {
                return Err(ApiError::invalid(
                    "/action",
                    "this notification has no such action",
                ));
            }
        }
        let first = rec.answered.is_none();
        if first {
            rec.answered = Some(answer.clone());
        }
        (rec.clone(), first)
    };
    // Who answered becomes the run's person, with whether they were on the
    // home network as the access check decides it for this request. The run
    // that takes it and the notification are on the disk before the answer is
    // acknowledged: a power cut never brings back the wait it ended. Sent
    // again, it is the answer given that is kept, and no run takes it twice.
    if first {
        let by = homesm_rules::Answerer {
            person: p.person.clone(),
            at_home: peer.is_some_and(access::is_home_network),
        };
        crate::automation::answer_by(&core, &id, &answer, Some(by));
        crate::notifications::tell(&core, &rec);
    }
    let home = rec.body["home"].as_str().unwrap_or(FIRST_HOME);
    let given = rec.answered.as_deref().unwrap_or(&answer);
    crate::automation::answer_kept(&core, home, vec![id], given)
        .await
        .map_err(answer_not_kept)?;
    no_content()
}

// ------------------------------------------------------------------ history

#[derive(Deserialize)]
struct SamplesQuery {
    device: String,
    part: String,
    capability: String,
    value: String,
    from: String,
    to: Option<String>,
    resolution: Option<String>,
}

async fn history_samples(State(core): St, Auth(p): Auth, Query(q): Query<SamplesQuery>) -> R {
    visible_device(&core, &p, &q.device, Right::See)?;
    // Of a device the common areas share, the history only when the grant gives it.
    if crate::building::shared(&lock(&core.model), &p.home, &q.device)
        .is_some_and(|s| !s.history || !s.covers(&q.part))
    {
        return Err(ApiError::forbidden(
            "the building does not share this device's history",
        ));
    }
    let from =
        parse_rfc3339(&q.from).ok_or_else(|| ApiError::invalid("/from", "an RFC 3339 instant is needed"))?;
    let to = match &q.to {
        Some(t) => {
            parse_rfc3339(t).ok_or_else(|| ApiError::invalid("/to", "an RFC 3339 instant is needed"))?
        }
        None => now_ms(),
    };
    if to < from {
        return Err(ApiError::invalid("/to", "must not be before from"));
    }
    let res = q.resolution.clone().unwrap_or_else(|| "raw".into());
    let key = (
        q.device.clone(),
        q.part.clone(),
        q.capability.clone(),
        q.value.clone(),
    );
    let def = Catalogue::get()
        .capability(&q.capability)
        .and_then(|c| c.value(&q.value))
        .cloned()
        .ok_or_else(|| ApiError::not_found("value"))?;
    let numeric = def.kind.is_numeric();
    // Where the value's last stored reading is to be looked for.
    let (vid, known) = {
        let m = lock(&core.model);
        (
            m.value_ids.get(&key).copied(),
            history::known_report(&m, &key, !numeric),
        )
    };
    let unit = def.unit.clone().unwrap_or_default();
    let Some(vid) = vid else {
        return ok(json!({ "unit": unit, "resolution": res, "points": [] }));
    };
    let total = matches!(def.statistics.as_deref(), Some("total" | "net"));
    let limit = history::MAX_POINTS;
    let mut hourly_before = None;
    let points: Vec<Json> = match res.as_str() {
        // The readings and the state changes not written yet, read on the
        // database thread beside the files, as the views below.
        "raw" if numeric => {
            let shared = core.history.clone();
            let rows = core
                .db
                .call(move |dbs| history::read_raw_numbers(dbs, &shared, vid, (from, to), limit, known))
                .await?;
            rows.into_iter().map(|(t, v)| json!([t, v])).collect()
        }
        "raw" => {
            let shared = core.history.clone();
            let rows = core
                .db
                .call(move |dbs| history::read_raw_states(dbs, &shared, vid, (from, to), limit, known))
                .await?;
            let boolean = def.kind == homesm_base::catalogue::ValueType::Boolean;
            rows.into_iter()
                .map(|(t, s)| {
                    if boolean {
                        json!([t, s != 0])
                    } else {
                        json!([t, s])
                    }
                })
                .collect()
        }
        "5m" | "1h" => {
            let hour = res == "1h";
            // What is not written yet, as `GET /energy` takes it: the periods
            // that ended and wait for the next batch, and the one that
            // runs, each in place of a stored row of its period. So a newer
            // period is never given without the ones before it that a gap's
            // reading ended (the InfluxDB export reads from the newest hour
            // it wrote with a row).
            let shared = core.history.clone();
            let read = core
                .db
                .call(move |dbs| history::read_series(dbs, &shared, vid, (from, to), hour, limit))
                .await?;
            hourly_before = read.hourly_before;
            read.rows.iter().map(|r| stat_point(r, total)).collect()
        }
        _ => return Err(ApiError::invalid("/resolution", "raw, 5m or 1h")),
    };
    let mut v = json!({ "unit": unit, "resolution": res, "points": points });
    if let Some(t) = hourly_before {
        v["hourly_before"] = json!(t);
    }
    ok(v)
}

/// A statistics row as a series' point: `[time, sum]` for a total,
/// `[time, mean, min, max]` for a measurement, followed by the words of its
/// flags when it has any.
fn stat_point(r: &history::StatRow, total: bool) -> Json {
    let mut p = if total {
        vec![json!(r.start), json!(r.sum)]
    } else {
        vec![json!(r.start), json!(r.mean), json!(r.min), json!(r.max)]
    };
    if r.flags != 0 {
        p.push(json!(history::flag_words(r.flags)));
    }
    Json::Array(p)
}

#[derive(Deserialize)]
struct ActivityQuery {
    device: Option<String>,
    place: Option<String>,
    rule: Option<String>,
    person: Option<String>,
    before: Option<String>,
    limit: Option<usize>,
}

async fn history_activity(State(core): St, Auth(p): Auth, Query(q): Query<ActivityQuery>) -> R {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let before = match &q.before {
        Some(b) => b
            .strip_prefix("a_")
            .and_then(|x| x.parse::<i64>().ok())
            .ok_or_else(|| ApiError::invalid("/before", "an entry id"))?,
        None => i64::MAX,
    };
    if let Some(d) = &q.device {
        visible_device(&core, &p, d, Right::See)?;
    }
    // The devices of the place asked for that the person sees; none named
    // when that is every device.
    let visible: Option<HashSet<String>> = (q.place.is_some() || !p.read_all).then(|| {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| {
                q.place
                    .as_ref()
                    .is_none_or(|pl| d.place.as_ref().is_some_and(|dp| m.place_contains(pl, dp)))
            })
            .filter(|d| p.read_all || p.device_right(&m, &d.id) >= Right::See)
            .map(|d| d.id.clone())
            .collect()
    });
    let (device_homes, shared) = {
        let m = lock(&core.model);
        let homes = m
            .devices
            .values()
            .map(|d| (d.id.clone(), d.home.clone()))
            .collect();
        let shared = m
            .devices
            .keys()
            .filter(|d| crate::building::shared(&m, &p.home, d).is_some())
            .cloned()
            .collect();
        (homes, shared)
    };
    let filter = history::ActivityFilter {
        home: Some(p.home.clone()),
        device_homes,
        shared,
        device: q.device.clone(),
        devices: visible,
        rule: q.rule.clone(),
        person: q.person.clone(),
    };
    // What is not written yet and the files, read together on the
    // database thread: a batch being written is in one of them.
    let shared = core.history.clone();
    let mut entries = core
        .db
        .call(move |dbs| {
            let mut entries: Vec<history::ActivityRow> = lock(&shared)
                .unwritten_activity()
                .filter(|a| a.id < before && filter.matches(a))
                .take(limit)
                .cloned()
                .collect();
            if entries.len() < limit {
                let need = limit - entries.len();
                let start = entries.last().map(|a| a.id).unwrap_or(before);
                for a in history::read_activity(dbs, &filter, start, need, now_ms())? {
                    if !entries.iter().any(|e| e.id == a.id) {
                        entries.push(a);
                    }
                }
            }
            Ok(entries)
        })
        .await?;
    entries.sort_by_key(|a| -a.id);
    entries.truncate(limit);
    let mut v = json!({ "entries": entries.iter().map(|a| a.json_for(&p.home)).collect::<Vec<_>>() });
    if entries.len() == limit
        && let Some(last) = entries.last()
    {
        v["next"] = json!(format!("a_{}", last.id));
    }
    ok(v)
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod tests_ai_tools;
#[cfg(test)]
mod tests_programs;
