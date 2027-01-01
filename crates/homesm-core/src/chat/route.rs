//! Chat's routes as three entries of the API's router: `/chat`,
//! `/chat/{*rest}` and `/people/{id}/chat` each come to [`dispatch`], which
//! finds the route in the tables of chat's concerns ([`Route`], one table
//! for each, joined in `chat::routes`) and calls its handler. A table is
//! code, not something the start builds: chat's routes hold nothing in
//! memory beyond the three entries, whether chat is on or never was,
//! and the router's own table of every route stays the size it is
//! without chat.
//!
//! A route answers as axum's router answers it: a `GET` route also answers
//! `HEAD`, without the body; a path of chat with another method is `405`
//! with `Allow`; a path that is none of chat's is `404 not_found`, as any
//! path of the API that is not there. Its handler reads the path's ids
//! with [`Path`], as it would with axum's.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::api::ApiError;
use crate::core::Core;

/// A handler of chat called with the request and the core.
pub type Call = fn(Request, Arc<Core>) -> Pin<Box<dyn Future<Output = Response> + Send>>;

/// The methods chat's routes answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    Put,
    Post,
    Patch,
    Delete,
}

impl Verb {
    fn of(m: &Method) -> Option<Verb> {
        Some(match *m {
            Method::GET | Method::HEAD => Verb::Get,
            Method::PUT => Verb::Put,
            Method::POST => Verb::Post,
            Method::PATCH => Verb::Patch,
            Method::DELETE => Verb::Delete,
            _ => return None,
        })
    }

    /// As `Allow` names it; a `GET` route answers `HEAD` too.
    fn allow(self) -> &'static str {
        match self {
            Verb::Get => "GET,HEAD",
            Verb::Put => "PUT",
            Verb::Post => "POST",
            Verb::Patch => "PATCH",
            Verb::Delete => "DELETE",
        }
    }
}

/// One route of chat: a method, a path below `/api/v1` whose `{…}` parts
/// are ids, and its handler.
pub struct Route {
    pub verb: Verb,
    pub path: &'static str,
    pub call: Call,
}

/// A [`Route`] to a handler, as `get(handler)` names one in a router.
macro_rules! route {
    ($verb:ident, $path:literal, $handler:path) => {
        $crate::chat::route::Route {
            verb: $crate::chat::route::Verb::$verb,
            path: $path,
            call: |req, core| axum::handler::Handler::call($handler, req, core),
        }
    };
}
pub(crate) use route;

/// The most `{…}` parts a path of chat has.
const MAX_IDS: usize = 2;

/// The `{…}` parts of the path a route matched, in order, decoded.
#[derive(Debug, Clone)]
struct Ids(Vec<String>);

/// Whether `path` is the route's `pattern`, without taking anything.
fn matches(pattern: &str, path: &str) -> bool {
    let (mut a, mut b) = (pattern.split('/'), path.split('/'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(p), Some(s)) if p.starts_with('{') => {
                if s.is_empty() {
                    return false;
                }
            }
            (Some(p), Some(s)) if p == s => {}
            _ => return false,
        }
    }
}

/// The ids of a path that [`matches`] the pattern; `None` when one is not
/// text once its `%XX` are decoded.
fn ids(pattern: &str, path: &str) -> Option<Vec<String>> {
    pattern
        .split('/')
        .zip(path.split('/'))
        .filter(|(p, _)| p.starts_with('{'))
        .take(MAX_IDS)
        .map(|(_, s)| decode(s))
        .collect()
}

