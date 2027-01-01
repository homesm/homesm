//! A person's own picture for their avatar (docs/contracts/api.md, "A
//! person's picture"). The browser crops and edits it and sends the result,
//! a small square WebP, JPEG or PNG; the core checks its kind and size and
//! keeps it in `home.db` (`person_picture`), so that backups carry it. It is
//! read from there for each request and never kept in memory: what the
//! model keeps is when it was set (`Model::pictures`), the version in its
//! address, so that browsers keep it as long as it does not change.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::now_ms;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, Raw};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::Model;

/// The largest picture taken, in bytes.
pub const MAX_BYTES: usize = 64 * 1024;

type St = State<Arc<Core>>;

/// The picture's kind, by its first bytes: WebP, JPEG or PNG.
pub fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else {
        None
    }
}

/// The version of a person's picture, as their `picture` says it.
pub fn version(m: &Model, person: &str) -> Option<String> {
    m.pictures.get(person).map(|at| format!("{at:x}"))
}

/// A person of the asker's home whom they may see; one a calendar names
/// only for those who learn a calendar's people (`panel`: the asker is a
/// wall panel's own person).
fn visible(m: &Model, p: &Principal, panel: bool, id: &str) -> bool {
    m.people.contains_key(id)
        && crate::api::of_home(m, p, id)
        && (crate::presence::seen(m, &p.home, p, id) != crate::presence::Seen::No
            || crate::calendars::kids::named(m, p, panel, id))
}

/// A person of a home as the picture route judges them when they ask on
/// their session: their rights in that home, built from the model for a
/// reader chat answers or tells. `None` for one who is not of the home.
pub(crate) fn asker(m: &Model, home: &str, reader: &str) -> Option<Principal> {
    let p = m.people.get(reader)?;
    let rights = crate::building::rights_in(m, p, home)?;
    Some(Principal {
        person: reader.to_owned(),
        rights,
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".to_owned(),
        home: home.to_owned(),
        installation: if m.building.on {
            m.building.installation(reader)
        } else {
            crate::model::Right::None
        },
        building: m.building.on,
    })
}

/// Whether `GET /people/{id}/picture` serves `id`'s picture to `asker` also
/// without a conversation they share ([`by_chat`]), as chat gives a
/// picture's version (docs/contracts/api.md, "Chat kept in HomeSM"). The
/// asker is judged as a person of the home, never as a wall
/// panel's own person, whom the route also lets see the people a calendar
/// names: chat gives no version the route refuses.
pub(crate) fn shown(m: &Model, asker: &Principal, id: &str) -> bool {
    asker.person == id || visible(m, asker, false, id)
}

/// Whether chat may show a person their conversations' people by their
/// pictures: anyone but a wall panel's own person, whose screen others see.
pub(crate) fn by_chat(m: &Model, home: &str, asker: &str) -> bool {
    !m.panel_people.contains(&(home.to_owned(), asker.to_owned()))
}

/// The person themselves, or an administrator.
fn may_change(m: &Model, p: &Principal, id: &str) -> Result<(), ApiError> {
    if !m.people.contains_key(id) || !crate::api::of_home(m, p, id) {
        return Err(ApiError::not_found("person"));
    }
    if p.person != id && !p.is_admin() {
        return Err(ApiError::forbidden(
            "only the person and administrators change a person's picture",
        ));
    }
    Ok(())
}

/// Whether the asker may see a person of their home, as their picture
/// says. Whether the asker is a wall panel's own person is read only when
/// it counts.
pub(crate) async fn sees(core: &Core, p: &Principal, id: &str) -> bool {
    let seen = {
        let m = lock(&core.model);
        visible(&m, p, false, id)
    };
    if seen || !crate::panels::people_of(core, &p.home).await.contains(&p.person) {
        return seen;
    }
    let m = lock(&core.model);
    visible(&m, p, true, id)
}

/// Whether the asker is in a conversation with a person of their home, who
/// shows there with their picture as with their name and colour.
async fn talks_with(core: &Arc<Core>, p: &Principal, id: &str) -> Result<bool, ApiError> {
    {
        let m = lock(&core.model);
        if !m.pictures.contains_key(id) || !crate::api::of_home(&m, p, id) || !by_chat(&m, &p.home, &p.person)
        {
            return Ok(false);
        }
    }
    Ok(crate::chat::people::talks_with(core, p).await?.contains(id))
}

async fn get_picture(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    if !sees(&core, &p, &id).await && !talks_with(&core, &p, &id).await? {
        return Err(ApiError::not_found("person"));
    }
    let id2 = id.clone();
    let row: Option<(String, Vec<u8>, i64)> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT type, bytes, at FROM person_picture WHERE person = ?1",
                    params![id2],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await?;
    let Some((kind, bytes, at)) = row else {
        return Err(ApiError::not_found("picture"));
    };
    let mut r = Response::new(Body::from(bytes));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&kind).unwrap_or(HeaderValue::from_static("image/webp")),
    );
    // Its address names its version: a new picture has a new address.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("\"{at:x}\"")) {
        h.insert(header::ETAG, v);
    }
    Ok(r)
}

async fn put_picture(State(core): St, Auth(p): Auth, Path(id): Path<String>, Raw(body): Raw) -> R {
    may_change(&lock(&core.model), &p, &id)?;
    if body.len() > MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a picture is at most 64 KiB: a small square, as the page makes it",
        ));
    }
    let Some(kind) = kind_of(&body) else {
        return Err(ApiError::invalid("/", "a WebP, JPEG or PNG picture"));
    };
    let at = now_ms();
    let (id2, bytes) = (id.clone(), body.to_vec());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person_picture (person, type, bytes, at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(person) DO UPDATE SET type = ?2, bytes = ?3, at = ?4",
                    params![id2, kind, bytes, at],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).pictures.insert(id.clone(), at);
    changed(&core, &p, &id);
    Ok(axum::Json(json!({ "picture": format!("{at:x}") })).into_response())
}

async fn delete_picture(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_change(&lock(&core.model), &p, &id)?;
    let id2 = id.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM person_picture WHERE person = ?1", params![id2])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).pictures.remove(&id);
    changed(&core, &p, &id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Open pages show the new avatar: the people of the home, again, and the
/// conversations the person is in.
fn changed(core: &Arc<Core>, p: &Principal, id: &str) {
    core.bus
        .send(Topic::Presence { home: p.home.clone() }, Json::Null);
    crate::chat::members::renamed(core, crate::chat::members::Named::Person, id);
}

/// When each person's picture was set, read once at start.
pub fn load(conn: &rusqlite::Connection, m: &mut Model) -> rusqlite::Result<()> {
    let mut st = conn.prepare("SELECT person, at FROM person_picture")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for (person, at) in rows.flatten() {
        m.pictures.insert(person, at);
    }
    Ok(())
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route(
        "/people/{id}/picture",
        get(get_picture).put(put_picture).delete(delete_picture),
    )
}

#[cfg(test)]
mod tests;
