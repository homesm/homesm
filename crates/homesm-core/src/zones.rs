//! Zones for people and where people and things are on the map
//! (docs/contracts/api.md, "Zones and the map"; architecture.md, A56).
//!
//! A zone is a circle on the map with a name: the home's own, around the
//! home's place, and up to [`MAX_ZONES`] more a home sets (work, school).
//! They are one document per home with a format number in `home.db`
//! (`zones`), in the record of changes as `zones.changed`.
//!
//! Places come from device parts with `location` or a car's `vehicle`
//! (live values: the model holds the latest in memory, nothing writes
//! them) and from each person's own phone (`PUT /people/{id}/location`),
//! kept here, in memory only. For every place the core works out the zone
//! it is in and whether it is in the home's circle, with a margin at the
//! edge so that a phone at the edge does not come and go ([`Spot`]);
//! presence.rs reads those for a person's sources and their own phone, and
//! works out each person's zone. Nothing here is written to a file: a
//! restart forgets every place, and the next one puts people back where
//! they are without a change. The map (`GET /map`, the topic `map`) is
//! made for each asker from what is held, at most once a second.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use homesm_base::Quality;
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{Model, Right};
use crate::presence::Where;

/// The format of the stored zones.
pub const FORMAT: i64 = 1;
/// Zones a home has besides its own circle.
pub const MAX_ZONES: usize = 32;
/// A zone's name at most, in characters.
pub const MAX_NAME: usize = 40;
/// A zone's radius, in metres.
pub const MIN_RADIUS: i64 = 50;
pub const MAX_RADIUS: i64 = 50_000;
/// The home's own circle, in metres.
pub const HOME_RADIUS: i64 = 100;
pub const MIN_HOME_RADIUS: i64 = 30;
pub const MAX_HOME_RADIUS: i64 = 1_000;
/// How far outside a circle a place still counts as in it, at least: its
/// accuracy when that is more.
pub const EDGE_M: f64 = 30.0;
/// A person's own place counts for presence and zones this long.
pub const OWN_COUNTS_MS: i64 = 15 * MINUTE;
/// A person's own place is kept this long at most, then forgotten.
pub const OWN_KEPT_MS: i64 = 24 * 60 * MINUTE;
/// A person's own phone sends its place at most this often.
pub const OWN_EVERY_MS: i64 = 10_000;
/// The topic `map` goes out at most this often per home.
pub const MAP_EVERY_MS: u64 = 1_000;
/// People and parts in one map.
pub const MAP_PEOPLE: usize = 100;
pub const MAP_PARTS: usize = 500;

// ------------------------------------------------------------------ the zones

/// A zone (the API's `Zone`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub latitude: f64,
    pub longitude: f64,
    pub radius: i64,
}

/// A home's zones: its own circle's radius and the others, in their order.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub home_radius: i64,
    pub zones: Vec<Zone>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            home_radius: HOME_RADIUS,
            zones: Vec::new(),
        }
    }
}

impl Settings {
    /// As stored and as a version in the record of changes: with its format.
    pub fn version(&self) -> Json {
        json!({ "format": FORMAT, "home_radius": self.home_radius, "zones": self.zones })
    }
    /// Reads a stored document; one that cannot be read is the defaults.
    pub fn of(text: &str) -> Settings {
        let Ok(v) = serde_json::from_str::<Json>(text) else {
            return Settings::default();
        };
        Settings {
            home_radius: v["home_radius"]
                .as_i64()
                .unwrap_or(HOME_RADIUS)
                .clamp(MIN_HOME_RADIUS, MAX_HOME_RADIUS),
            zones: serde_json::from_value(v["zones"].clone()).unwrap_or_default(),
        }
    }
    pub fn zone(&self, id: &str) -> Option<&Zone> {
        self.zones.iter().find(|z| z.id == id)
    }
}

/// Reads every home's zones from `home.db`.
pub fn load(home: &rusqlite::Connection) -> Result<BTreeMap<String, Settings>, String> {
    let mut st = home
        .prepare("SELECT home, doc FROM zones")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(rows.into_iter().map(|(h, d)| (h, Settings::of(&d))).collect())
}

/// A home's zones as one version (`change.schema.json`'s `zones`), read
/// from `home.db`: the defaults when it has none.
pub fn snap(home: &rusqlite::Connection, subject: &str) -> Option<Json> {
    let doc: Option<String> = home
        .query_row("SELECT doc FROM zones WHERE home = ?1", [subject], |r| r.get(0))
        .ok();
    Some(doc.map_or_else(Settings::default, |d| Settings::of(&d)).version())
}

