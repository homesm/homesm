//! What the web UI asks the core about AI assistants, under
//! `/api/v1/assistants` (docs/contracts/api.md, "AI assistants"): the
//! connections and the setting for Settings › AI assistants, withdrawing a
//! connection, and the page that asks a person what an assistant from away
//! may do (docs/contracts/mcp.md, "The page that asks").

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use homesm_base::time::{format_rfc3339, now_ms};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, need_session, no_content, ok};
use crate::core::{Core, TokenRec, lock};
use crate::model::Right;

use super::super::{KIND, MAX_CONNECTIONS, PATH, Via};
use super::clients::{self, Kind, NotKnown};
use super::grants::{self, Code};
use super::{
    Counted, DOCUMENT_FETCH, FETCHES_PER_MINUTE, MAX_PARAM, MAX_PARAMS, MAX_SCOPE, at_remote_link, base,
    open, resource, resource_asked, set_away, through_gateway,
};

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/assistants", get(list).patch(change))
        .route("/assistants/authorize", post(authorize))
        .route("/assistants/{id}", delete(withdraw))
}

// ------------------------------------------------------------------ Settings › AI assistants

/// `Assistants`: the connections the asker sees, and the setting.
fn assistants_json(core: &Core, p: &Principal) -> Json {
    let everyone = p.is_admin();
    let mut list: Vec<TokenRec> = lock(&core.tokens)
        .values()
        .filter(|t| {
            t.kind == KIND && t.home.as_deref() == Some(p.home.as_str()) && (everyone || t.person == p.person)
        })
        .cloned()
        .collect();
    list.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
    let names: BTreeMap<String, String> = {
        let m = lock(&core.model);
        list.iter()
            .filter_map(|t| m.people.get(&t.person).map(|x| (x.id.clone(), x.name.clone())))
            .collect()
    };
    let st = lock(&core.mcp.oauth.st);
    let connections: Vec<Json> = list
        .iter()
        .map(|t| {
            let grant = st.grants.get(&t.id);
            let mut j = json!({
                "id": t.id, "name": t.name,
                "level": if t.rights.home >= Right::Control { "control" } else { "see" },
                "away": grant.is_some(),
                "person": t.person,
                "person_name": names.get(&t.person).cloned().unwrap_or_default(),
                "made": format_rfc3339(t.created),
            });
            if let Some(g) = grant {
                j["host"] = json!(g.client_host);
                if let Some(e) = t.expires {
                    j["ends"] = json!(format_rfc3339(e));
                }
            }
            if let Some(u) = t.last_used {
                j["last_used"] = json!(format_rfc3339(u));
            }
            j
        })
        .collect();
    let mut v = json!({ "away": st.away, "connections": connections });
    if let Some(c) = at_remote_link(core) {
        v["address"] = json!(format!("{}{PATH}", c.address));
    }
    v
}

async fn list(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    grants::prune(&core, now_ms()).await;
    ok(assistants_json(&core, &p))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    away: bool,
}

/// Lets assistants connect from away, or stops it: the installation's
/// setting, for an administrator.
async fn change(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Change>) -> R {
    p.need_installation(Right::Administer)?;
    set_away(&core, b.away, Some(&p.person)).await?;
    ok(assistants_json(&core, &p))
}

/// Withdraws a connection: the asker's own, or anyone's in the home for an
/// administrator.
async fn withdraw(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let found = lock(&core.tokens)
        .values()
        .find(|t| {
            t.id == id
                && t.kind == KIND
                && t.home.as_deref() == Some(p.home.as_str())
                && (t.person == p.person || p.is_admin())
        })
        .cloned();
    let Some(t) = found else {
        return Err(ApiError::not_found("connection"));
    };
    if grants::end(&core, &t.id, None).await.is_none() {
        return Err(ApiError::not_found("connection"));
    }
    let whose = if t.person == p.person {
        String::new()
    } else {
        let name = lock(&core.model)
            .people
            .get(&t.person)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        format!(" of {name}")
    };
    core.activity_in(
        &p.home,
        "person",
        None,
        None,
        None,
        None,
        None,
        Some("confirmed"),
        Some(&p.cause()),
        Some(format!("withdrew the AI assistant “{}”{whose}", t.name)),
    );
    no_content()
}

