//! A floor's plan (docs/contracts/api.md, "A floor's plan"): the floor, or a
//! home without floors, drawn from above in the browser: its rooms' shapes,
//! its walls with doors and windows in them (each may follow a sensor or a
//! blind), its furniture, and where its devices are (and which way a sensor
//! that follows people faces). The browser draws and uses it; the core only
//! checks it against the limits
//! below and keeps it in `home.db` (`floor_plan`), one document per floor,
//! so that every browser and every backup has the same plan. It is read
//! from there for each request and never kept in memory.
//!
//! A plan names rooms and devices by id and is not changed when they are:
//! the page leaves out a room no longer on the floor and a device that is
//! gone. Removing the floor removes its plan (a foreign key). A plan's
//! changes are not in the record of changes: its editor has its own undo.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use homesm_base::time::now_ms;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{Model, Right};

/// The largest plan, as JSON.
pub const MAX_BYTES: usize = 256 * 1024;
/// Rooms with a shape on one plan.
pub const MAX_ROOMS: usize = 100;
/// Walls on one plan.
pub const MAX_WALLS: usize = 500;
/// Doors and windows on one plan.
pub const MAX_OPENINGS: usize = 500;
/// Devices on one plan.
pub const MAX_ITEMS: usize = 500;
/// Pieces of furniture on one plan.
pub const MAX_FURNITURE: usize = 500;
/// Text labels on one plan.
pub const MAX_LABELS: usize = 200;
/// Hatched areas (a stairwell, a shaft) on one plan.
pub const MAX_VOIDS: usize = 100;
/// A label's text, in characters.
pub const MAX_TEXT: usize = 80;
/// Corners of one room or wall.
pub const MAX_CORNERS: usize = 200;
/// An id, in characters.
pub const MAX_ID: usize = 64;
/// How far from the plan's origin a point may be, in centimetres: a kilometre.
pub const REACH: f64 = 100_000.0;

/// A point, in centimetres.
pub type Pt = [f64; 2];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The format, 1.
    pub v: u8,
    #[serde(default)]
    pub rooms: Vec<Room>,
    #[serde(default)]
    pub walls: Vec<Wall>,
    #[serde(default)]
    pub openings: Vec<Opening>,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub furniture: Vec<Furniture>,
    #[serde(default)]
    pub labels: Vec<Label>,
    #[serde(default)]
    pub voids: Vec<Void>,
    /// Which way is north, in degrees clockwise from the plan's up; left out, up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub north: Option<f64>,
}

/// A text on the plan: its middle, its height in centimetres, turned by `rot` degrees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub id: String,
    pub text: String,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(default)]
    pub rot: f64,
}

/// A hatched area: space nobody walks on (a stairwell, a shaft), its corners rounded by `round`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Void {
    pub id: String,
    pub points: Vec<Pt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<Vec<f64>>,
}

/// A room's shape: the room and its corners in order, each rounded by its `round` (centimetres, 0 for none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub place: String,
    pub points: Vec<Pt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<Vec<f64>>,
}

/// A wall: its corners in order, each rounded by its `round`, and how thick it is, in centimetres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wall {
    pub id: String,
    pub points: Vec<Pt>,
    pub thick: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<Vec<f64>>,
}

/// How a door opens: on hinges, sliding along its wall, or rolling up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    Swing,
    Sliding,
    Roller,
    /// An opening with no door.
    Passage,
}

/// What covers a window: a roller shutter outside, or curtains inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cover {
    Shutter,
    Curtain,
}

/// A piece of furniture's kind: the page draws each from above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Piece {
    Kitchen,
    Sink,
    Toilet,
    Bathtub,
    Shower,
    Bed,
    Wardrobe,
    Nightstand,
    Table,
    Chair,
    Sofa,
    Tv,
    Laptop,
    Heater,
    Plant,
    Lamp,
    Car,
    Printer,
    Hub,
    Mailbox,
    Bicycle,
    Motorbike,
    Skylight,
}

/// A piece of furniture: where its middle is, how wide and deep, turned by `rot` degrees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Furniture {
    pub id: String,
    pub kind: Piece,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub rot: f64,
    /// A skylight: the contact sensor or the blind motor whose state it shows, and its part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Door,
    Window,
}

