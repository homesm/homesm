//! Places in events (api.md, "Places and time zones in events"): the zone
//! of the home a point lies in, the places the home's events were given
//! (`calendar_place`, the last [`MAX_USED`] of a home), what an event's
//! Where field suggests before any address (`GET /calendar/places`), and a
//! synced event's `LOCATION` matched against the home's zones and those
//! places when it is read whole, never sent anywhere by itself.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::format_rfc3339;
use homesm_ical::kept::Point;
use rusqlite::{Connection, params};
use serde_json::json;

use super::store::Row;
use crate::api::{ApiError, Auth, Principal};
use crate::calendar::Level;
use crate::core::{Core, lock};
use crate::model::{Model, Right};

type R = Result<Response, ApiError>;

/// Places a home's events were given that are kept, the latest first.
pub const MAX_USED: usize = 50;

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/calendar/places", get(places_get))
}

/// Where a place is, and the home's zone it lies in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub point: Point,
    pub zone: Option<String>,
}

/// The smallest of the home's circles that holds a point: its own (by the
/// home's id) or one of its zones.
pub fn zone_at(m: &Model, home: &str, p: Point) -> Option<String> {
    let here = (p.latitude(), p.longitude());
    let own = m.location_of(home).map(|c| {
        (
            home,
            c,
            m.whereabouts
                .homes
                .get(home)
                .map_or(crate::zones::HOME_RADIUS, |s| s.home_radius),
        )
    });
    let zones = m
        .whereabouts
        .homes
        .get(home)
        .map(|s| s.zones.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|z| (z.id.as_str(), (z.latitude, z.longitude), z.radius));
    own.into_iter()
        .chain(zones)
        .filter(|(_, c, r)| crate::zones::distance(here, *c) <= *r as f64)
        .min_by_key(|(_, _, r)| *r)
        .map(|(id, _, _)| id.to_owned())
}

/// Whether an id names one of the home's zones, or the home's own place
/// while it has one.
pub fn is_zone(m: &Model, home: &str, id: &str) -> bool {
    (id == home && m.location_of(home).is_some())
        || m.whereabouts
            .homes
            .get(home)
            .is_some_and(|s| s.zones.iter().any(|z| z.id == id))
}

/// A place's text as places are told apart: without case, accents, dots
/// and the spaces between words.
fn key_of(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
            'ç' | 'č' | 'ć' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ě' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ů' => 'u',
            'š' | 'ś' => 's',
            'ž' | 'ź' | 'ż' => 'z',
            'ß' => 's',
            '.' => continue,
            c => c,
        };
        if c.is_whitespace() {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out.trim_end().to_owned()
}

/// Remembers the place an event of a calendar kept in HomeSM was given
/// (inside the caller's transaction): never a private event's. The point
/// and zone a place had stay when it is given again as text alone; past
/// [`MAX_USED`] for the home the oldest go.
pub fn remember(conn: &Connection, row: &Row) -> Result<(), String> {
    let e = &row.event;
    let Some(text) = e.place.as_deref().filter(|_| !e.private) else {
        return Ok(());
    };
    remember_text(
        conn,
        &row.calendar,
        text,
        e.point.map(|p| p.to_string()).as_deref(),
        row.place_zone.as_deref(),
        row.changed,
    )
}

