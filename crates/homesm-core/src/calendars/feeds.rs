//! A calendar's feed (docs/contracts/api.md, "Calendars on other devices";
//! architecture.md, A93): a read-only iCalendar address of a calendar kept
//! in HomeSM, `/calendars/{id}/feed/{secret}.ics`, for a program that
//! subscribes to it.
//!
//! Only a personal calendar's owner, or an administrator for a home
//! calendar, makes it and chooses its level; private events are `busy` at
//! most whatever the level, and a feed never carries attendees, the
//! organiser or HomeSM's own properties ([`super::api::ics_for`] with the
//! surface `Feed`). The secret is 26 random characters (130 bits), kept as
//! its SHA-256 in `secrets.db` (`calendar_feed`) with who made it, and shown
//! once; making it again stops the old address at once. A feed stops when
//! its calendar is hidden or changes owner, and when its maker leaves the
//! home or may no longer make it: checked again at every read. The file
//! carries RFC 7986's `NAME`, `COLOR` and `REFRESH-INTERVAL` (an hour), a
//! strong `ETag` (of the bytes, each event stamped with its own last
//! change) and `304` to `If-None-Match`. A wrong secret answers as an
//! unknown calendar does, and is counted per network in a table of its own
//! (A83). When it was last read is written at most every [`READ_EVERY`].
//!
//! Limits: one feed a calendar; a secret of 22 to 64 characters asked.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::Cal;
use super::api::Asker;
use crate::access::{Key, Kind};
use crate::api::{ApiError, AttemptsFrom, Auth, Body, Principal};
use crate::calendar::{self as cal, Level, Levels, Owner, Sharing, Surface, Viewer};
use crate::core::{Core, lock};
use crate::model::Right;

/// How often a feed's `read` is written.
pub const READ_EVERY: i64 = 10 * MINUTE;
/// Characters of a secret (5 bits each: 130 bits).
const SECRET_CHARS: usize = 26;

/// One calendar's feed, as the core holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub calendar: String,
    /// The SHA-256 of the secret, in hex.
    pub hash: String,
    pub level: Level,
    pub made: i64,
    pub made_by: String,
    pub read: Option<i64>,
}

impl Feed {
    fn json(&self) -> Json {
        let mut v = json!({
            "on": true,
            "level": self.level.detail().map_or("busy", cal::Detail::as_str),
            "made": format_rfc3339(self.made),
            "made_by": self.made_by,
        });
        if let Some(r) = self.read {
            v["read"] = json!(format_rfc3339(r));
        }
        v
    }
}

/// The feeds kept in `secrets.db`, read at start.
pub(crate) fn load(conn: &rusqlite::Connection) -> Result<Vec<Feed>, String> {
    let mut st = conn
        .prepare("SELECT calendar, hash, level, made, made_by, read FROM calendar_feed")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|(calendar, hash, level, made, made_by, read)| {
            Some(Feed {
                calendar,
                hash,
                level: Level::parse(&level)?,
                made,
                made_by,
                read,
            })
        })
        .collect();
    Ok(rows)
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/calendars/{id}/feed", get(status).post(make).delete(remove))
        .route("/calendars/{id}/feed/{file}", get(serve))
}

/// Whether `person` may make a calendar's feed: a personal calendar's
/// owner, an administrator of a home calendar's home.
fn may_make(core: &Core, x: &Cal, person: &str) -> bool {
    if x.sharing.hidden {
        return false;
    }
    match &x.sharing.owner {
        Owner::Person(o) => o == person,
        Owner::Home => {
            let m = lock(&core.model);
            m.people
                .get(person)
                .and_then(|p| crate::building::rights_in(&m, p, &x.home))
                .is_some_and(|r| r.is_admin())
        }
    }
}