/// A door or a window: in which wall, on which of its segments, how far
/// along it (0 to 1), how wide; for a door how it opens and which way it
/// swings; for a window what covers it, a roller shutter outside or curtains
/// inside; and the device whose state it shows (a contact sensor: open or
/// closed; a blind, a shutter or a curtain motor: how far), with the part
/// when it has several.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub id: String,
    pub kind: Kind,
    pub wall: String,
    pub seg: usize,
    pub at: f64,
    pub width: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flip: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Cover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// What moves it: a roller door's motor, or a window's shutter or curtain motor; and its part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motor_part: Option<String>,
    /// A door's lock, and its part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_part: Option<String>,
}

/// A device where it is on the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub device: String,
    pub x: f64,
    pub y: f64,
    /// A light: how far, in centimetres, its colour lights the floor around it while on (within its room).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<f64>,
    /// A sensor that follows people: which way it looks, in degrees clockwise from the plan's up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<f64>,
}

/// A plan with nothing on it, the answer for a floor not drawn yet.
pub fn empty() -> Json {
    json!({ "v": 1, "rooms": [], "walls": [], "openings": [], "items": [], "furniture": [], "labels": [], "voids": [] })
}

/// What is wrong, and where: a JSON Pointer into the plan.
type Check = Result<(), (String, String)>;

fn bad(at: String, message: &str) -> Check {
    Err((at, message.to_owned()))
}

fn id_ok(at: String, id: &str) -> Check {
    if id.is_empty() || id.chars().count() > MAX_ID {
        return bad(at, "an id of 1 to 64 characters");
    }
    Ok(())
}

fn point_ok(at: String, p: &Pt) -> Check {
    if p.iter().any(|v| !v.is_finite() || v.abs() > REACH) {
        return bad(at, "a point within a kilometre of the plan's origin");
    }
    Ok(())
}

fn points_ok(at: &str, pts: &[Pt], least: usize, round: &Option<Vec<f64>>) -> Check {
    if pts.len() < least || pts.len() > MAX_CORNERS {
        return bad(
            format!("{at}/points"),
            &format!("{least} to {MAX_CORNERS} corners"),
        );
    }
    for (i, p) in pts.iter().enumerate() {
        point_ok(format!("{at}/points/{i}"), p)?;
    }
    if let Some(r) = round {
        if r.len() != pts.len() {
            return bad(format!("{at}/round"), "one rounding for each corner");
        }
        for (i, v) in r.iter().enumerate() {
            if !v.is_finite() || !(0.0..=1000.0).contains(v) {
                return bad(format!("{at}/round/{i}"), "0 to 1000 centimetres");
            }
        }
    }
    Ok(())
}