// ------------------------------------------------------------------ the page that asks

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    /// The parameters `/oauth/authorize` was opened with.
    request: BTreeMap<String, Json>,
    decision: Option<Decision>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    See,
    Control,
    Deny,
}

fn at_request(code: &'static str, status: StatusCode, field: &str, msg: impl Into<String>) -> ApiError {
    let mut e = ApiError::new(status, code, msg);
    e.field = Some(format!("/request/{field}"));
    e
}

/// What the page at `/oauth/authorize` asks: who the client of its request
/// is and what the person may allow, or, with the person's decision, where
/// the browser goes now.
async fn authorize(
    State(core): State<Arc<Core>>,
    via: Via,
    headers: HeaderMap,
    Auth(p): Auth,
    Body(b): Body<Asked>,
) -> R {
    need_session(&p)?;
    if !open(&core, via) {
        return Err(ApiError::not_found("page"));
    }
    let base =
        base(&headers).ok_or_else(|| ApiError::bad_request("the request names no host this home can be"))?;
    if b.request.len() > MAX_PARAMS {
        return Err(ApiError::invalid("/request", "at most 32 parameters"));
    }
    let text = |k: &str| -> Result<Option<&str>, ApiError> {
        match b.request.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(ApiError::invalid(format!("/request/{k}"), "text is needed")),
        }
    };
    let now = now_ms();

    // Who the client is and where it is answered. Wrong, the page says so
    // and nothing is sent on.
    let unknown = || {
        at_request(
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
            "client_id",
            "no such client: neither one registered here nor the https address of a client's own document",
        )
    };
    let client_id = text("client_id")?
        .filter(|c| !c.is_empty() && c.len() <= MAX_PARAM)
        .ok_or_else(unknown)?;
    // A client's document is fetched from wherever its id says: a person
    // makes the home do that a few times a minute, and the home a few at
    // one time. While the table of what is counted is full the person's
    // fetches are not counted, and the second limit alone holds.
    let wait = |seconds: i64, msg: &str| {
        let mut e = at_request("limit_reached", StatusCode::TOO_MANY_REQUESTS, "client_id", msg);
        e.retry_after_s = Some(seconds);
        e
    };
    if clients::would_fetch(&core, client_id, now)
        && let Counted::Over(seconds) =
            core.mcp
                .oauth
                .count(&format!("fetch:{}", p.person), now, FETCHES_PER_MINUTE)
    {
        return Err(wait(
            seconds,
            "at most 6 clients' documents are fetched for one person in a minute",
        ));
    }
    let client = clients::resolve(&core, client_id, now)
        .await
        .map_err(|e| match e {
            NotKnown::Unknown => unknown(),
            NotKnown::Unreadable(why) => at_request(
                "client_unreadable",
                StatusCode::BAD_GATEWAY,
                "client_id",
                format!("the client's own document could not be read: {why}"),
            ),
            NotKnown::Busy => wait(
                DOCUMENT_FETCH.as_secs() as i64,
                "4 clients' documents are being fetched: try again in a moment",
            ),
        })?;
    let refused = || {
        at_request(
            "redirect_refused",
            StatusCode::UNPROCESSABLE_ENTITY,
            "redirect_uri",
            "the redirect address is not one of the client's",
        )
    };
    let redirect = match text("redirect_uri")? {
        Some(r) if clients::redirect_allowed(&client.redirects, r) => r.to_owned(),
        Some(_) => return Err(refused()),
        // Left out: the client's one address, unless that is a port on the
        // person's own computer, which only the client knows.
        None => match client.redirects.as_slice() {
            [one] if !clients::on_own_computer(one) => one.clone(),
            _ => return Err(refused()),
        },
    };
    let own_computer = clients::on_own_computer(&redirect);
    let redirect_host = clients::host_of(&redirect).unwrap_or_default();
    let host = match client.kind {
        Kind::Document => clients::host_of(&client.id).unwrap_or_default(),
        Kind::Registered => redirect_host.clone(),
    };

    // From here on a client known by its own document is told what is
    // wrong, at its redirect address, without a click. A client that
    // registered itself is anyone, and its redirect address any site: for
    // it the page says what is wrong and the browser stays, so that a link
    // to this page sends nobody on to a stranger's site unasked.
    let state = text("state")?.filter(|s| s.len() <= MAX_PARAM);
    // The resource the connection is asked for: this home's MCP endpoint
    // when none is named, or the listing's address at the connector gateway.
    // A client that came through the gateway read the gateway's metadata,
    // whose issuer is not this home: it is answered without `iss`.
    let asked = match text("resource")? {
        None => Some(resource(&base)),
        Some(r) if r.len() > MAX_PARAM => None,
        Some(r) => resource_asked(&core, &base, r),
    };
    let own_issuer = !asked.as_deref().is_some_and(|r| through_gateway(&core, r));
    let back = |params: &[(&str, &str)]| -> R {
        let mut all: Vec<(&str, &str)> = params.to_vec();
        if let Some(s) = state {
            all.push(("state", s));
        }
        if own_issuer {
            all.push(("iss", base.as_str()));
        }
        ok(json!({ "redirect": clients::answer(&redirect, &all) }))
    };
    let fault = |field: &str, error: &str, description: &str| -> R {
        match client.kind {
            Kind::Document => back(&[("error", error), ("error_description", description)]),
            Kind::Registered => Err(at_request(
                "invalid",
                StatusCode::UNPROCESSABLE_ENTITY,
                field,
                format!("{error}: {description}"),
            )),
        }
    };
    if text("state")?.is_some_and(|s| s.len() > MAX_PARAM) {
        return fault("state", "invalid_request", "state is at most 2,000 characters");
    }
    if text("response_type")? != Some("code") {
        return fault(
            "response_type",
            "unsupported_response_type",
            "response_type must be code",
        );
    }
    let Some(challenge) = text("code_challenge")?.filter(|c| grants::pkce_text(c)) else {
        return fault(
            "code_challenge",
            "invalid_request",
            "code_challenge is needed: 43 to 128 characters (PKCE)",
        );
    };
    if text("code_challenge_method")? != Some("S256") {
        return fault(
            "code_challenge_method",
            "invalid_request",
            "code_challenge_method must be S256",
        );
    }
    let Some(asked) = asked else {
        return fault(
            "resource",
            "invalid_target",
            "resource is not this home's MCP address",
        );
    };
    let wants_control = match text("scope")? {
        None => true,
        Some(s) if s.len() > MAX_SCOPE => {
            return fault("scope", "invalid_scope", "scope is at most 200 characters");
        }
        Some(s) => {
            let mut known = s
                .split_whitespace()
                .filter(|v| matches!(*v, "see" | "control"))
                .peekable();
            if known.peek().is_none() && !s.trim().is_empty() {
                return fault("scope", "invalid_scope", "the scopes are see and control");
            }
            s.trim().is_empty() || known.any(|v| v == "control")
        }
    };
    let may_control = p.rights.widest() >= Right::Control;
    let levels: Vec<&str> = if wants_control && may_control {
        vec!["see", "control"]
    } else {
        vec!["see"]
    };

    let level = match b.decision {
        None => {
            return ok(json!({
                "client": {
                    "name": client.name, "host": host, "redirect_host": redirect_host,
                    "own_computer": own_computer,
                    "known_by": match client.kind { Kind::Document => "document", Kind::Registered => "registration" },
                },
                "levels": levels,
            }));
        }
        // Cancel is the person's click: the client is told, whoever it is.
        Some(Decision::Deny) => {
            return back(&[
                ("error", "access_denied"),
                ("error_description", "the person did not allow it"),
            ]);
        }
        Some(Decision::See) => Right::See,
        Some(Decision::Control) if levels.contains(&"control") => Right::Control,
        Some(Decision::Control) => {
            return Err(ApiError::invalid(
                "/decision",
                "control is not offered: you may only see, or the assistant asked to view only",
            ));
        }
    };
    grants::prune(&core, now).await;
    if grants::connections_of(&core, &p.person) >= MAX_CONNECTIONS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "at most 10 connections for AI assistants per person",
        ));
    }
    let code = grants::new_code(
        &core,
        Code {
            person: p.person.clone(),
            home: p.home.clone(),
            level,
            client: client.id.clone(),
            client_name: client.name.clone(),
            client_host: host,
            redirect: redirect.clone(),
            challenge: challenge.to_owned(),
            resource: asked,
            made: now,
        },
    )?;
    back(&[("code", code.as_str())])
}
