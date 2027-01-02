//! The pictures of a home's screens (docs/contracts/api.md, "Pictures of
//! the screens"): what stands behind a page and what a picture card shows.
//! The browser makes a picture smaller and sends the result, a WebP, JPEG or
//! PNG; the core checks its kind and size and keeps it in `home.db`
//! (`screen_picture`), so that backups carry it. It never changes: another
//! picture has another id, so that browsers keep it as long as they like. It
//! is read for each request and never kept in memory.
//!
//! A layer names a picture by its id; nothing else keeps it. One that no
//! layer of its home names a day after it came is removed when the next one
//! comes and when the core starts: a day, so that a change taken back while
//! arranging still finds it.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::{get, post};
use homesm_base::time::{DAY, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Limit, R, Raw, at_most, created};
use crate::core::Core;

/// The largest picture taken, in bytes.
pub const MAX_BYTES: usize = 512 * 1024;
/// The pictures a home keeps at most.
pub const MAX_PICTURES: i64 = 60;
/// How long a picture no layer names is kept.
const UNUSED_MS: i64 = DAY;
/// The letters of an id after `pic_`.
const ID_LEN: usize = 16;

type St = State<Arc<Core>>;

/// Whether `s` is a picture's id: `pic_` and 16 small letters or digits.
pub fn is_id(s: &str) -> bool {
    s.strip_prefix("pic_")
        .is_some_and(|r| r.len() == ID_LEN && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// Every picture a layer names, wherever it stands in it.
fn named(v: &Json, out: &mut HashSet<String>) {
    match v {
        Json::Array(a) => a.iter().for_each(|x| named(x, out)),
        Json::Object(o) => {
            for (k, x) in o {
                match x.as_str() {
                    Some(s) if k == "picture" && is_id(s) => {
                        out.insert(s.to_owned());
                    }
                    _ => named(x, out),
                }
            }
        }
        _ => {}
    }
}

/// Removes the pictures that came before `before` and that no layer of
/// their home names.
fn remove_unused(conn: &Connection, before: i64) -> Result<usize, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let old: Vec<(String, String)> = conn
        .prepare_cached("SELECT home, id FROM screen_picture WHERE added < ?1")
        .map_err(e)?
        .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(e)?
        .collect::<Result<_, _>>()
        .map_err(e)?;
    if old.is_empty() {
        return Ok(0);
    }
    let mut used: HashSet<(String, String)> = HashSet::new();
    let mut st = conn
        .prepare("SELECT home, document FROM screen WHERE instr(document, 'pic_') > 0")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(e)?;
    for row in rows {
        let (home, text) = row.map_err(e)?;
        // A layer that cannot be read keeps every picture: nothing says what it names.
        let doc: Json = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let mut ids = HashSet::new();
        named(&doc, &mut ids);
        used.extend(ids.into_iter().map(|id| (home.clone(), id)));
    }
    let mut gone = 0;
    for key in old.into_iter().filter(|k| !used.contains(k)) {
        gone += conn
            .execute(
                "DELETE FROM screen_picture WHERE home = ?1 AND id = ?2",
                params![key.0, key.1],
            )
            .map_err(e)?;
    }
    Ok(gone)
}

/// Removes what no layer names any more, as the core starts.
pub fn tidy(conn: &Connection) {
    match remove_unused(conn, now_ms() - UNUSED_MS) {
        Ok(0) => {}
        Ok(n) => tracing::info!("{n} pictures of screens that no screen shows are removed"),
        Err(e) => tracing::warn!("the pictures of the screens: {e}"),
    }
}

async fn add(State(core): St, Auth(p): Auth, Raw(body): Raw) -> R {
    if !p.is_person() {
        return Err(ApiError::forbidden(
            "a signed-in person adds pictures to a screen",
        ));
    }
    let Some(kind) = crate::pictures::kind_of(&body) else {
        return Err(ApiError::invalid("/", "a WebP, JPEG or PNG picture"));
    };
    let id = format!("pic_{}", homesm_base::ids::random(ID_LEN));
    let (home, id2, bytes) = (p.home.clone(), id.clone(), body.to_vec());
    let kept = core
        .db
        .call(move |dbs| {
            let conn = &dbs.home;
            let now = now_ms();
            remove_unused(conn, now - UNUSED_MS)?;
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM screen_picture WHERE home = ?1",
                    [&home],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if n >= MAX_PICTURES {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO screen_picture (home, id, type, bytes, added) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![home, id2, kind, bytes, now],
            )
            .map(|_| true)
            .map_err(|e| e.to_string())
        })
        .await?;
    if !kept {
        return Err(ApiError::limit_reached(
            Limit::ScreenPictures,
            format!("a home keeps at most {MAX_PICTURES} pictures for its screens"),
        ));
    }
    created(json!({ "picture": id }))
}

async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let home = p.home.clone();
    let row: Option<(String, Vec<u8>)> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT type, bytes FROM screen_picture WHERE home = ?1 AND id = ?2",
                    params![home, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await?;
    let Some((kind, bytes)) = row else {
        return Err(ApiError::not_found("picture"));
    };
    Ok(answer(&kind, bytes, "private, max-age=31536000, immutable"))
}

/// A kept picture as an answer, with how long the browser keeps it.
pub fn answer(kind: &str, bytes: Vec<u8>, caching: &'static str) -> Response {
    let mut r = Response::new(Body::from(bytes));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(kind).unwrap_or(HeaderValue::from_static("image/webp")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(caching));
    r
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/screen/pictures", at_most(MAX_BYTES, post(add)))
        .route("/screen/pictures/{id}", get(one))
}

#[cfg(test)]
mod tests;