/// As [`remember`], for a place's text, point and zone used at `used`: an
/// event brought in with a home's package, whose places used before are
/// those of its events.
pub fn remember_text(
    conn: &Connection,
    calendar: &str,
    text: &str,
    point: Option<&str>,
    zone: Option<&str>,
    used: i64,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO calendar_place (home, calendar, key, text, point, zone, used)
         SELECT d.home, ?1, ?2, ?3, ?4, ?5, ?6 FROM device d WHERE d.id = ?1
         ON CONFLICT(home, calendar, key) DO UPDATE SET text = ?3, point = coalesce(?4, point),
           zone = coalesce(?5, zone), used = ?6",
        params![calendar, key_of(text), text, point, zone, used],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM calendar_place WHERE home = (SELECT home FROM device WHERE id = ?1)
           AND (calendar, key) IN (SELECT calendar, key FROM calendar_place
             WHERE home = (SELECT home FROM device WHERE id = ?1) ORDER BY used DESC LIMIT -1 OFFSET ?2)",
        params![calendar, MAX_USED as i64],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Lets a calendar's place go once no event of it that is not private
/// still has it (inside the caller's transaction): after an event that had
/// it was removed or made private, so that it stops being suggested to
/// those who see the calendar.
pub fn forget(conn: &Connection, calendar: &str, text: &str) -> Result<(), String> {
    let key = key_of(text);
    if key.is_empty() {
        return Ok(());
    }
    let still = {
        let mut st = conn
            .prepare(
                "SELECT place FROM calendar_event WHERE calendar = ?1 AND private = 0 AND place IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![calendar], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.flatten().any(|p| key_of(&p) == key)
    };
    if still {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM calendar_place WHERE calendar = ?1 AND key = ?2",
        params![calendar, key],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// One place a home's events were given.
#[derive(Debug, Clone)]
pub struct Used {
    pub calendar: String,
    pub key: String,
    pub text: String,
    pub point: Option<Point>,
    pub zone: Option<String>,
    pub used: i64,
}

/// A home's places, the latest first.
pub fn used(conn: &Connection, home: &str) -> Result<Vec<Used>, String> {
    let mut st = conn
        .prepare(
            "SELECT calendar, key, text, point, zone, used FROM calendar_place WHERE home = ?1
             ORDER BY used DESC LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![home, MAX_USED as i64], |r| {
            Ok(Used {
                calendar: r.get(0)?,
                key: r.get(1)?,
                text: r.get(2)?,
                point: r.get::<_, Option<String>>(3)?.as_deref().and_then(Point::parse),
                zone: r.get(4)?,
                used: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(rows)
}

/// The points people found for synced events, by calendar and event.
pub fn found(conn: &Connection) -> Result<Vec<(String, String, Found)>, String> {
    let mut st = conn
        .prepare("SELECT calendar, event, place_point, place_zone FROM calendar_synced WHERE place_point IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|(c, e, pt, zone)| {
            Some((
                c,
                e,
                Found {
                    point: Point::parse(&pt)?,
                    zone,
                },
            ))
        })
        .collect();
    Ok(rows)
}

/// The places the asker may be shown: those last used in a calendar they
/// see at `titles` or above, each once.
async fn seen_used(core: &Arc<Core>, p: &Principal) -> Result<Vec<Used>, ApiError> {
    let home = p.home.clone();
    let all = core
        .db
        .call(move |dbs| used(&dbs.home, &home))
        .await
        .map_err(ApiError::internal)?;
    let mut sees: HashMap<String, bool> = HashMap::new();
    let mut out: Vec<Used> = Vec::new();
    for u in all {
        let ok = *sees.entry(u.calendar.clone()).or_insert_with(|| {
            super::api::may(core, p, &u.calendar, Right::See).is_ok_and(|a| a.level >= Level::Titles)
        });
        if ok && !out.iter().any(|x| x.key == u.key) {
            out.push(u);
        }
    }
    Ok(out)
}

/// Whether the asker may see the home's zones: those who live here, and
/// those who may configure it (`GET /zones`).
fn sees_zones(m: &Model, p: &Principal) -> bool {
    crate::presence::sees_household(m, &p.home, p) || p.is_admin() || p.rights.home >= Right::Configure
}

async fn places_get(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let zones = {
        let m = lock(&core.model);
        sees_zones(&m, &p).then(|| crate::zones::zones_json(&m, &p.home))
    };
    let mut used = seen_used(&core, &p).await?;
    // A zone removed since a place was used is no longer its zone.
    {
        let m = lock(&core.model);
        for u in &mut used {
            if u.zone.as_deref().is_some_and(|z| !is_zone(&m, &p.home, z)) {
                u.zone = None;
            }
        }
    }
    let mut v = json!({
        "zones": zones.as_ref().and_then(|z| z.get("zones")).cloned().unwrap_or_else(|| json!([])),
        "used": used.iter().map(|u| {
            let mut x = json!({ "text": u.text, "used": format_rfc3339(u.used) });
            if let Some(pt) = u.point {
                x["point"] = super::api::point_json(pt);
            }
            if let Some(z) = &u.zone {
                x["zone"] = json!(z);
            }
            x
        }).collect::<Vec<_>>(),
    });
    if let Some(mut h) = zones.as_ref().and_then(|z| z.get("home")).cloned() {
        h["radius"] = zones
            .as_ref()
            .and_then(|z| z.get("home_radius"))
            .cloned()
            .unwrap_or(json!(100));
        v["home"] = h;
    }
    Ok((StatusCode::OK, axum::Json(v)).into_response())
}

/// Letters a place's name has at least to be matched inside a `LOCATION`.
pub const MIN_MATCH: usize = 4;

/// Whether `name` stands in `text` as whole words (both keys): the whole
/// text, or at a start and an end that touch no letter or digit, and of at
/// least [`MIN_MATCH`] letters.
fn holds_words(text: &str, name: &str) -> bool {
    if name.chars().filter(|c| c.is_alphanumeric()).count() < MIN_MATCH {
        return false;
    }
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    text.match_indices(name)
        .any(|(i, _)| !word(text[..i].chars().next_back()) && !word(text[i + name.len()..].chars().next()))
}

/// A synced event's `LOCATION` matched against the home's zones (the text
/// is a zone's name) and the places used before that the asker may see
/// (a place's name, its text before the first comma, stands in the text as
/// whole words, the longest such name first): letters compared without
/// case, accents or dots. Nothing leaves the home.
pub async fn matched(core: &Arc<Core>, p: &Principal, text: &str) -> Option<Found> {
    let want = key_of(text);
    if want.is_empty() {
        return None;
    }
    let zone = {
        let m = lock(&core.model);
        if sees_zones(&m, p) {
            m.whereabouts.homes.get(&p.home).and_then(|s| {
                s.zones
                    .iter()
                    .find(|z| key_of(&z.name) == want)
                    .and_then(|z| Point::of(z.latitude, z.longitude).map(|pt| (pt, z.id.clone())))
            })
        } else {
            None
        }
    };
    if let Some((point, id)) = zone {
        return Some(Found {
            point,
            zone: Some(id),
        });
    }
    let used = seen_used(core, p).await.ok()?;
    let zones = {
        let m = lock(&core.model);
        move |z: Option<String>| z.filter(|z| is_zone(&m, &p.home, z))
    };
    used.into_iter()
        .filter_map(|u| {
            let name = key_of(u.text.split(',').next().unwrap_or(&u.text));
            let point = u.point?;
            holds_words(&want, &name).then_some((name.chars().count(), point, u.zone))
        })
        .max_by_key(|(n, _, _)| *n)
        .map(|(_, point, zone)| Found {
            point,
            zone: zones(zone),
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn places_are_told_apart_without_case_accents_or_dots() {
        assert_eq!(
            key_of("  Dr. Wéber,   Bahnhofstrasse 1 "),
            "dr weber, bahnhofstrasse 1"
        );
        assert_eq!(key_of("Köln"), key_of("koln"));
        assert!(key_of("Zahnarzt Dr. Weber, Köln").contains(&key_of("Dr Weber")));
    }

    #[test]
    fn a_location_holds_a_place_only_as_whole_words() {
        let holds = |text: &str, name: &str| holds_words(&key_of(text), &key_of(name));
        assert!(holds("Bahnhof, London", "Bahnhof"));
        assert!(holds("Zahnarzt Dr. Wéber, Köln", "Dr Weber"));
        assert!(holds("Schwimmbad Mitte", "Schwimmbad Mitte"));
        assert!(!holds("Bahnhofstrasse 3, Köln", "Bahnhof"), "a part of a word");
        assert!(!holds("Cooperation room 3", "Coop"), "a part of a word");
        assert!(holds("Rewe, Bahnhofplatz", "Rewe"));
        assert!(!holds("Zoo am See", "Zoo"), "fewer than 4 letters");
    }
}