/// Checks a plan against the limits of the contract.
pub fn check(p: &Plan) -> Check {
    if p.v != 1 {
        return bad("/v".into(), "format 1");
    }
    if p.rooms.len() > MAX_ROOMS {
        return bad("/rooms".into(), "at most 100 rooms");
    }
    if p.walls.len() > MAX_WALLS {
        return bad("/walls".into(), "at most 500 walls");
    }
    if p.openings.len() > MAX_OPENINGS {
        return bad("/openings".into(), "at most 500 doors and windows");
    }
    if p.items.len() > MAX_ITEMS {
        return bad("/items".into(), "at most 500 devices");
    }
    if p.furniture.len() > MAX_FURNITURE {
        return bad("/furniture".into(), "at most 500 pieces of furniture");
    }
    let mut rooms = HashSet::new();
    for (i, r) in p.rooms.iter().enumerate() {
        id_ok(format!("/rooms/{i}/place"), &r.place)?;
        if !rooms.insert(r.place.as_str()) {
            return bad(format!("/rooms/{i}/place"), "a room has one shape");
        }
        points_ok(&format!("/rooms/{i}"), &r.points, 3, &r.round)?;
    }
    let mut walls = std::collections::HashMap::new();
    for (i, w) in p.walls.iter().enumerate() {
        id_ok(format!("/walls/{i}/id"), &w.id)?;
        if walls.insert(w.id.as_str(), w.points.len()).is_some() {
            return bad(format!("/walls/{i}/id"), "an id used once");
        }
        points_ok(&format!("/walls/{i}"), &w.points, 2, &w.round)?;
        if !w.thick.is_finite() || !(1.0..=100.0).contains(&w.thick) {
            return bad(format!("/walls/{i}/thick"), "1 to 100 centimetres");
        }
    }
    let mut openings = HashSet::new();
    for (i, o) in p.openings.iter().enumerate() {
        id_ok(format!("/openings/{i}/id"), &o.id)?;
        if !openings.insert(o.id.as_str()) {
            return bad(format!("/openings/{i}/id"), "an id used once");
        }
        let Some(&corners) = walls.get(o.wall.as_str()) else {
            return bad(format!("/openings/{i}/wall"), "a wall of this plan");
        };
        if o.seg + 1 >= corners {
            return bad(format!("/openings/{i}/seg"), "a segment of its wall");
        }
        if !o.at.is_finite() || !(0.0..=1.0).contains(&o.at) {
            return bad(format!("/openings/{i}/at"), "0 to 1, along its segment");
        }
        if !o.width.is_finite() || !(10.0..=1000.0).contains(&o.width) {
            return bad(format!("/openings/{i}/width"), "10 to 1000 centimetres");
        }
        if o.flip.is_some_and(|f| f > 3) {
            return bad(format!("/openings/{i}/flip"), "0 to 3");
        }
        if o.kind == Kind::Window && o.style.is_some() {
            return bad(format!("/openings/{i}/style"), "a door's: how it opens");
        }
        if o.kind == Kind::Door && o.cover.is_some() {
            return bad(format!("/openings/{i}/cover"), "a window's");
        }
        for (k, d, pk, pt) in [
            ("device", &o.device, "part", &o.part),
            ("motor", &o.motor, "motor_part", &o.motor_part),
            ("lock", &o.lock, "lock_part", &o.lock_part),
        ] {
            if let Some(d) = d {
                id_ok(format!("/openings/{i}/{k}"), d)?;
            }
            if let Some(pt) = pt {
                if d.is_none() {
                    return bad(format!("/openings/{i}/{pk}"), "a part of its device");
                }
                id_ok(format!("/openings/{i}/{pk}"), pt)?;
            }
        }
        if o.lock.is_some() && o.kind == Kind::Window {
            return bad(format!("/openings/{i}/lock"), "a door's");
        }
        if o.style == Some(Style::Passage) && (o.device.is_some() || o.motor.is_some() || o.lock.is_some()) {
            return bad(format!("/openings/{i}/style"), "a passage follows no device");
        }
    }
    let mut items = HashSet::new();
    for (i, it) in p.items.iter().enumerate() {
        id_ok(format!("/items/{i}/device"), &it.device)?;
        if !items.insert(it.device.as_str()) {
            return bad(format!("/items/{i}/device"), "a device is on a plan once");
        }
        point_ok(format!("/items/{i}"), &[it.x, it.y])?;
        if it
            .glow
            .is_some_and(|g| !g.is_finite() || !(0.0..=2000.0).contains(&g))
        {
            return bad(format!("/items/{i}/glow"), "0 to 2000 centimetres");
        }
        if it.facing.is_some_and(|f| !f.is_finite() || f.abs() > 360.0) {
            return bad(format!("/items/{i}/facing"), "-360 to 360 degrees");
        }
    }
    let mut pieces = HashSet::new();
    for (i, f) in p.furniture.iter().enumerate() {
        id_ok(format!("/furniture/{i}/id"), &f.id)?;
        if !pieces.insert(f.id.as_str()) {
            return bad(format!("/furniture/{i}/id"), "an id used once");
        }
        point_ok(format!("/furniture/{i}"), &[f.x, f.y])?;
        for (k, v) in [("w", f.w), ("h", f.h)] {
            if !v.is_finite() || !(5.0..=2000.0).contains(&v) {
                return bad(format!("/furniture/{i}/{k}"), "5 to 2000 centimetres");
            }
        }
        if !f.rot.is_finite() || f.rot.abs() > 360.0 {
            return bad(format!("/furniture/{i}/rot"), "-360 to 360 degrees");
        }
        if let Some(d) = &f.device {
            if f.kind != Piece::Skylight {
                return bad(format!("/furniture/{i}/device"), "a skylight's");
            }
            id_ok(format!("/furniture/{i}/device"), d)?;
        }
        if let Some(pt) = &f.part {
            if f.device.is_none() {
                return bad(format!("/furniture/{i}/part"), "a part of its device");
            }
            id_ok(format!("/furniture/{i}/part"), pt)?;
        }
    }
    if p.labels.len() > MAX_LABELS {
        return bad("/labels".into(), "at most 200 labels");
    }
    let mut labels = HashSet::new();
    for (i, l) in p.labels.iter().enumerate() {
        id_ok(format!("/labels/{i}/id"), &l.id)?;
        if !labels.insert(l.id.as_str()) {
            return bad(format!("/labels/{i}/id"), "an id used once");
        }
        let n = l.text.trim().chars().count();
        if n == 0 || n > MAX_TEXT {
            return bad(format!("/labels/{i}/text"), "1 to 80 characters");
        }
        point_ok(format!("/labels/{i}"), &[l.x, l.y])?;
        if l.size
            .is_some_and(|v| !v.is_finite() || !(5.0..=500.0).contains(&v))
        {
            return bad(format!("/labels/{i}/size"), "5 to 500 centimetres");
        }
        if !l.rot.is_finite() || l.rot.abs() > 360.0 {
            return bad(format!("/labels/{i}/rot"), "-360 to 360 degrees");
        }
    }
    if p.voids.len() > MAX_VOIDS {
        return bad("/voids".into(), "at most 100 hatched areas");
    }
    let mut voids = HashSet::new();
    for (i, v) in p.voids.iter().enumerate() {
        id_ok(format!("/voids/{i}/id"), &v.id)?;
        if !voids.insert(v.id.as_str()) {
            return bad(format!("/voids/{i}/id"), "an id used once");
        }
        points_ok(&format!("/voids/{i}"), &v.points, 3, &v.round)?;
    }
    if p.north.is_some_and(|n| !n.is_finite() || n.abs() > 360.0) {
        return bad("/north".into(), "-360 to 360 degrees");
    }
    Ok(())
}

