//! Pages of the home screen an AI assistant drafted for a person
//! (docs/contracts/mcp.md, "Drafts of pages"). A draft waits in `home.db`
//! (`page_draft`) for the one person it was drafted for, in the home its
//! connection was made in. It changes nothing: the browser shows the person
//! the page, adds it to their own layer of the home screen as it adds any
//! page, and deletes the draft ([`routes`]). The assistant changes or
//! withdraws it until then (crate::mcp::pages).
//!
//! The drafts are read for each request and never kept in memory. They go
//! with their person and their home, and stay when the connection ends.

mod check;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use homesm_base::time::{format_rfc3339, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value as Json, json};

pub use check::{Here, check};

use crate::api::{ApiError, Auth, R, no_content, ok};
use crate::core::{Core, lock};
use crate::drafts::clean_why;
use crate::mcp::Caller;

/// The pages that wait for one person in a home, at most.
pub const MAX_WAITING: usize = 10;
/// A drafted page, as JSON.
pub const MAX_DOCUMENT: usize = 16 * 1024;

type St = State<Arc<Core>>;

/// A drafted page that waits for its person.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub id: String,
    /// The connection's token id (`t_…`).
    pub connection: String,
    /// The connection's name when it drafted or last changed the page.
    pub assistant: String,
    pub why: String,
    pub made: i64,
    pub changed: i64,
    pub document: Json,
}

impl Draft {
    /// As the API's `PageDraft`.
    fn json(&self) -> Json {
        json!({
            "id": self.id, "connection": self.connection, "assistant": self.assistant, "why": self.why,
            "made": format_rfc3339(self.made), "changed": format_rfc3339(self.changed),
            "document": self.document,
        })
    }

    fn of(r: &Row<'_>) -> rusqlite::Result<Draft> {
        let text: String = r.get(6)?;
        Ok(Draft {
            id: r.get(0)?,
            connection: r.get(1)?,
            assistant: r.get(2)?,
            why: r.get(3)?,
            made: r.get(4)?,
            changed: r.get(5)?,
            document: serde_json::from_str(&text).unwrap_or(Json::Null),
        })
    }
}

const COLUMNS: &str = "id, connection, assistant, why, made, changed, document";

fn one(conn: &Connection, home: &str, person: &str, id: &str) -> Result<Option<Draft>, String> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM page_draft WHERE home = ?1 AND person = ?2 AND id = ?3"),
        params![home, person, id],
        Draft::of,
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The pages that wait for a person, the oldest first.
pub async fn waiting(core: &Core, home: &str, person: &str) -> Result<Vec<Draft>, ApiError> {
    let (home, person) = (home.to_owned(), person.to_owned());
    Ok(core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM page_draft WHERE home = ?1 AND person = ?2 ORDER BY made, id"
                ))
                .map_err(e)?
                .query_map(params![home, person], Draft::of)
                .map_err(e)?
                .collect::<Result<_, _>>()
                .map_err(e)
        })
        .await?)
}

/// How many pages wait for a person.
pub async fn count(core: &Core, home: &str, person: &str) -> Result<i64, ApiError> {
    let (home, person) = (home.to_owned(), person.to_owned());
    Ok(core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM page_draft WHERE home = ?1 AND person = ?2",
                    params![home, person],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await?)
}

/// Tells the person's open pages that their drafts changed.
fn changed(core: &Core, home: &str, person: &str) {
    crate::screens::changed(core, home, &format!("drafts:{person}"));
}

// ------------------------------------------------------------------ for the MCP server

/// Whether a stored plan has something on it: one that was opened and left
/// empty is not drawn yet.
fn drawn(plan: &str) -> bool {
    serde_json::from_str::<Json>(plan).is_ok_and(|d| {
        d.as_object()
            .is_some_and(|o| o.values().any(|v| v.as_array().is_some_and(|l| !l.is_empty())))
    })
}

impl Here {
    /// What of the connection's home a page may name beside its devices and
    /// places, as it is now.
    pub async fn of(core: &Arc<Core>, c: &Caller) -> Result<Here, ApiError> {
        let places: Vec<String> = lock(&core.model)
            .places
            .values()
            .filter(|p| p.home == c.home)
            .map(|p| p.id.clone())
            .collect();
        let plans = core
            .db
            .call(move |dbs| {
                let e = |e: rusqlite::Error| e.to_string();
                let mut st = dbs
                    .home
                    .prepare_cached("SELECT document FROM floor_plan WHERE place = ?1")
                    .map_err(e)?;
                let mut out = Vec::new();
                for p in places {
                    let text: Option<String> = st.query_row([&p], |r| r.get(0)).optional().map_err(e)?;
                    if text.is_some_and(|t| drawn(&t)) {
                        out.push(p);
                    }
                }
                Ok(out)
            })
            .await?;
        let approved = |kind: &str| {
            crate::automation::list(core, &c.home, kind)
                .iter()
                .filter(|e| !e["state"]["draft"].is_object())
                .filter_map(|e| {
                    let d = &e["document"];
                    Some((d["id"].as_str()?.to_owned(), d["name"].as_str()?.to_owned()))
                })
                .collect()
        };
        Ok(Here {
            routines: approved("routine"),
            scenes: approved("scene"),
            plans,
            holidays: crate::calendars::api::layer_ids(core, &c.home, &c.person),
        })
    }
}