// ------------------------------------------------------------------ places

/// Where something is, as its source said.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    /// Metres, where the source says.
    pub acc: Option<f64>,
    pub at: i64,
}

/// What a place says, worked out from it and from what it said before:
/// the zone it is in other than the home's circle, and whether it is in
/// the home's circle (`Home`), out of it (`Away`) or neither (too close to
/// its edge, or too inaccurate).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spot {
    pub zone: Option<String>,
    pub near: Where,
    pub at: i64,
}

/// Metres between two points (haversine on a sphere of the earth's mean
/// radius): within a few metres over the distances a zone has.
pub fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    const R: f64 = 6_371_008.8;
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let dla = la2 - la1;
    let dlo = (b.1 - a.1).to_radians();
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * R * h.sqrt().min(1.0).asin()
}

fn valid(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0
}

/// The spot of a place in a home: the smallest zone whose circle holds it
/// and that it is accurate enough for, unless it is still within the
/// margin of the zone it was in and that one is no larger; in the home's
/// circle when inside it and accurate enough, out of it beyond the margin,
/// else as before.
pub fn work_out(s: &Settings, centre: Option<(f64, f64)>, fix: &Fix, before: Option<&Spot>) -> Spot {
    let acc = fix.acc.unwrap_or(0.0).max(0.0);
    let margin = acc.max(EDGE_M);
    let here = (fix.lat, fix.lon);
    let near = match centre {
        None => Where::Unknown,
        Some(c) => {
            let d = distance(here, c);
            let r = s.home_radius as f64;
            if d <= r && acc <= r {
                Where::Home
            } else if d > r + margin {
                Where::Away
            } else {
                before.map_or(Where::Unknown, |b| b.near)
            }
        }
    };
    let dist = |z: &Zone| distance(here, (z.latitude, z.longitude));
    let best = s
        .zones
        .iter()
        .filter(|z| dist(z) <= z.radius as f64 && acc <= z.radius as f64)
        .min_by_key(|z| z.radius);
    let kept = before
        .and_then(|b| b.zone.as_deref())
        .and_then(|id| s.zone(id))
        .filter(|z| dist(z) <= z.radius as f64 + margin && best.is_none_or(|b| z.radius <= b.radius));
    Spot {
        zone: kept.or(best).map(|z| z.id.clone()),
        near,
        at: fix.at,
    }
}

/// A part's place: from `location`, else a car's `vehicle`; with `fresh`,
/// only while its values are fresh.
pub fn fix_of(m: &Model, device: &str, part: &str, fresh: bool) -> Option<Fix> {
    for cap in ["location", "vehicle"] {
        let get = |v: &str| {
            m.values
                .get(&(device.to_owned(), part.to_owned(), cap.to_owned(), v.to_owned()))
        };
        let (Some(a), Some(b)) = (get("latitude"), get("longitude")) else {
            continue;
        };
        if fresh && (a.quality != Quality::Fresh || b.quality != Quality::Fresh) {
            return None;
        }
        let (lat, lon) = (a.data.as_f64()?, b.data.as_f64()?);
        if !valid(lat, lon) {
            return None;
        }
        let acc = (cap == "location")
            .then(|| get("accuracy"))
            .flatten()
            .filter(|x| !fresh || x.quality == Quality::Fresh)
            .and_then(|x| x.data.as_f64());
        return Some(Fix {
            lat,
            lon,
            acc,
            at: a.at.max(b.at),
        });
    }
    None
}

/// Whether a part can say where it is.
pub fn has_place(m: &Model, device: &str, part: &str) -> bool {
    m.devices.get(device).is_some_and(|d| {
        d.info.parts.iter().any(|p| {
            p.part == part
                && p.capabilities
                    .iter()
                    .any(|c| c.capability == "location" || c.capability == "vehicle")
        })
    })
}

/// A person's own phone: its latest place and its spot in each home.
#[derive(Debug, Clone)]
struct Own {
    fix: Fix,
    spots: BTreeMap<String, Spot>,
}

/// A person's zone in a home, as worked out last.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PersonZone {
    /// The zone while away in one; none at home or in none.
    pub zone: Option<String>,
    pub since: i64,
    /// Known since the core started: a first one is not a change.
    pub known: bool,
}