/// A floor of the asker's home, or the home itself, which they may use as `need` says.
fn floor(m: &Model, p: &Principal, id: &str, need: Right) -> Result<(), ApiError> {
    let place = m
        .places
        .get(id)
        .filter(|_| p.has_place(m, id))
        .ok_or_else(|| ApiError::not_found("place"))?;
    if place.kind != "floor" && place.kind != "home" {
        return Err(ApiError::invalid("/", "a plan is a floor's, or a home's"));
    }
    if p.place_right(m, id) < need {
        return Err(ApiError::forbidden(if need >= Right::Configure {
            "you may not change this floor's plan"
        } else {
            "you may not see this floor"
        }));
    }
    Ok(())
}

async fn get_plan(axum::extract::State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    floor(&lock(&core.model), &p, &id, Right::See)?;
    let text: Option<String> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT document FROM floor_plan WHERE place = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await?;
    ok(text
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(empty))
}

async fn put_plan(
    axum::extract::State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(plan): Body<Plan>,
) -> R {
    floor(&lock(&core.model), &p, &id, Right::Configure)?;
    check(&plan).map_err(|(at, m)| ApiError::invalid(at, m))?;
    let text = serde_json::to_string(&plan).map_err(|e| ApiError::internal(e.to_string()))?;
    if text.len() > MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a plan is at most 256 KiB",
        ));
    }
    let id2 = id.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO floor_plan (place, document, changed) VALUES (?1, ?2, ?3)
                     ON CONFLICT(place) DO UPDATE SET document = ?2, changed = ?3",
                    params![id2, text, now_ms()],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    changed(&core, &p);
    ok(serde_json::to_value(&plan).unwrap_or_else(|_| empty()))
}

async fn delete_plan(axum::extract::State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    floor(&lock(&core.model), &p, &id, Right::Configure)?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM floor_plan WHERE place = ?1", params![id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    changed(&core, &p);
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Open pages read the plan again: they follow the home's places.
fn changed(core: &Core, p: &Principal) {
    core.bus.send(Topic::Places { home: p.home.clone() }, Json::Null);
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route(
        "/places/{id}/plan",
        get(get_plan).put(put_plan).delete(delete_plan),
    )
}

#[cfg(test)]
mod tests;
