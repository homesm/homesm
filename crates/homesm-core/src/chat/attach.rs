//! A message's picture as the messages see it (docs/contracts/api.md, "Chat
//! kept in HomeSM", "Pictures"). The pictures' own part (uploads, the scan
//! of their bytes, serving them, a camera's still, the keeping time) is
//! [`super::pictures`]; these are the places where the messages hand over to
//! it: [`take`] when a message names an uploaded picture, [`removed`] when its
//! message is removed (or erased), [`for_reader`] when it is answered.
//!
//! An attachment is kept with its message as `{ kind, from, id, small,
//! width, height }`; a camera's still also names its camera (`camera`,
//! never answered) and, while it follows its message, its `state`
//! (`coming`, then `no_answer` if its camera did not give it); one the
//! keeping time took is `gone`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::ApiError;

use super::message::Reader;
use super::pictures::UNUSED_MS;

/// A message being stored names an upload of its writer's (`picture`):
/// one they uploaded, have not used and that is not past its
/// [`UNUSED_MS`]. It is given to the message at `place` (used from then on)
/// and its attachment answered; anything else is `invalid` and the message
/// is not stored.
pub fn take(
    conn: &Connection,
    person: &str,
    picture: &str,
    cv: &str,
    place: i64,
    now: i64,
) -> Result<Result<Json, ApiError>, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let row: Option<(Option<i64>, Option<i64>, bool)> = conn
        .prepare_cached(
            "SELECT width, height, small IS NOT NULL FROM picture
             WHERE id = ?1 AND kind = 'person' AND by = ?2 AND conversation IS NULL AND at > ?3",
        )
        .map_err(e)?
        .query_row(params![picture, person, now - UNUSED_MS], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .map_err(e)?;
    let Some((width, height, small)) = row else {
        return Ok(Err(ApiError::invalid(
            "/picture",
            format!("{picture} is not a picture you uploaded and have not used"),
        )));
    };
    conn.execute(
        "UPDATE picture SET conversation = ?2, place = ?3 WHERE id = ?1",
        params![picture, cv, place],
    )
    .map_err(e)?;
    let mut a = json!({ "kind": "picture", "from": "person", "id": picture });
    if small {
        a["small"] = json!(true);
    }
    if let (Some(w), Some(h)) = (width, height) {
        a["width"] = json!(w);
        a["height"] = json!(h);
    }
    Ok(Ok(a))
}

/// A message with a picture is removed (or erased), in the step that
/// removes it: its pictures' rows go, a still still coming among them, and
/// their ids are answered, whose files [`super::pictures::unlink`] deletes
/// once the step is on the disk.
pub fn removed(conn: &Connection, cv: &str, place: i64) -> Result<Vec<String>, String> {
    let e = |x: rusqlite::Error| x.to_string();
    let ids: Vec<String> = {
        let mut st = conn
            .prepare_cached("SELECT id FROM picture WHERE conversation = ?1 AND place = ?2")
            .map_err(e)?;
        let rows = st.query_map(params![cv, place], |r| r.get(0)).map_err(e)?;
        rows.collect::<rusqlite::Result<_>>().map_err(e)?
    };
    conn.execute(
        "DELETE FROM picture WHERE conversation = ?1 AND place = ?2",
        params![cv, place],
    )
    .map_err(e)?;
    Ok(ids)
}

/// An attachment as a reader is answered it (`ChatAttachment`): a camera's
/// still they may not see now is `hidden`, naming neither its id nor its
/// camera; one the keeping time took says so (`gone`); a still that
/// follows its message, or whose camera did not give it, says its `state`
/// without an id. A camera is never named.
pub fn for_reader(x: &Reader<'_>, a: &Json) -> Json {
    let mut v = json!({ "kind": a.get("kind").cloned().unwrap_or(json!("picture")) });
    let from = a.get("from").and_then(Json::as_str);
    if let Some(f) = from {
        v["from"] = json!(f);
    }
    if camera_seen(x, a) == Some(false) {
        v["hidden"] = json!(true);
        return v;
    }
    if a.get("gone") == Some(&json!(true)) {
        v["gone"] = json!(true);
        if let Some(id) = a.get("id") {
            v["id"] = id.clone();
        }
        return v;
    }
    if let Some(s) = a.get("state") {
        v["state"] = s.clone();
        return v;
    }
    for k in ["id", "small", "width", "height"] {
        if let Some(y) = a.get(k) {
            v[k] = y.clone();
        }
    }
    v
}

/// What of [`for_reader`] depends on its reader: for a camera's still,
/// whether they may see that camera now (one that names no camera nobody
/// sees); none for any other picture.
pub fn camera_seen(x: &Reader<'_>, a: &Json) -> Option<bool> {
    (a.get("from").and_then(Json::as_str) == Some("camera")).then(|| {
        a.get("camera")
            .and_then(|c| Some((c.get("device")?.as_str()?, c.get("part")?.as_str()?)))
            .is_some_and(|(d, p)| super::may::sees_camera(x.m, x.home, x.person, d, p))
    })
}
