//! The photos a home's wall panels show while nobody touches them
//! (docs/contracts/api.md, "Wall panels"): the family's own, added and
//! removed by an administrator, read by whoever is signed in on a panel.
//! The browser makes a photo smaller and sends the result, a WebP, JPEG or
//! PNG; the core checks its kind and size and keeps it in `home.db`
//! (`panel_photo`), so that backups carry it. It is read for each request
//! and never kept in memory.
//!
//! They are a list of their own, not named by a layer of the screen: a
//! screen arranged anew leaves them, and one removed is deleted at once.
//! A tool's token reads none: a family's photos are for its people.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use homesm_base::time::now_ms;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::api::{ApiError, Auth, Limit, Principal, R, Raw, St, at_most, created, no_content, ok};
use crate::core::Core;

/// The largest photo taken, in bytes.
pub const MAX_BYTES: usize = crate::screen_pictures::MAX_BYTES;
/// The photos a home keeps at most.
pub const MAX_PHOTOS: i64 = 50;
/// The letters of an id after `pho_`.
const ID_LEN: usize = 16;
/// Whom the topic `screens` names when the photos change.
const OWNER: &str = "photos";

/// A person signed in on a browser or a paired phone; no tool's token.
fn need_person(p: &Principal) -> Result<(), ApiError> {
    if p.is_person() {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "a signed-in person sees the wall panels' photos",
        ))
    }
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    need_person(&p)?;
    let home = p.home.clone();
    let ids: Vec<String> = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .prepare_cached("SELECT id FROM panel_photo WHERE home = ?1 ORDER BY added, rowid")
                .map_err(e)?
                .query_map([&home], |r| r.get(0))
                .map_err(e)?
                .collect::<Result<_, _>>()
                .map_err(e)
        })
        .await?;
    ok(json!({ "photos": ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>() }))
}

async fn add(State(core): St, Auth(p): Auth, Raw(body): Raw) -> R {
    need_person(&p)?;
    p.need_admin()?;
    let Some(kind) = crate::pictures::kind_of(&body) else {
        return Err(ApiError::invalid("/", "a WebP, JPEG or PNG picture"));
    };
    let id = format!("pho_{}", homesm_base::ids::random(ID_LEN));
    let (home, id2, bytes) = (p.home.clone(), id.clone(), body.to_vec());
    let kept = core
        .db
        .call(move |dbs| {
            // Counted and added in one statement: two sent at once never pass the limit together.
            dbs.home
                .execute(
                    "INSERT INTO panel_photo (home, id, type, bytes, added)
                     SELECT ?1, ?2, ?3, ?4, ?5
                     WHERE (SELECT count(*) FROM panel_photo WHERE home = ?1) < ?6",
                    params![home, id2, kind, bytes, now_ms(), MAX_PHOTOS],
                )
                .map_err(|e| e.to_string())
        })
        .await?;
    if kept == 0 {
        return Err(ApiError::limit_reached(
            Limit::PanelPhotos,
            format!("a home keeps at most {MAX_PHOTOS} photos for its wall panels"),
        ));
    }
    crate::screens::changed(&core, &p.home, OWNER);
    created(json!({ "id": id }))
}

async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_person(&p)?;
    let home = p.home.clone();
    let row: Option<(String, Vec<u8>)> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT type, bytes FROM panel_photo WHERE home = ?1 AND id = ?2",
                    params![home, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await?;
    let Some((kind, bytes)) = row else {
        return Err(ApiError::not_found("photo"));
    };
    Ok(crate::screen_pictures::answer(
        &kind,
        bytes,
        "private, max-age=604800, immutable",
    ))
}

async fn remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_person(&p)?;
    p.need_admin()?;
    let home = p.home.clone();
    let gone = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "DELETE FROM panel_photo WHERE home = ?1 AND id = ?2",
                    params![home, id],
                )
                .map_err(|e| e.to_string())
        })
        .await?;
    if gone == 0 {
        return Err(ApiError::not_found("photo"));
    }
    crate::screens::changed(&core, &p.home, OWNER);
    no_content()
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/panels/photos", at_most(MAX_BYTES, post(add)).get(list))
        .route("/panels/photos/{photo}", get(one).delete(remove))
}

#[cfg(test)]
mod tests;