/// A segment of a path with its `%XX` decoded, as axum's `Path` gives it.
fn decode(s: &str) -> Option<String> {
    if !s.contains('%') {
        return Some(s.to_owned());
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A path's ids as a handler of chat takes them: one as a `String`, two as
/// a pair, as axum's `Path` gives them.
pub struct Path<T>(pub T);

/// What [`Path`] makes of a route's ids.
pub trait FromIds: Sized {
    fn from_ids(ids: Vec<String>) -> Option<Self>;
}

impl FromIds for String {
    fn from_ids(ids: Vec<String>) -> Option<String> {
        let [a]: [String; 1] = ids.try_into().ok()?;
        Some(a)
    }
}

impl FromIds for (String, String) {
    fn from_ids(ids: Vec<String>) -> Option<(String, String)> {
        let [a, b]: [String; 2] = ids.try_into().ok()?;
        Some((a, b))
    }
}

impl<T: FromIds, S: Send + Sync> FromRequestParts<S> for Path<T> {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .remove::<Ids>()
            .and_then(|i| T::from_ids(i.0))
            .map(Path)
            .ok_or_else(|| ApiError::not_found("resource"))
    }
}

/// Every route of chat, by concern (`chat::routes` joins them).
pub type Tables = &'static [&'static [Route]];

/// A request to one of chat's three entries: its route's handler, `405`
/// for a path of chat with another method, else `404`.
pub async fn dispatch(tables: Tables, core: Arc<Core>, mut req: Request) -> Response {
    let Some(verb) = Verb::of(req.method()) else {
        return answer_allow(tables, req.uri().path());
    };
    let head = req.method() == Method::HEAD;
    let found = tables
        .iter()
        .flat_map(|t| t.iter())
        .find(|r| r.verb == verb && matches(r.path, req.uri().path()));
    let Some(r) = found else {
        return answer_allow(tables, req.uri().path());
    };
    let Some(ids) = ids(r.path, req.uri().path()) else {
        return ApiError::new(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "an id of the path is not text",
        )
        .into_response();
    };
    req.extensions_mut().insert(Ids(ids));
    let answer = (r.call)(req, core).await;
    if head {
        let (parts, _) = answer.into_parts();
        return Response::from_parts(parts, Body::empty());
    }
    answer
}

/// A path of chat asked with a method it does not answer: `405` with the
/// methods it does; a path that is none of chat's: `404`.
fn answer_allow(tables: Tables, path: &str) -> Response {
    let allow: Vec<&str> = tables
        .iter()
        .flat_map(|t| t.iter())
        .filter(|r| matches(r.path, path))
        .map(|r| r.verb.allow())
        .collect();
    if allow.is_empty() {
        return ApiError::not_found("resource").into_response();
    }
    let mut r = StatusCode::METHOD_NOT_ALLOWED.into_response();
    if let Ok(v) = HeaderValue::from_str(&allow.join(",")) {
        r.headers_mut().insert(header::ALLOW, v);
    }
    r
}