/// The draft of this connection with this id, for its person.
fn own(conn: &Connection, c: &Caller, id: &str) -> Result<Result<Draft, ApiError>, String> {
    Ok(match one(conn, &c.home, &c.person, id)? {
        Some(d) if d.connection == c.conn => Ok(d),
        Some(d) => Err(ApiError::forbidden(format!(
            "the page {id} is a draft of another connection, “{}”",
            d.assistant
        ))),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no draft of a page {id} waits: the person has added or deleted it, or there was none"),
        )),
    })
}

/// Checks and stores a page for a connection's person: a new one, or one of
/// its own again (`replacing`). A page that fails the check is refused with
/// every problem (`ApiError::problems`), and nothing changes.
pub async fn put(
    core: &Arc<Core>,
    c: &Caller,
    doc: Json,
    why: Option<&str>,
    replacing: bool,
) -> Result<Draft, ApiError> {
    let why = match why {
        Some(w) => Some(clean_why(w)?),
        None if replacing => None,
        None => {
            return Err(ApiError::invalid(
                "/why",
                "a line on what it shows and why is needed",
            ));
        }
    };
    let here = Here::of(core, c).await?;
    let page = check(&lock(&core.model), c, &here, &doc).map_err(|p| ApiError::problems(json!(p)))?;
    let text = serde_json::to_string(&page).map_err(|e| ApiError::internal(e.to_string()))?;
    if text.len() > MAX_DOCUMENT {
        return Err(ApiError::invalid(
            "/document",
            format!(
                "a drafted page is at most {} KiB; this one is {} KiB",
                MAX_DOCUMENT / 1024,
                text.len().div_ceil(1024)
            ),
        ));
    }
    let id = page["id"].as_str().unwrap_or_default().to_owned();
    let c2 = c.clone();
    let stored = core
        .db
        .call(move |dbs| {
            let conn = &dbs.home;
            let now = now_ms();
            let old = if replacing {
                match own(conn, &c2, &id)? {
                    Ok(d) => Some(d),
                    Err(e) => return Ok(Err(e)),
                }
            } else {
                if let Some(d) = one(conn, &c2.home, &c2.person, &id)? {
                    return Ok(Err(ApiError::conflict(format!(
                        "a page {id} waits for the person already, “{}”: change_draft changes it, or choose another id",
                        d.document["name"].as_str().unwrap_or_default()
                    ))));
                }
                let n: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM page_draft WHERE home = ?1 AND person = ?2",
                        params![c2.home, c2.person],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if usize::try_from(n).unwrap_or(usize::MAX) >= MAX_WAITING {
                    return Ok(Err(ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "limit_reached",
                        format!(
                            "{MAX_WAITING} pages wait for the person, the most there may be: withdraw one, or ask them to add or delete some"
                        ),
                    )));
                }
                None
            };
            let d = Draft {
                id,
                connection: c2.conn,
                assistant: c2.conn_name,
                why: why.or_else(|| old.as_ref().map(|o| o.why.clone())).unwrap_or_default(),
                made: old.map_or(now, |o| o.made),
                changed: now,
                document: page,
            };
            conn.execute(
                "INSERT OR REPLACE INTO page_draft (home, person, id, connection, assistant, why, made, changed, document)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![c2.home, c2.person, d.id, d.connection, d.assistant, d.why, d.made, d.changed, text],
            )
            .map_err(|e| e.to_string())?;
            Ok(Ok(d))
        })
        .await??;
    changed(core, &c.home, &c.person);
    Ok(stored)
}

/// Deletes one of a connection's drafts.
pub async fn withdraw(core: &Core, c: &Caller, id: &str) -> Result<Draft, ApiError> {
    let (c2, id) = (c.clone(), id.to_owned());
    let gone = core
        .db
        .call(move |dbs| {
            let found = own(&dbs.home, &c2, &id)?;
            if found.is_ok() {
                remove(&dbs.home, &c2.home, &c2.person, &id)?;
            }
            Ok(found)
        })
        .await??;
    changed(core, &c.home, &c.person);
    Ok(gone)
}

fn remove(conn: &Connection, home: &str, person: &str, id: &str) -> Result<usize, String> {
    conn.execute(
        "DELETE FROM page_draft WHERE home = ?1 AND person = ?2 AND id = ?3",
        params![home, person, id],
    )
    .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ for the person

async fn list(State(core): St, Auth(p): Auth) -> R {
    let all = waiting(&core, &p.home, &p.person).await?;
    ok(json!(all.iter().map(Draft::json).collect::<Vec<_>>()))
}

async fn delete_one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let (home, person) = (p.home.clone(), p.person.clone());
    let gone = core
        .db
        .call(move |dbs| remove(&dbs.home, &home, &person, &id))
        .await?;
    if gone == 0 {
        return Err(ApiError::not_found("draft"));
    }
    changed(&core, &p.home, &p.person);
    no_content()
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/screen/drafts", get(list))
        .route("/screen/drafts/{id}", delete(delete_one))
}