/// The calendar kept in HomeSM, for one who may make its feed.
fn mine(core: &Core, p: &Principal, id: &str) -> Result<Asker, ApiError> {
    let a = super::api::may(core, p, id, Right::See)?;
    if !a.cal.kept() {
        return Err(ApiError::unsupported("only a calendar kept in HomeSM has a feed"));
    }
    if !may_make(core, &a.cal, &p.person) {
        return Err(ApiError::forbidden(
            "only a personal calendar's owner, or an administrator for a home calendar, makes its feed",
        ));
    }
    Ok(a)
}

async fn status(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    mine(&core, &p, &id)?;
    let v = lock(&core.calendars)
        .feeds
        .get(&id)
        .map_or_else(|| json!({ "on": false }), Feed::json);
    Ok(axum::Json(v).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeIn {
    level: String,
}

/// The scheme and host a request reached the home at.
fn base_of(headers: &HeaderMap, relayed: bool) -> Result<String, ApiError> {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && h.len() <= 255 && !h.contains(['/', ' ', '@']))
        .ok_or_else(|| ApiError::bad_request("no Host header"))?;
    let https = relayed
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("https"));
    Ok(format!("{}://{host}", if https { "https" } else { "http" }))
}

async fn make(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    headers: HeaderMap,
    AttemptsFrom(from): AttemptsFrom,
    Path(id): Path<String>,
    Body(b): Body<MakeIn>,
) -> Result<Response, ApiError> {
    crate::api::need_session(&p)?;
    mine(&core, &p, &id)?;
    let level = match b.level.as_str() {
        "full" => Level::Full,
        "titles" => Level::Titles,
        "busy" => Level::Busy,
        _ => return Err(ApiError::invalid("/level", "full, titles or busy")),
    };
    let secret = homesm_base::ids::random(SECRET_CHARS);
    let feed = Feed {
        calendar: id.clone(),
        hash: crate::access::hash_secret(&secret),
        level,
        made: now_ms(),
        made_by: p.person.clone(),
        read: None,
    };
    let f = feed.clone();
    let level_text = level.detail().map_or("busy", cal::Detail::as_str).to_owned();
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT OR REPLACE INTO calendar_feed (calendar, hash, level, made, made_by, read)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                    params![f.calendar, f.hash, level_text, f.made, f.made_by],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.calendars).feeds.insert(id.clone(), feed.clone());
    let relayed = matches!(from, crate::access::Origin::Relayed(_));
    let mut v = feed.json();
    v["url"] = json!(format!(
        "{}/api/v1/calendars/{id}/feed/{secret}.ics",
        base_of(&headers, relayed)?
    ));
    core.activity(
        "calendar_feed_made",
        Some(&id),
        None,
        None,
        None,
        Some(&json!({ "level": v["level"] })),
        None,
        Some(&p.cause()),
        Some(format!("a feed was made for calendar {id}")),
    );
    Ok((StatusCode::CREATED, axum::Json(v)).into_response())
}