/// Every home's zones, and where things and people are now, in memory.
#[derive(Debug, Default)]
pub struct Whereabouts {
    pub homes: BTreeMap<String, Settings>,
    /// Each part with a place: its spot in its device's home.
    parts: HashMap<(String, String), Spot>,
    own: HashMap<String, Own>,
    people: HashMap<(String, String), PersonZone>,
}

impl Whereabouts {
    /// A home's zones; the defaults when it set none.
    pub fn of(&self, home: &str) -> Settings {
        self.homes.get(home).cloned().unwrap_or_default()
    }
    pub fn part_spot(&self, device: &str, part: &str) -> Option<&Spot> {
        self.parts.get(&(device.to_owned(), part.to_owned()))
    }
    /// The spot of a person's own phone in a home, while it counts.
    pub fn own_spot(&self, home: &str, person: &str, now: i64) -> Option<&Spot> {
        let o = self.own.get(person)?;
        (now - o.fix.at <= OWN_COUNTS_MS).then(|| o.spots.get(home))?
    }
    pub fn own_fix(&self, person: &str) -> Option<&Fix> {
        self.own.get(person).map(|o| &o.fix)
    }
    pub fn person_zone(&self, home: &str, person: &str) -> Option<&PersonZone> {
        self.people.get(&(home.to_owned(), person.to_owned()))
    }
    pub fn person_zone_mut(&mut self, home: &str, person: &str) -> &mut PersonZone {
        self.people
            .entry((home.to_owned(), person.to_owned()))
            .or_default()
    }
    /// The name of a home's zone.
    pub fn zone_name(&self, home: &str, id: &str) -> Option<String> {
        self.homes.get(home)?.zone(id).map(|z| z.name.clone())
    }
    /// A person's own phone and zones are forgotten: their place was turned
    /// off, their tracking, or they were removed.
    pub fn forget_person(&mut self, person: &str) {
        self.own.remove(person);
        self.people.retain(|(_, p), _| p != person);
    }
    pub fn forget_own(&mut self, person: &str) {
        self.own.remove(person);
    }
    /// A person's zone in one home is forgotten (their tracking there ended).
    pub fn forget_zone(&mut self, home: &str, person: &str) {
        self.people.remove(&(home.to_owned(), person.to_owned()));
    }
    /// A home that is gone takes its zones and what was worked out in it.
    pub fn remove_home(&mut self, home: &str) {
        self.homes.remove(home);
        self.people.retain(|(h, _), _| h != home);
        for o in self.own.values_mut() {
            o.spots.remove(home);
        }
    }
    /// How many places and zones are held, for the memory's own figures.
    pub fn held(&self) -> (usize, usize) {
        (
            self.parts.len() + self.own.len(),
            self.homes.values().map(|s| s.zones.len()).sum(),
        )
    }
}

/// Works the spot of a part out again from its place now; a part with no
/// place loses its spot.
fn rework_part(m: &mut Model, device: &str, part: &str) -> Option<String> {
    let key = (device.to_owned(), part.to_owned());
    let Some(home) = m.device_home(device).map(str::to_owned) else {
        m.whereabouts.parts.remove(&key);
        return None;
    };
    let Some(fix) = fix_of(m, device, part, false) else {
        m.whereabouts.parts.remove(&key);
        return Some(home);
    };
    let s = m.whereabouts.of(&home);
    let centre = m.location_of(&home);
    let spot = work_out(&s, centre, &fix, m.whereabouts.parts.get(&key));
    m.whereabouts.parts.insert(key, spot);
    Some(home)
}

/// Works out a person's own spot in every home they are in.
fn rework_own(m: &mut Model, person: &str) {
    let Some(fix) = m.whereabouts.own.get(person).map(|o| o.fix) else {
        return;
    };
    let homes: Vec<String> = m
        .presence
        .homes
        .iter()
        .filter(|(_, hp)| hp.settings.get(person).is_some_and(|s| s.own_location))
        .map(|(h, _)| h.clone())
        .collect();
    let mut spots = BTreeMap::new();
    for h in homes {
        let s = m.whereabouts.of(&h);
        let centre = m.location_of(&h);
        let before = m.whereabouts.own.get(person).and_then(|o| o.spots.get(&h));
        spots.insert(h.clone(), work_out(&s, centre, &fix, before));
    }
    if let Some(o) = m.whereabouts.own.get_mut(person) {
        o.spots = spots;
    }
}

/// The people whose source this part is, by home.
fn owners(m: &Model, device: &str) -> Vec<(String, String)> {
    m.presence
        .homes
        .iter()
        .flat_map(|(h, hp)| {
            hp.settings
                .iter()
                .filter(|(_, s)| s.tracking && s.sources.iter().any(|(d, _)| d == device))
                .map(|(p, _)| (h.clone(), p.clone()))
        })
        .collect()
}