/// The handler of the three entries.
pub async fn entry(State(core): State<Arc<Core>>, req: Request) -> Response {
    dispatch(super::ROUTES, core, req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{As, call, home, person, session};
    use crate::model::Rights;

    #[tokio::test]
    async fn the_entries_answer_as_the_router_did() {
        let h = home().await;
        let amy = person(&h.core, "amy", Rights::administrator()).await;
        let s = session(&h.core, &amy);
        let ask = |method: &'static str, path: String| {
            let core = h.core.clone();
            let s = s.clone();
            async move { call(&core, As::Cookie(&s), Some("127.0.0.1"), method, &path, None, &[]).await }
        };
        let a = ask("GET", "/chat".into()).await;
        assert_eq!(
            (a.status, a.json.clone()),
            (StatusCode::OK, serde_json::json!({ "on": false }))
        );
        // HEAD as GET, without the body.
        let a = ask("HEAD", "/chat".into()).await;
        assert_eq!((a.status, a.text.as_str()), (StatusCode::OK, ""));
        // Another method of a path of chat: 405, with the methods it has.
        let a = ask("DELETE", "/chat".into()).await;
        assert_eq!(a.status, StatusCode::METHOD_NOT_ALLOWED);
        let a = ask("OPTIONS", "/chat/conversations/cv_a/messages/m_b".into()).await;
        assert_eq!(a.status, StatusCode::METHOD_NOT_ALLOWED);
        // None of chat's paths: 404, as any path of the API that is not there.
        for p in ["/chat/nothing", "/chat/conversations/cv_a/nothing"] {
            let a = ask("GET", p.into()).await;
            assert_eq!((a.status, a.code()), (StatusCode::NOT_FOUND, "not_found"), "{p}");
        }
        // A person's own settings, through the third entry.
        let a = ask("GET", format!("/people/{amy}/chat")).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.json);
        // The ids reach the handler: chat is off, as for any conversation.
        let a = ask("GET", "/chat/conversations/cv_abc".into()).await;
        assert_eq!(a.code(), "chat_off", "{}", a.json);
    }

    #[tokio::test]
    async fn allow_names_every_method_of_the_path() {
        let a = answer_allow(super::super::ROUTES, "/chat/conversations/cv_a/messages/m_b");
        assert_eq!(a.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(a.headers()[header::ALLOW], "GET,HEAD,PATCH,DELETE");
        let a = answer_allow(super::super::ROUTES, "/chat/elsewhere");
        assert_eq!(a.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_path_matches_its_pattern_only_and_gives_its_ids_decoded() {
        let p = "/chat/conversations/{cv}/messages/{m}/pin";
        assert!(matches(p, "/chat/conversations/cv_a/messages/m_b/pin"));
        for other in [
            "/chat/conversations/cv_a/messages/m_b",
            "/chat/conversations/cv_a/messages/m_b/pin/",
            "/chat/conversations//messages/m_b/pin",
            "/chat/conversations/cv_a/messages/m_b/pins",
        ] {
            assert!(!matches(p, other), "{other}");
        }
        assert_eq!(
            ids(p, "/chat/conversations/cv_a/messages/m%5Fb/pin"),
            Some(vec!["cv_a".to_owned(), "m_b".to_owned()])
        );
        assert_eq!(ids("/chat/pictures/{cp}", "/chat/pictures/%FF"), None);
        assert_eq!(ids("/chat/pictures/{cp}", "/chat/pictures/%4"), None);
        assert_eq!(String::from_ids(vec!["a".into(), "b".into()]), None);
    }

    #[test]
    fn every_route_of_chat_is_one_of_the_contracts_and_each_is_once() {
        // The contract's paths of chat and their methods (openapi.yaml).
        let yaml = include_str!("../../../../contracts/api/openapi.yaml");
        let mut contract = std::collections::BTreeSet::new();
        let mut path: Option<&str> = None;
        for l in yaml.lines() {
            if let Some(p) = l.strip_prefix("  /").and_then(|p| p.strip_suffix(':')) {
                path = Some(p).filter(|p| p.starts_with("chat") || (p.starts_with("people/{id}/chat")));
                continue;
            }
            if !l.starts_with("    ") || l.starts_with("     ") {
                if !l.starts_with(' ') {
                    path = None;
                }
                continue;
            }
            let Some(p) = path else { continue };
            let m = l.trim().trim_end_matches(':');
            if ["get", "put", "post", "patch", "delete"].contains(&m) {
                contract.insert((m.to_uppercase(), format!("/{p}")));
            }
        }
        let mut ours = std::collections::BTreeSet::new();
        for r in super::super::ROUTES.iter().flat_map(|t| t.iter()) {
            let m = r.verb.allow().split(',').next().unwrap_or_default().to_owned();
            assert!(ours.insert((m, r.path.to_owned())), "twice: {}", r.path);
            assert!(
                r.path.split('/').filter(|s| s.starts_with('{')).count() <= MAX_IDS,
                "{}",
                r.path
            );
        }
        assert!(
            contract.len() > 20,
            "the contract's paths of chat were read: {contract:?}"
        );
        assert_eq!(ours, contract);
    }
}