async fn remove(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    mine(&core, &p, &id)?;
    stop(&core, &id).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// A calendar's feed stops (it changed owner, was hidden, its maker left).
pub async fn stop(core: &Core, id: &str) {
    if lock(&core.calendars).feeds.remove(id).is_none() {
        return;
    }
    let id2 = id.to_owned();
    let _ = core
        .db
        .call(move |dbs| {
            dbs.secrets
                .execute("DELETE FROM calendar_feed WHERE calendar = ?1", params![id2])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await;
}

/// A person left: every feed they made, and every feed of their calendars,
/// stops.
pub async fn left(core: &Core, person: &str) {
    let ids: Vec<String> = {
        let c = lock(&core.calendars);
        c.feeds
            .values()
            .filter(|f| {
                f.made_by == person
                    || c.cals
                        .get(&f.calendar)
                        .is_some_and(|x| x.sharing.owned_by(Some(person)))
            })
            .map(|f| f.calendar.clone())
            .collect()
    };
    for id in ids {
        stop(core, &id).await;
    }
}

/// The colour as RFC 7986's `COLOR` names it (a CSS3 colour name).
fn css_colour(c: &str) -> &'static str {
    match c {
        "green" => "green",
        "teal" => "teal",
        "blue" => "blue",
        "indigo" => "indigo",
        "violet" => "darkviolet",
        "pink" => "mediumvioletred",
        "red" => "firebrick",
        "orange" => "chocolate",
        "amber" => "darkgoldenrod",
        "olive" => "olive",
        "brown" => "sienna",
        _ => "slategray",
    }
}

/// iCalendar's escaping of a text value.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\n', "\\n")
        .replace('\r', "")
}

async fn serve(
    State(core): State<Arc<Core>>,
    AttemptsFrom(from): AttemptsFrom,
    headers: HeaderMap,
    Path((id, file)): Path<(String, String)>,
) -> Response {
    let not_found = || ApiError::not_found("calendar").into_response();
    let keys = vec![Key::From(Kind::Invite, from)];
    let now = now_ms();
    if let Some(w) = lock(&core.calendars).feed_attempts.wait_s(&keys, now) {
        return crate::api::too_many(w).into_response();
    }
    let secret = file.strip_suffix(".ics").unwrap_or_default();
    let ok_shape = (22..=64).contains(&secret.len())
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let feed = lock(&core.calendars).feeds.get(&id).cloned();
    let Some(feed) = feed.filter(|f| {
        ok_shape && {
            let h = crate::access::hash_secret(secret);
            h.len() == f.hash.len() && h.bytes().zip(f.hash.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
        }
    }) else {
        lock(&core.calendars).feed_attempts.failed(&keys, now);
        return not_found();
    };
    lock(&core.calendars).feed_attempts.succeeded(&keys);
    let held = lock(&core.calendars).cals.get(&id).cloned();
    let Some(x) = held.filter(Cal::kept) else {
        stop(&core, &id).await;
        return not_found();
    };
    // Its maker may still make it, and its calendar is not hidden.
    if !may_make(&core, &x, &feed.made_by) {
        stop(&core, &id).await;
        return not_found();
    }
    // The calendar as the feed's level shows it to anyone: a private event
    // at busy at most, since nobody who reads a feed is its owner.
    let sharing = Sharing {
        owner: Owner::Home,
        people: Vec::new(),
        levels: Levels::all(feed.level),
        grants: Default::default(),
        ai: false,
        speakers: false,
        package: false,
        trusted: x.sharing.trusted,
        hidden: false,
    };
    let mut fx = x.clone();
    fx.sharing = Arc::new(sharing);
    let a = Asker {
        viewer: Viewer::nobody(),
        right: Right::See,
        level: feed.level,
        cal: fx,
        child: false,
    };
    let text = match super::api::ics_for(&core, &a, &id, Surface::Feed, false, true).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let name = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let extra = format!(
        "NAME:{}\r\nCOLOR:{}\r\nREFRESH-INTERVAL;VALUE=DURATION:PT1H\r\n",
        esc(&name),
        css_colour(x.colour.as_deref().unwrap_or("slate"))
    );
    let text = match text.find("CALSCALE:GREGORIAN\r\n") {
        Some(i) => {
            let at = i + "CALSCALE:GREGORIAN\r\n".len();
            format!("{}{extra}{}", &text[..at], &text[at..])
        }
        None => text,
    };
    let tag = homesm_dav::etag(text.as_bytes());
    if feed.read.is_none_or(|r| now - r >= READ_EVERY) {
        if let Some(f) = lock(&core.calendars).feeds.get_mut(&id) {
            f.read = Some(now);
        }
        let id2 = id.clone();
        core.db.post(move |dbs| {
            let _ = dbs.secrets.execute(
                "UPDATE calendar_feed SET read = ?2 WHERE calendar = ?1",
                params![id2, now],
            );
        });
    }
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|m| m.split(',').any(|t| t.trim() == tag || t.trim() == "*"));
    if matches {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, tag)]).into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/calendar; charset=utf-8".to_owned()),
            (header::ETAG, tag),
            (header::CACHE_CONTROL, "private, no-cache".to_owned()),
        ],
        text,
    )
        .into_response()
}