/// Places of these parts came, changed or went: their spots are worked out
/// again, their people's presence and zones follow, and the maps of their
/// homes are sent again.
pub fn on_places(core: &Arc<Core>, parts: &[(String, String)]) {
    if parts.is_empty() {
        return;
    }
    let mut homes = BTreeSet::new();
    let mut people = Vec::new();
    {
        let mut m = lock(&core.model);
        for (d, p) in parts {
            if let Some(h) = rework_part(&mut m, d, p) {
                homes.insert(h);
            }
            for x in owners(&m, d) {
                if !people.contains(&x) {
                    people.push(x);
                }
            }
        }
    }
    crate::presence::follow_places(core, people);
    for h in homes {
        map_changed(core, &h);
    }
}

/// Works out every spot of a home again: its zones or its place changed.
pub fn rework_home(core: &Arc<Core>, home: &str) {
    let people: Vec<(String, String)> = {
        let mut m = lock(&core.model);
        let parts: Vec<(String, String)> = m
            .whereabouts
            .parts
            .keys()
            .filter(|(d, _)| m.device_home(d) == Some(home))
            .cloned()
            .collect();
        for (d, p) in &parts {
            rework_part(&mut m, d, p);
        }
        let own: Vec<String> = m.whereabouts.own.keys().cloned().collect();
        for p in own {
            rework_own(&mut m, &p);
        }
        m.presence
            .homes
            .get(home)
            .map(|hp| {
                hp.settings
                    .iter()
                    .filter(|(_, s)| s.tracking)
                    .map(|(p, _)| (home.to_owned(), p.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    crate::presence::follow_places(core, people);
    map_changed(core, home);
}

// ------------------------------------------------------------------ the map

/// The map as the asker may see it (`MapNow`).
pub fn map_json(m: &Model, home: &str, asker: &Principal) -> Json {
    let now = now_ms();
    let place = |fix: &Fix, zone: Option<&str>| {
        let mut v = json!({ "latitude": fix.lat, "longitude": fix.lon, "at": format_rfc3339(fix.at) });
        if let Some(a) = fix.acc {
            v["accuracy"] = json!(a.round());
        }
        if let Some(z) = zone {
            v["zone"] = json!(z);
        }
        v
    };
    let zone_of = |s: &Spot| match s.near {
        Where::Home => Some(home.to_owned()),
        _ => s.zone.clone(),
    };
    let mut people = Vec::new();
    if let Some(hp) = m.presence.home(home) {
        for id in m.people.keys() {
            if people.len() >= MAP_PEOPLE {
                break;
            }
            let s = hp.settings.get(id).cloned().unwrap_or_default();
            if !s.tracking || (!s.on_map && asker.person != *id) {
                continue;
            }
            let seen = crate::presence::seen(m, home, asker, id);
            if seen == crate::presence::Seen::No {
                continue;
            }
            // The latest place among their sources and their own phone.
            let mut best: Option<(Fix, Option<String>, Option<String>)> = None;
            for (d, p) in &s.sources {
                let Some(fix) = fix_of(m, d, p, false) else {
                    continue;
                };
                if best.as_ref().is_none_or(|b| fix.at > b.0.at) {
                    let z = m.whereabouts.part_spot(d, p).and_then(zone_of);
                    best = Some((fix, z, Some(d.clone())));
                }
            }
            if s.own_location
                && let Some(o) = m.whereabouts.own.get(id)
                && now - o.fix.at <= OWN_KEPT_MS
                && best.as_ref().is_none_or(|b| o.fix.at > b.0.at)
            {
                best = Some((o.fix, o.spots.get(home).and_then(zone_of), None));
            }
            let Some((fix, zone, device)) = best else { continue };
            let mut v = place(&fix, zone.as_deref());
            v["id"] = json!(id);
            if let (Some(d), crate::presence::Seen::Full) = (device, seen) {
                v["device"] = json!(d);
            }
            people.push(v);
        }
    }
    let mut devices = Vec::new();
    for ((d, p), spot) in &m.whereabouts.parts {
        if devices.len() >= MAP_PARTS {
            break;
        }
        if m.device_home(d) != Some(home)
            || m.presence.owner_of(d).is_some()
            || asker.device_right(m, d) < Right::See
        {
            continue;
        }
        let Some(fix) = fix_of(m, d, p, false) else {
            continue;
        };
        let mut v = place(&fix, zone_of(spot).as_deref());
        v["device"] = json!(d);
        v["part"] = json!(p);
        devices.push(v);
    }
    devices.sort_by(|a, b| a["device"].as_str().cmp(&b["device"].as_str()));
    json!({ "people": people, "devices": devices })
}

/// The maps of a home are sent again, at most once a second: the first
/// change waits for the second to pass, and what came meanwhile goes with
/// it.
pub fn map_changed(core: &Arc<Core>, home: &str) {
    if !lock(&core.map_due).insert(home.to_owned()) {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        lock(&core.map_due).remove(home);
        core.bus.send(
            Topic::Map {
                home: home.to_owned(),
            },
            Json::Null,
        );
        return;
    };
    let (core, home) = (Arc::clone(core), home.to_owned());
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(MAP_EVERY_MS)).await;
        lock(&core.map_due).remove(&home);
        core.bus.send(Topic::Map { home }, Json::Null);
    });
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/zones", get(zones_get).put(zones_put))
        .route("/map", get(map_get))
        .route("/people/{id}/location", put(location_put).delete(location_delete))
}

fn may_configure(p: &Principal) -> bool {
    p.is_admin() || p.rights.home >= Right::Configure
}

/// A home's zones as the API's `Zones`.
pub fn zones_json(m: &Model, home: &str) -> Json {
    let s = m.whereabouts.of(home);
    let mut v = json!({ "home_radius": s.home_radius, "zones": s.zones });
    if let Some((a, b)) = m.location_of(home) {
        v["home"] = json!({ "id": home, "latitude": a, "longitude": b });
    }
    v
}

async fn zones_get(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    if !crate::presence::sees_household(&m, &p.home, &p) && !may_configure(&p) {
        return Err(ApiError::forbidden(
            "the home's zones are for the people who live here",
        ));
    }
    ok(zones_json(&m, &p.home))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneIn {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    icon: Option<String>,
    latitude: f64,
    longitude: f64,
    radius: Json,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZonesIn {
    home_radius: Json,
    zones: Vec<ZoneIn>,
}

fn icon_ok(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|x| x.is_ascii_lowercase())
        && s.len() <= 40
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
}

fn zone_id_ok(s: &str) -> bool {
    s.strip_prefix("z_").is_some_and(|r| {
        (1..=62).contains(&r.len())
            && r.chars()
                .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
    })
}

fn radius_in(v: &Json, at: &str, min: i64, max: i64) -> Result<i64, ApiError> {
    v.as_i64()
        .filter(|r| (min..=max).contains(r))
        .ok_or_else(|| ApiError::invalid(at, format!("whole metres from {min} to {max}")))
}

/// Checks a home's zones as sent and gives new ones their ids.
fn checked(b: ZonesIn) -> Result<Settings, ApiError> {
    let home_radius = radius_in(&b.home_radius, "/home_radius", MIN_HOME_RADIUS, MAX_HOME_RADIUS)?;
    if b.zones.len() > MAX_ZONES {
        return Err(ApiError::invalid("/zones", format!("at most {MAX_ZONES} zones")));
    }
    let mut out: Vec<Zone> = Vec::new();
    let taken: BTreeSet<String> = b.zones.iter().filter_map(|z| z.id.clone()).collect();
    for (i, z) in b.zones.into_iter().enumerate() {
        let at = |f: &str| format!("/zones/{i}/{f}");
        let name = z.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(ApiError::invalid(
                at("name"),
                format!("a name of 1 to {MAX_NAME} characters"),
            ));
        }
        if out.iter().any(|x| x.name.to_lowercase() == name.to_lowercase()) {
            return Err(ApiError::invalid(at("name"), "another zone has this name"));
        }
        if let Some(ic) = &z.icon
            && !icon_ok(ic)
        {
            return Err(ApiError::invalid(at("icon"), "an icon's name"));
        }
        if !valid(z.latitude, z.longitude) {
            return Err(ApiError::invalid(
                at("latitude"),
                "a latitude within ±90 and a longitude within ±180",
            ));
        }
        let radius = radius_in(&z.radius, &at("radius"), MIN_RADIUS, MAX_RADIUS)?;
        let id = match z.id {
            Some(id) if !zone_id_ok(&id) => return Err(ApiError::invalid(at("id"), "a zone's id: z_work")),
            Some(id) if out.iter().any(|x| x.id == id) => {
                return Err(ApiError::invalid(at("id"), "another zone has this id"));
            }
            Some(id) => id,
            None => {
                let base = format!("z_{}", homesm_base::ids::slug(&name, 40));
                let mut id = base.clone();
                let mut n = 2;
                while taken.contains(&id) || out.iter().any(|x| x.id == id) {
                    id = format!("{base}_{n}");
                    n += 1;
                }
                id
            }
        };
        out.push(Zone {
            id,
            name,
            icon: z.icon.filter(|s| !s.is_empty()),
            latitude: z.latitude,
            longitude: z.longitude,
            radius,
        });
    }
    Ok(Settings {
        home_radius,
        zones: out,
    })
}

async fn zones_put(State(core): St, Auth(p): Auth, Body(b): Body<ZonesIn>) -> R {
    if !may_configure(&p) {
        return Err(ApiError::forbidden(
            "only a person who may configure the home sets its zones",
        ));
    }
    let s = checked(b)?;
    let (home, by, doc) = (p.home.clone(), p.person.clone(), s.version().to_string());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &home);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO zones (home, doc) VALUES (?1, ?2)",
                    params![home, doc],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "zones.changed", &home, before)
        })
        .await?;
    lock(&core.model).whereabouts.homes.insert(p.home.clone(), s);
    // Who is in which zone, and rules that name them, are worked out again.
    rework_home(&core, &p.home);
    crate::automation::recheck(&core);
    let m = lock(&core.model);
    ok(zones_json(&m, &p.home))
}

async fn map_get(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    ok(map_json(&m, &p.home, &p))
}

/// Where a person's own phone says they are (`LocationFix`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixIn {
    latitude: f64,
    longitude: f64,
    accuracy: f64,
}

async fn location_put(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<FixIn>) -> R {
    if p.person != id {
        return Err(ApiError::forbidden(
            "only the person themselves says where their phone is",
        ));
    }
    if !valid(b.latitude, b.longitude) {
        return Err(ApiError::invalid(
            "/latitude",
            "a latitude within ±90 and a longitude within ±180",
        ));
    }
    if !(b.accuracy.is_finite() && (0.0..=100_000.0).contains(&b.accuracy)) {
        return Err(ApiError::invalid("/accuracy", "metres, from 0 to 100,000"));
    }
    let now = now_ms();
    let people = {
        let mut m = lock(&core.model);
        let on: Vec<String> = m
            .presence
            .homes
            .iter()
            .filter(|(_, hp)| hp.settings.get(&id).is_some_and(|s| s.tracking && s.own_location))
            .map(|(h, _)| h.clone())
            .collect();
        if !on.contains(&p.home) {
            return Err(ApiError::conflict(
                "your phone does not say where you are: turn it on under Where you are first",
            ));
        }
        if let Some(o) = m.whereabouts.own.get(&id)
            && now - o.fix.at < OWN_EVERY_MS
            && now >= o.fix.at
        {
            let mut e = ApiError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "too_many_attempts",
                "at most one place every 10 seconds",
            );
            e.retry_after_s = Some((OWN_EVERY_MS - (now - o.fix.at) + 999) / 1000);
            return Err(e);
        }
        let fix = Fix {
            lat: b.latitude,
            lon: b.longitude,
            acc: Some(b.accuracy),
            at: now,
        };
        let spots = m
            .whereabouts
            .own
            .get(&id)
            .map(|o| o.spots.clone())
            .unwrap_or_default();
        m.whereabouts.own.insert(id.clone(), Own { fix, spots });
        rework_own(&mut m, &id);
        on.into_iter().map(|h| (h, id.clone())).collect::<Vec<_>>()
    };
    let homes: Vec<String> = people.iter().map(|(h, _)| h.clone()).collect();
    crate::presence::follow_places(&core, people);
    for h in homes {
        map_changed(&core, &h);
    }
    no_content()
}

async fn location_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    if p.person != id && !p.is_admin() {
        return Err(ApiError::forbidden(
            "only the person and administrators forget this",
        ));
    }
    let people: Vec<(String, String)> = {
        let mut m = lock(&core.model);
        if !m.people.contains_key(&id) {
            return Err(ApiError::not_found("person"));
        }
        m.whereabouts.forget_own(&id);
        m.presence.homes.keys().map(|h| (h.clone(), id.clone())).collect()
    };
    let homes: Vec<String> = people.iter().map(|(h, _)| h.clone()).collect();
    crate::presence::follow_places(&core, people);
    for h in homes {
        map_changed(&core, &h);
    }
    no_content()
}

#[cfg(test)]
mod tests;
