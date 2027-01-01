//! Replacing a device with new hardware (docs/contracts/api.md, "Replacing
//! a device"). A relay breaks; the person pairs a new one and puts it in
//! the old one's place: the old device's id now names the new hardware, its
//! parts renamed to the old part ids, so every rule, scene, card, right and
//! value keeps naming what it named.
//!
//! - [`check`]: every use of the old device and its parts, with where it
//!   is and whether the new device covers it by a mapping of the parts;
//!   and the uses of the new device, which must be none.
//! - [`replace`]: the swap, in one transaction of `home.db` and then the
//!   model, recorded as `device.replaced` with the hardware before and
//!   after; then the module's notice (`device.replaced`) and the old
//!   hardware's removal (`device.remove`), whose failures stop nothing.
//! - [`unreplace`]: its undo, from what the replacement kept in
//!   `device_replacement`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::Quality;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{DAY, format_rfc3339, now_ms};
use homesm_protocol::{self as proto, code, method};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use homesm_base::{Cause, CauseBy};

use crate::api::{ApiError, Auth, Body, Principal, visible_device};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Hardware, Model, PartOverride, Replacement, Right, ValueKey, ValueState};
use crate::readings::Changed;

/// Uses listed in one check; more are only counted.
pub const MAX_USES: usize = 2_000;
/// Uses of the new device listed.
pub const MAX_IN_USE: usize = 100;
/// Parts in one mapping.
pub const MAX_PARTS: usize = 200;
/// Replacements kept per device, newest first; older ones are forgotten.
pub const MAX_REPLACEMENTS: usize = 20;
/// A device added longer ago than this is not new.
const NEW_FOR_MS: i64 = DAY;
/// The longest part id.
const MAX_PART_ID: usize = 32;
/// Time for a module to answer `device.replaced` and `device.remove`.
const MODULE_MS: u64 = proto::REQUEST_TIMEOUT_MS;

/// The modules of the core's own: their devices have no hardware to replace.
fn own_module(m: &str) -> bool {
    m == crate::helpers::MODULE
        || m == crate::lists::MODULE
        || m == crate::machine::MODULE
        || m == crate::radar::MODULE
        || m == crate::energy::device::MODULE
}

// ------------------------------------------------------------------ uses

/// What a use needs of the device.
#[derive(Debug, Clone, PartialEq)]
enum Need {
    /// The device itself: a right, a tile without a part, a trigger on it.
    Device,
    /// One of its parts, whatever it can do.
    Part,
    Capability(String),
    Value(String, String),
    Command(String, String),
    Event(String, String),
}

/// A use found: where within its document, which part, what it needs.
#[derive(Debug, Clone)]
struct Found {
    at: String,
    part: Option<String>,
    group: bool,
    need: Need,
}

/// What uses it: a document, an arrangement, a helper, a person, a token.
#[derive(Debug, Clone)]
struct Owner {
    kind: &'static str,
    id: String,
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct Use {
    owner: Owner,
    found: Found,
}

/// The device a scan looks for, with what its groups need: its room and
/// its parts' kinds.
struct Target {
    id: String,
    place: Option<String>,
    parts: Vec<(String, String)>,
}

impl Target {
    fn of(d: &DeviceRec) -> Target {
        Target {
            id: d.id.clone(),
            place: d.place.clone(),
            parts: d
                .info
                .parts
                .iter()
                .map(|p| (p.part.clone(), d.part_kind(&p.part)))
                .collect(),
        }
    }
}

/// A JSON Pointer's step for a key (RFC 6901).
fn step(at: &str, key: &str) -> String {
    format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn text<'a>(o: &'a Map<String, Json>, k: &str) -> Option<&'a str> {
    o.get(k).and_then(Json::as_str)
}

/// What the object holding a target asks of it, by the key it is under:
/// a step's or a trigger's `target` its command or event, a snapshot's
/// `targets` its capabilities, a count its value.
fn needs_from(holder: Option<&Map<String, Json>>, key: Option<&str>) -> Vec<Need> {
    let Some(h) = holder else {
        return vec![Need::Part];
    };
    let cap = text(h, "capability");
    match (key, cap) {
        (Some("target"), Some(c)) => {
            if let Some(cmd) = text(h, "command") {
                vec![Need::Command(c.into(), cmd.into())]
            } else if let Some(ev) = text(h, "event") {
                vec![Need::Event(c.into(), ev.into())]
            } else {
                vec![Need::Capability(c.into())]
            }
        }
        (Some("targets"), _) => {
            let caps: Vec<Need> = h
                .get("capabilities")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .map(|c| Need::Capability(c.into()))
                .collect();
            if caps.is_empty() { vec![Need::Part] } else { caps }
        }
        (Some("count"), Some(c)) => match text(h, "value") {
            Some(v) => vec![Need::Value(c.into(), v.into())],
            None => vec![Need::Capability(c.into())],
        },
        _ => vec![Need::Part],
    }
}

/// An object that names the device: a value, a target, a card or a tile.
fn found_in(
    o: &Map<String, Json>,
    at: &str,
    holder: Option<&Map<String, Json>>,
    key: Option<&str>,
    out: &mut Vec<Found>,
) {
    let part = text(o, "part").map(str::to_owned);
    let mut push = |part: Option<String>, need: Need| {
        out.push(Found {
            at: at.to_owned(),
            part,
            group: false,
            need,
        })
    };
    if let (Some(c), Some(v)) = (text(o, "capability"), text(o, "value")) {
        push(part, Need::Value(c.into(), v.into()));
        return;
    }
    // A card: the values its options show.
    let mut shown = Vec::new();
    if let Some(opt) = o.get("options").and_then(Json::as_object) {
        if let (Some(c), Some(v)) = (text(opt, "capability"), text(opt, "value")) {
            shown.push((part.clone(), c.to_owned(), v.to_owned()));
        }
        for x in opt.get("show").and_then(Json::as_array).into_iter().flatten() {
            if let Some(xo) = x.as_object()
                && let (Some(c), Some(v)) = (text(xo, "capability"), text(xo, "value"))
            {
                let p = text(xo, "part").map(str::to_owned).or_else(|| part.clone());
                shown.push((p, c.to_owned(), v.to_owned()));
            }
        }
    }
    if !shown.is_empty() {
        for (p, c, v) in shown {
            push(p, Need::Value(c, v));
        }
        return;
    }
    match part {
        Some(p) => {
            for need in needs_from(holder, key) {
                push(Some(p.clone()), need);
            }
        }
        None => push(None, Need::Device),
    }
}

/// Every place within a document that names the device, or one of its
/// parts as one of a kind in its place.
fn walk(
    v: &Json,
    at: &str,
    holder: Option<&Map<String, Json>>,
    key: Option<&str>,
    t: &Target,
    m: &Model,
    out: &mut Vec<Found>,
) {
    match v {
        Json::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                walk(x, &format!("{at}/{i}"), holder, key, t, m, out);
            }
        }
        Json::Object(o) => {
            if text(o, "device") == Some(t.id.as_str()) {
                found_in(o, at, holder, key, out);
                return;
            }
            if o.get("device").is_none()
                && matches!(key, Some("target" | "targets" | "count"))
                && let (Some(place), Some(kind)) = (text(o, "place"), text(o, "kind"))
            {
                let inner = o.get("include_inner_places").and_then(Json::as_bool) == Some(true);
                let inside = t.place.as_deref().is_some_and(|dp| {
                    if inner {
                        m.place_contains(place, dp)
                    } else {
                        dp == place
                    }
                });
                if inside {
                    for (part, k) in &t.parts {
                        if k == kind {
                            for need in needs_from(holder, key) {
                                out.push(Found {
                                    at: at.to_owned(),
                                    part: Some(part.clone()),
                                    group: true,
                                    need,
                                });
                            }
                        }
                    }
                }
                return;
            }
            for (k, x) in o {
                walk(x, &step(at, k), Some(o), Some(k), t, m, out);
            }
        }
        _ => {}
    }
}

/// A home screen's layer names a device's card by its id too, `d_x` or
/// `d_x/<part>`: among favourites, moved, hidden, shown again, and as the
/// key of a card it changes (whose card names the device as well).
fn card_ids(v: &Json, at: &str, t: &Target, out: &mut Vec<Found>) {
    let named = |s: &str| -> Option<Option<String>> {
        if s == t.id {
            return Some(None);
        }
        s.strip_prefix(t.id.as_str())?
            .strip_prefix('/')
            .map(|p| Some(p.to_owned()))
    };
    let found = |at: String, part: Option<String>| Found {
        at,
        need: if part.is_some() { Need::Part } else { Need::Device },
        part,
        group: false,
    };
    match v {
        Json::String(s) => {
            if let Some(part) = named(s) {
                out.push(found(at.to_owned(), part));
            }
        }
        Json::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                card_ids(x, &format!("{at}/{i}"), t, out);
            }
        }
        Json::Object(o) => {
            for (k, x) in o {
                // A card names the device with `device`, which `walk` finds.
                if k == "device" {
                    continue;
                }
                if let Some(part) = named(k)
                    && !x.is_object()
                {
                    out.push(found(step(at, k), part));
                }
                card_ids(x, &step(at, k), t, out);
            }
        }
        _ => {}
    }
}

/// Everything that may name a device, gathered once.
struct Sources {
    /// Rules, routines and scenes: kind, id, name, document.
    docs: Vec<(&'static str, String, String, Json)>,
    /// Arrangements: owner (`home`, `person:u_x`, `group:g_x`,
    /// `panel:pn_x`), document, and a wall panel's name.
    screens: Vec<(String, Json, Option<String>)>,
    /// Helpers: id, settings.
    helpers: Vec<(String, Json, String)>,
    /// People's channels.
    channels: Vec<(String, Vec<(String, String)>)>,
    /// Tokens and connections: kind, id, name, the devices they have rights on.
    tokens: Vec<(&'static str, String, String, Vec<String>)>,
}

/// What may use a device of `home`: that home's documents, screens and
/// helpers, and everyone's channels and tokens.
async fn sources(core: &Arc<Core>, home: &str) -> Result<Sources, ApiError> {
    let h = home.to_owned();
    let screens: Vec<(String, Json, Option<String>)> = core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT s.owner, s.document,
                       (SELECT json_extract(p.doc, '$.name') FROM panel p WHERE 'panel:' || p.id = s.owner)
                     FROM screen s WHERE s.home = ?1 ORDER BY s.owner",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([h], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .filter_map(|(o, d, n)| serde_json::from_str(&d).ok().map(|d| (o, d, n)))
                .collect();
            Ok(rows)
        })
        .await?;
    // The engine before the model (automation.rs, "Lock order").
    let docs = {
        let a = lock(&core.auto);
        let mut out = Vec::new();
        for (kind, k) in [
            ("rule", homesm_rules::DocKind::Rule),
            ("routine", homesm_rules::DocKind::Routine),
            ("scene", homesm_rules::DocKind::Scene),
        ] {
            for d in a.engine(home).map(|e| e.list(k)).unwrap_or_default() {
                if let Ok(j) = serde_json::to_value(d) {
                    out.push((kind, d.id().to_owned(), d.name().to_owned(), j));
                }
            }
        }
        out
    };
    let helpers = {
        let h = lock(&core.helpers);
        h.settings
            .iter()
            .filter_map(|(id, s)| {
                Some((
                    id.clone(),
                    serde_json::to_value(s).ok()?,
                    s.of.clone().unwrap_or_default(),
                ))
            })
            .collect()
    };
    let channels = lock(&core.channels)
        .all()
        .map(|(p, c)| (p.clone(), c.clone()))
        .collect();
    let tokens = lock(&core.tokens)
        .values()
        .filter(|t| t.kind != "signed_in_device" && !t.rights.devices.is_empty())
        .map(|t| {
            let kind = if t.kind == crate::mcp::KIND {
                "connection"
            } else {
                "token"
            };
            (
                kind,
                t.id.clone(),
                t.name.clone(),
                t.rights.devices.keys().cloned().collect(),
            )
        })
        .collect();
    Ok(Sources {
        docs,
        screens,
        helpers,
        channels,
        tokens,
    })
}

/// Every use of the device `t`, at most `max`, and how many there are.
fn uses_of(src: &Sources, m: &Model, t: &Target, admin: bool, max: usize) -> (Vec<Use>, usize) {
    let mut out: Vec<Use> = Vec::new();
    let mut total = 0usize;
    let mut add = |owner: Owner, found: Vec<Found>| {
        for f in found {
            total += 1;
            if out.len() < max {
                out.push(Use {
                    owner: owner.clone(),
                    found: f,
                });
            }
        }
    };
    for (kind, id, name, doc) in &src.docs {
        let mut f = Vec::new();
        walk(doc, "", None, None, t, m, &mut f);
        add(
            Owner {
                kind,
                id: id.clone(),
                name: Some(name.clone()),
            },
            f,
        );
    }
    for (owner, doc, panel) in &src.screens {
        let mut f = Vec::new();
        walk(doc, "", None, None, t, m, &mut f);
        card_ids(doc, "", t, &mut f);
        // Whose it is, for an administrator: a person's, a group's, a panel's name.
        let name = match crate::screen::Owner::parse(owner) {
            _ if !admin => None,
            Some(crate::screen::Owner::Person(u)) => m.people.get(&u).map(|p| p.name.clone()),
            Some(crate::screen::Owner::Group(g)) => m.groups.by_id.get(&g).and_then(|x| x.name.clone()),
            Some(crate::screen::Owner::Panel(_)) => panel.clone(),
            _ => None,
        };
        add(
            Owner {
                kind: "screen",
                id: owner.clone(),
                name,
            },
            f,
        );
    }
    for (id, settings, of) in &src.helpers {
        if id == &t.id {
            continue;
        }
        let mut f = Vec::new();
        walk(settings, "", None, None, t, m, &mut f);
        // A group's member needs what the group commands, of what it had.
        let caps: Vec<&str> = crate::helpers::group_caps(of)
            .map(|c| c.1.to_vec())
            .unwrap_or_default();
        let mut found = Vec::new();
        for x in f {
            if x.at.starts_with("/members/") && x.need == Need::Part && !caps.is_empty() {
                let had: Vec<&str> = x
                    .part
                    .as_deref()
                    .and_then(|p| m.devices.get(&t.id).and_then(|d| d.part(p)))
                    .map(|p| {
                        caps.iter()
                            .copied()
                            .filter(|c| p.capabilities.iter().any(|pc| pc.capability == *c))
                            .collect()
                    })
                    .unwrap_or_default();
                for c in &had {
                    found.push(Found {
                        need: Need::Capability((*c).into()),
                        ..x.clone()
                    });
                }
                if had.is_empty() {
                    found.push(x);
                }
            } else {
                found.push(x);
            }
        }
        add(
            Owner {
                kind: "helper",
                id: id.clone(),
                name: m.devices.get(id).map(|d| d.name.clone()),
            },
            found,
        );
    }
    for p in m.people.values() {
        if p.rights.devices.contains_key(&t.id) {
            add(
                Owner {
                    kind: "right",
                    id: p.id.clone(),
                    name: Some(p.name.clone()),
                },
                vec![Found {
                    at: step("/devices", &t.id),
                    part: None,
                    group: false,
                    need: Need::Device,
                }],
            );
        }
    }
    for (person, list) in &src.channels {
        let found: Vec<Found> = list
            .iter()
            .enumerate()
            .filter(|(_, (d, _))| d == &t.id)
            .map(|(i, (_, part))| Found {
                at: format!("/channels/{i}"),
                part: Some(part.clone()),
                group: false,
                need: Need::Capability(crate::messaging::CAPABILITY.into()),
            })
            .collect();
        add(
            Owner {
                kind: "channel",
                id: person.clone(),
                name: m.people.get(person).map(|p| p.name.clone()),
            },
            found,
        );
    }
    for (kind, id, name, devices) in &src.tokens {
        if devices.contains(&t.id) {
            add(
                Owner {
                    kind,
                    id: id.clone(),
                    name: Some(name.clone()),
                },
                vec![Found {
                    at: step("/rights/devices", &t.id),
                    part: None,
                    group: false,
                    need: Need::Device,
                }],
            );
        }
    }
    // Adaptive Lighting names a light alone or as an exception.
    for (home, s) in &m.adaptive.homes {
        let found: Vec<Found> = [("lights", &s.lights), ("except", &s.except)]
            .into_iter()
            .flat_map(|(at, list)| {
                list.iter()
                    .enumerate()
                    .filter(|(_, r)| r.device == t.id)
                    .map(move |(i, r)| Found {
                        at: format!("/{at}/{i}"),
                        part: Some(r.part.clone()),
                        group: false,
                        need: Need::Part,
                    })
            })
            .collect();
        add(
            Owner {
                kind: "adaptive_lighting",
                id: home.clone(),
                name: Some(m.home_name(home)),
            },
            found,
        );
    }
    // Room Lighting names its lights, its sensors and its light sensor.
    for (room, (_, s)) in &m.room_lighting.rooms {
        let mut found: Vec<Found> = Vec::new();
        for (i, r) in s.lights.iter().enumerate().filter(|(_, r)| r.device == t.id) {
            found.push(Found {
                at: format!("/lights/{i}"),
                part: Some(r.part.clone()),
                group: false,
                need: Need::Capability("onoff".into()),
            });
        }
        for (i, x) in s.sensors.iter().enumerate().filter(|(_, x)| x.device == t.id) {
            found.push(Found {
                at: format!("/sensors/{i}"),
                part: Some(x.part.clone()),
                group: false,
                need: Need::Capability("occupancy".into()),
            });
        }
        if let Some(d) = s.dark.as_ref().filter(|d| d.device == t.id) {
            found.push(Found {
                at: "/dark".into(),
                part: Some(d.part.clone()),
                group: false,
                need: Need::Capability("illuminance_measurement".into()),
            });
        }
        add(
            Owner {
                kind: "room_lighting",
                id: room.clone(),
                name: m.places.get(room).map(|p| p.name.clone()),
            },
            found,
        );
    }
    (out, total)
}

// ------------------------------------------------------------------ the mapping

fn caps_of(p: &proto::Part) -> BTreeSet<&str> {
    p.capabilities.iter().map(|c| c.capability.as_str()).collect()
}

/// The core's proposal: each old part to the new part with its id, else
/// to the first new part left with the same capabilities, else to the one
/// left with the most capabilities in common.
pub(crate) fn propose(old: &DeviceRec, new: &DeviceRec) -> BTreeMap<String, String> {
    let mut free: Vec<&proto::Part> = new.info.parts.iter().collect();
    let mut out = BTreeMap::new();
    let mut left = Vec::new();
    for op in &old.info.parts {
        match free.iter().position(|np| np.part == op.part) {
            Some(i) => {
                out.insert(op.part.clone(), free.remove(i).part.clone());
            }
            None => left.push(op),
        }
    }
    let mut rest = Vec::new();
    for op in left {
        let oc = caps_of(op);
        match free.iter().position(|np| caps_of(np) == oc) {
            Some(i) => {
                out.insert(op.part.clone(), free.remove(i).part.clone());
            }
            None => rest.push(op),
        }
    }
    for op in rest {
        let oc = caps_of(op);
        let mut best: Option<(usize, usize)> = None;
        for (i, np) in free.iter().enumerate() {
            let n = caps_of(np).intersection(&oc).count();
            if n > 0 && best.is_none_or(|(_, b)| n > b) {
                best = Some((i, n));
            }
        }
        if let Some((i, _)) = best {
            out.insert(op.part.clone(), free.remove(i).part.clone());
        }
    }
    out
}

/// `main:switch_0,socket_2:` as a mapping; an empty new part is none.
fn parse_parts(s: &str) -> Result<BTreeMap<String, String>, ApiError> {
    let mut out = BTreeMap::new();
    for pair in s.split(',').filter(|p| !p.is_empty()) {
        let (o, n) = pair
            .split_once(':')
            .ok_or_else(|| ApiError::invalid("/parts", "pairs of old part and new part: main:switch_0"))?;
        out.insert(o.to_owned(), n.to_owned());
    }
    Ok(out)
}

/// Checks a mapping against both devices; drops old parts with no successor.
fn checked_map(
    map: BTreeMap<String, String>,
    old: &DeviceRec,
    new: &DeviceRec,
) -> Result<BTreeMap<String, String>, ApiError> {
    if map.len() > MAX_PARTS {
        return Err(ApiError::invalid("/parts", format!("at most {MAX_PARTS} parts")));
    }
    let mut seen = BTreeSet::new();
    let mut out = BTreeMap::new();
    for (o, n) in map {
        if old.part(&o).is_none() {
            return Err(ApiError::invalid(
                format!("/parts/{o}"),
                "the old device has no such part",
            ));
        }
        if n.is_empty() {
            continue;
        }
        if new.part(&n).is_none() {
            return Err(ApiError::invalid(
                format!("/parts/{o}"),
                "the new device has no such part",
            ));
        }
        if !seen.insert(n.clone()) {
            return Err(ApiError::invalid(
                format!("/parts/{o}"),
                "a new part takes the place of one old part at most",
            ));
        }
        out.insert(o, n);
    }
    Ok(out)
}

/// What the use needs, judged on the new device by the mapping: the new
/// part that serves it, or what it lacks.
fn cover(
    need: &Need,
    part: Option<&str>,
    map: &BTreeMap<String, String>,
    new: &DeviceRec,
) -> Result<Option<String>, &'static str> {
    let cat = Catalogue::get();
    let fits = |np: &str| -> Result<(), &'static str> {
        let pc = |c: &str| new.part_capability(np, c).ok_or("capability");
        match need {
            Need::Device | Need::Part => Ok(()),
            Need::Capability(c) => pc(c).map(|_| ()),
            Need::Value(c, v) => {
                let pc = pc(c)?;
                if new.values_of(pc).iter().any(|x| x == v) {
                    Ok(())
                } else {
                    Err("value")
                }
            }
            Need::Command(c, cmd) => {
                pc(c)?;
                cat.capability(c)
                    .and_then(|x| x.command(cmd))
                    .map(|_| ())
                    .ok_or("command")
            }
            Need::Event(c, e) => {
                pc(c)?;
                cat.capability(c)
                    .and_then(|x| x.event(e))
                    .map(|_| ())
                    .ok_or("event")
            }
        }
    };
    if *need == Need::Device {
        return Ok(None);
    }
    match part {
        Some(p) => {
            let np = map.get(p).ok_or("part")?;
            if new.part(np).is_none() {
                return Err("part");
            }
            fits(np).map(|_| Some(np.clone()))
        }
        // A value of the device shown without naming a part: any part.
        None => {
            let mut lacks = "capability";
            for np in &new.info.parts {
                match fits(&np.part) {
                    Ok(()) => return Ok(Some(np.part.clone())),
                    Err(l) if l != "capability" => lacks = l,
                    Err(_) => {}
                }
            }
            Err(lacks)
        }
    }
}

fn use_json(u: &Use, judged: Option<(&BTreeMap<String, String>, &DeviceRec)>) -> (Json, bool) {
    let mut owner = json!({ "kind": u.owner.kind, "id": u.owner.id });
    if let Some(n) = &u.owner.name {
        owner["name"] = json!(n);
    }
    let f = &u.found;
    let mut v = json!({ "in": owner, "at": f.at, "covered": true });
    if let Some(p) = &f.part {
        v["part"] = json!(p);
    }
    if f.group {
        v["group"] = json!(true);
    }
    match &f.need {
        Need::Device | Need::Part => {}
        Need::Capability(c) => v["capability"] = json!(c),
        Need::Value(c, x) => {
            v["capability"] = json!(c);
            v["value"] = json!(x);
        }
        Need::Command(c, x) => {
            v["capability"] = json!(c);
            v["command"] = json!(x);
        }
        Need::Event(c, x) => {
            v["capability"] = json!(c);
            v["event"] = json!(x);
        }
    }
    let mut covered = true;
    if let Some((map, new)) = judged {
        match cover(&f.need, f.part.as_deref(), map, new) {
            Ok(by) => {
                if let Some(b) = by {
                    v["by"] = json!(b);
                }
            }
            Err(lacks) => {
                covered = false;
                v["covered"] = json!(false);
                v["lacks"] = json!(lacks);
            }
        }
    }
    (v, covered)
}

// ------------------------------------------------------------------ the check

/// The two devices, after the rights and kinds are checked.
fn pair(core: &Core, p: &Principal, old: &str, new: &str) -> Result<(DeviceRec, DeviceRec), ApiError> {
    visible_device(core, p, old, Right::Configure)?;
    if !lock(&core.model).devices.contains_key(new) {
        return Err(ApiError::invalid("/with", "no such device"));
    }
    visible_device(core, p, new, Right::Configure).map_err(|e| {
        if e.status == StatusCode::NOT_FOUND {
            ApiError::invalid("/with", "no such device")
        } else {
            e
        }
    })?;
    if old == new {
        return Err(ApiError::invalid("/with", "a device does not replace itself"));
    }
    let m = lock(&core.model);
    let (Some(o), Some(n)) = (m.devices.get(old), m.devices.get(new)) else {
        return Err(ApiError::not_found("device"));
    };
    if own_module(&o.module) {
        return Err(ApiError::invalid(
            "/with",
            "a helper, a list and this machine have no hardware to replace",
        ));
    }
    if own_module(&n.module) {
        return Err(ApiError::invalid(
            "/with",
            "a helper, a list and this machine are no hardware to replace with",
        ));
    }
    Ok((o.clone(), n.clone()))
}

/// The check's answer, and whether the new device is in use.
async fn check_of(
    core: &Arc<Core>,
    p: &Principal,
    old: &DeviceRec,
    new: &DeviceRec,
    map: &BTreeMap<String, String>,
) -> Result<(Json, bool), ApiError> {
    let src = sources(core, &old.home).await?;
    let m = lock(&core.model);
    let (uses, total) = uses_of(&src, &m, &Target::of(old), p.is_admin(), MAX_USES);
    let (in_use, _) = uses_of(&src, &m, &Target::of(new), p.is_admin(), MAX_IN_USE);
    drop(m);
    let (mut covered, mut missing) = (0usize, 0usize);
    let list: Vec<Json> = uses
        .iter()
        .map(|u| {
            let (j, ok) = use_json(u, Some((map, new)));
            if ok {
                covered += 1;
            } else {
                missing += 1;
            }
            j
        })
        .collect();
    let mut warnings = Vec::new();
    if old.kind != new.kind {
        warnings.push(json!({ "code": "kind", "old": old.kind, "new": new.kind }));
    }
    if old.module != new.module {
        warnings.push(json!({ "code": "module", "old": old.module, "new": new.module }));
    }
    if now_ms() - new.added > NEW_FOR_MS {
        warnings.push(json!({ "code": "not_new", "added": format_rfc3339(new.added) }));
    }
    for part in &old.info.parts {
        if !map.contains_key(&part.part) {
            warnings.push(json!({ "code": "no_successor", "part": part.part }));
        }
    }
    let in_use_json: Vec<Json> = in_use.iter().map(|u| use_json(u, None).0).collect();
    let busy = !in_use_json.is_empty();
    let mut v = json!({
        "device": old.id, "with": new.id, "parts": map, "proposed": propose(old, new),
        "uses": list, "in_use": in_use_json, "covered": covered, "missing": missing,
        "warnings": warnings,
    });
    if total > uses.len() {
        v["more"] = json!(total - uses.len());
    }
    Ok((v, busy))
}

/// Where a device is used: the same scan as a replacement's check.
async fn uses(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    visible_device(&core, &p, &id, Right::Configure)?;
    let d = lock(&core.model)
        .devices
        .get(&id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("device"))?;
    let src = sources(&core, &d.home).await?;
    let m = lock(&core.model);
    let (found, total) = uses_of(&src, &m, &Target::of(&d), p.is_admin(), MAX_USES);
    drop(m);
    let list: Vec<Json> = found.iter().map(|u| use_json(u, None).0).collect();
    let mut v = json!({ "device": id, "uses": list });
    if total > found.len() {
        v["more"] = json!(total - found.len());
    }
    Ok(axum::Json(v).into_response())
}

#[derive(Deserialize)]
struct CheckQuery {
    with: String,
    parts: Option<String>,
}

async fn check(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<CheckQuery>,
) -> Result<Response, ApiError> {
    let (old, new) = pair(&core, &p, &id, &q.with)?;
    let map = match &q.parts {
        Some(s) => checked_map(parse_parts(s)?, &old, &new)?,
        None => propose(&old, &new),
    };
    let (v, _) = check_of(&core, &p, &old, &new, &map).await?;
    Ok(axum::Json(v).into_response())
}

// ------------------------------------------------------------------ the swap

/// One side of a replacement as `device_replacement` keeps it: enough to
/// put it back.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Side {
    id: String,
    module: String,
    module_device: String,
    #[serde(default)]
    name: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind_declared_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    added: i64,
    info: proto::Device,
    #[serde(default)]
    parts: BTreeMap<String, PartOverride>,
    #[serde(default)]
    part_map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    /// Its home; left out by a replacement kept before homes: the first.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    home: String,
    /// A device that waited for its hardware (moving.rs), which an undo
    /// puts back to waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting: Option<crate::model::Waiting>,
}

impl Side {
    fn of(d: &DeviceRec) -> Side {
        Side {
            home: d.home.clone(),
            id: d.id.clone(),
            module: d.module.clone(),
            module_device: d.module_device.clone(),
            name: d.name.clone(),
            kind: d.kind.clone(),
            kind_declared_by: d.kind_declared_by.clone(),
            place: d.place.clone(),
            hidden: d.hidden,
            added: d.added,
            info: d.info.clone(),
            parts: d.parts.clone(),
            part_map: d.part_map.clone(),
            icon: d.icon.clone(),
            waiting: d.waiting.as_deref().cloned(),
        }
    }
    fn hardware(&self) -> Hardware {
        Hardware {
            module: self.module.clone(),
            module_device: if self.waiting.is_some() {
                self.info.device.clone()
            } else {
                self.module_device.clone()
            },
            maker: self.info.maker.clone(),
            model: self.info.model.clone(),
            model_id: self.info.model_id.clone(),
        }
    }
}

/// What a replacement keeps: the old device and the new one as they were,
/// and the mapping (old part to the new device's part).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    old: Side,
    new: Side,
    mapping: BTreeMap<String, String>,
}

/// The new device's parts under the ids they get: an old part's id for
/// the ones that take its place, their own (with `_2`, `_3` … when an old
/// part has it) for the others.
fn renames(map: &BTreeMap<String, String>, old: &DeviceRec, new: &DeviceRec) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = map.iter().map(|(o, n)| (n.clone(), o.clone())).collect();
    let mut used: BTreeSet<String> = old.info.parts.iter().map(|p| p.part.clone()).collect();
    for p in &new.info.parts {
        if out.contains_key(&p.part) {
            continue;
        }
        let mut id = p.part.clone();
        let mut n = 2;
        while used.contains(&id) {
            let suffix = format!("_{n}");
            let head: String = p.part.chars().take(MAX_PART_ID - suffix.len()).collect();
            id = format!("{head}{suffix}");
            n += 1;
        }
        used.insert(id.clone());
        out.insert(p.part.clone(), id);
    }
    out
}

/// The old device as the new hardware makes it.
pub(crate) fn replaced(
    old: &DeviceRec,
    new: &DeviceRec,
    map: &BTreeMap<String, String>,
    now: i64,
) -> DeviceRec {
    let names = renames(map, old, new);
    let mut info = new.info.clone();
    for p in &mut info.parts {
        if let Some(n) = names.get(&p.part) {
            p.part = n.clone();
        }
    }
    let part_map: BTreeMap<String, String> = names
        .iter()
        .filter_map(|(np, core)| {
            let module = new.module_part(np);
            (module != core).then(|| (core.clone(), module.to_owned()))
        })
        .collect();
    let mut d = old.clone();
    d.module = new.module.clone();
    d.module_device = new.module_device.clone();
    d.info = info;
    d.part_map = part_map;
    d.last_events = BTreeMap::new();
    // It has its hardware now.
    d.waiting = None;
    // An update of the old hardware is not one of the new.
    d.firmware_run = None;
    // Its people's names for parts stay with the parts that have successors.
    d.parts.retain(|p, _| map.contains_key(p));
    // It keeps its kind, and its parts theirs.
    if new.info.kind.as_ref().is_some_and(|k| *k != old.kind) {
        d.kind_declared_by = Some("person".into());
    }
    for op in map.keys() {
        let was = old.part_kind(op);
        if d.part_kind(op) != was {
            d.parts.entry(op.clone()).or_default().kind = Some(was);
        }
    }
    d.replacements.insert(
        0,
        Replacement {
            at: now,
            before: old.hardware(),
            after: new.hardware(),
        },
    );
    d.replacements.truncate(MAX_REPLACEMENTS);
    d
}

fn write_part_map(home: &Connection, d: &str, map: &BTreeMap<String, String>) -> rusqlite::Result<()> {
    home.execute("DELETE FROM device_part_map WHERE device = ?1", [d])?;
    if !map.is_empty() {
        home.execute(
            "INSERT INTO device_part_map (device, parts) VALUES (?1, ?2)",
            params![d, serde_json::to_string(map).unwrap_or_else(|_| "{}".into())],
        )?;
    }
    Ok(())
}

fn update_device(home: &Connection, d: &Side) -> rusqlite::Result<()> {
    home.execute(
        "UPDATE device SET module = ?1, module_device = ?2, kind = ?3, kind_declared_by = ?4, info = ?5, parts = ?6 WHERE id = ?7",
        params![
            d.module,
            d.module_device,
            d.kind,
            d.kind_declared_by,
            serde_json::to_string(&d.info).unwrap_or_default(),
            serde_json::to_string(&d.parts).unwrap_or_else(|_| "{}".into()),
            d.id
        ],
    )?;
    write_part_map(home, &d.id, &d.part_map)
}

fn insert_device(home: &Connection, d: &Side) -> rusqlite::Result<()> {
    home.execute(
        "INSERT INTO device (id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            d.id,
            d.module,
            d.module_device,
            d.name,
            d.kind,
            d.kind_declared_by,
            d.place,
            d.hidden as i64,
            d.added,
            serde_json::to_string(&d.info).unwrap_or_default(),
            serde_json::to_string(&d.parts).unwrap_or_else(|_| "{}".into())
        ],
    )?;
    write_part_map(home, &d.id, &d.part_map)
}

/// The hardware version of the record of changes (`hardware` in
/// `change.schema.json`).
pub fn snap(home: &Connection, device: &str) -> Option<Json> {
    let (module, mdev): (String, String) = home
        .query_row(
            "SELECT module, module_device FROM device WHERE id = ?1",
            [device],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let parts: Option<Json> = home
        .query_row(
            "SELECT parts FROM device_part_map WHERE device = ?1",
            [device],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let mut v = json!({ "format": crate::changes::FORMAT, "module": module, "module_device": mdev });
    if let Some(p) = parts.filter(|p| p.as_object().is_some_and(|o| !o.is_empty())) {
        v["parts"] = p;
    }
    Some(v)
}

/// Reads every device's part mapping and replacements into the model.
pub fn load(home: &Connection, m: &mut Model) -> rusqlite::Result<()> {
    let mut st = home.prepare("SELECT device, parts FROM device_part_map")?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();
    for (d, parts) in rows {
        if let (Some(rec), Ok(map)) = (m.devices.get_mut(&d), serde_json::from_str(&parts)) {
            rec.part_map = map;
        }
    }
    let mut st = home.prepare(
        "SELECT device, at, doc FROM device_replacement WHERE undone = 0 ORDER BY device, change DESC",
    )?;
    let rows: Vec<(String, i64, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .flatten()
        .collect();
    for (d, at, doc) in rows {
        let (Some(rec), Ok(k)) = (m.devices.get_mut(&d), serde_json::from_str::<Kept>(&doc)) else {
            continue;
        };
        if rec.replacements.len() < MAX_REPLACEMENTS {
            rec.replacements.push(Replacement {
                at,
                before: k.old.hardware(),
                after: k.new.hardware(),
            });
        }
        let key = (k.old.module, k.old.module_device);
        if !m.by_module.contains_key(&key) {
            let t = m.replaced_away.entry(key).or_insert(at);
            *t = (*t).max(at);
        }
    }
    Ok(())
}

/// Readings to show after a swap, by device, the values' new numbers to
/// store, and the values whose last reading `state.db` keeps anew.
#[derive(Default)]
struct Moved {
    shown: Vec<(String, Vec<(ValueKey, ValueState)>)>,
    fresh: Vec<(i64, ValueKey)>,
    dirty: Vec<i64>,
}

/// A reading that says a value has none now.
fn unknown(k: &ValueKey) -> (ValueKey, ValueState) {
    let now = now_ms();
    let st = ValueState {
        data: homesm_base::Data::Null,
        quality: Quality::Unknown,
        at: now,
        since: now,
    };
    (k.clone(), st)
}

/// Moves the live values of `from` to `to`, its parts renamed by `names`,
/// in place of the values `to` had. A value of either that has none now
/// is shown as unknown. A value that `to` had keeps the newest report time
/// and last change it had ([`Model::keep_ahead`]): its history holds the
/// rows of the hardware it had, which may be newer than those of the
/// hardware it takes now, and the walk for its newest stored row starts
/// after them.
fn move_values(m: &mut Model, from: &str, to: &str, names: &BTreeMap<String, String>) -> Moved {
    let moving: Vec<(ValueKey, ValueState)> = m
        .values
        .iter()
        .filter(|(k, _)| k.0 == from)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let had: HashMap<ValueKey, ValueState> = m
        .values
        .iter()
        .filter(|(k, _)| k.0 == to)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    m.values.retain(|k, _| k.0 != from && k.0 != to);
    let mut out = Moved::default();
    let mut to_list = Vec::new();
    let mut kept = BTreeSet::new();
    let from_list = moving.iter().map(|(k, _)| unknown(k)).collect();
    for (k, st) in moving {
        let part = names.get(&k.1).unwrap_or(&k.1).clone();
        let named = (to.to_owned(), part, k.2.clone(), k.3.clone());
        let (key, vid) = m.known_value(&named).unwrap_or_else(|| {
            let new = m.new_value(named);
            out.fresh.push((new.1, new.0.clone()));
            new
        });
        out.dirty.push(vid);
        to_list.push((key.clone(), st.clone()));
        m.keep_ahead(vid, had.get(&key), st.at, &st);
        kept.insert(key.clone());
        m.values.insert(key, st);
    }
    for k in had.keys() {
        if !kept.contains(k) {
            to_list.push(unknown(k));
        }
    }
    out.shown.push((to.to_owned(), to_list));
    out.shown.push((from.to_owned(), from_list));
    out
}

/// Shows what a swap changed: the devices (`removed` gone, the others
/// changed or back) and their readings; and checks the rules again.
fn announce(core: &Arc<Core>, changed: &[&str], removed: Option<&str>, moved: Moved) {
    let Moved { shown, fresh, dirty } = moved;
    lock(&core.dirty).extend(dirty);
    core.db.save_found(Vec::new(), fresh);
    if let Some(r) = removed {
        core.device_removed(r);
    }
    core.devices_changed(changed);
    for (device, list) in shown {
        if Some(device.as_str()) == removed || list.is_empty() {
            continue;
        }
        let (shown, topics) = {
            let m = lock(&core.model);
            let mut shown = Changed::new(&core.bus, &m);
            for (k, st) in &list {
                shown.add(k, st, false);
            }
            let topics = shown.topics(&m);
            (shown, topics)
        };
        shown.send(&core.bus, topics);
    }
    core.recheck_automation();
}

fn hardware_text(h: &Hardware) -> String {
    h.model
        .clone()
        .or_else(|| h.maker.clone())
        .unwrap_or_else(|| h.module_device.clone())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceBody {
    with: String,
    parts: Option<BTreeMap<String, String>>,
}

async fn replace(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ReplaceBody>,
) -> Result<Response, ApiError> {
    let (old, new) = pair(&core, &p, &id, &b.with)?;
    let map = match b.parts {
        Some(parts) => checked_map(parts, &old, &new)?,
        None => propose(&old, &new),
    };
    let (check, busy) = check_of(&core, &p, &old, &new, &map).await?;
    if busy {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "in_use",
            "the new device is in use; change what uses it first",
        ));
    }
    let (carried_over, removal) = swap(&core, Some(p.person.clone()), p.cause(), &old, &new, &map).await?;
    let device = lock(&core.model).devices.get(&old.id).map(DeviceRec::json);
    Ok(axum::Json(json!({
        "device": device, "check": check, "carried_over": carried_over, "removal": removal,
    }))
    .into_response())
}

/// A device just joined is the hardware a waiting one waits for
/// (moving.rs): it takes the waiting device's place, as a replacement by
/// its module, with the parts mapped as proposed.
pub(crate) async fn link_waiting(core: &Arc<Core>, waiting: &str, new: &str) -> Result<(), ApiError> {
    let (old, new) = {
        let m = lock(&core.model);
        let (Some(o), Some(n)) = (m.devices.get(waiting), m.devices.get(new)) else {
            return Err(ApiError::not_found("device"));
        };
        if o.waiting.is_none() || own_module(&n.module) {
            return Err(ApiError::conflict("not a device that waits for this hardware"));
        }
        (o.clone(), n.clone())
    };
    let map = propose(&old, &new);
    let cause = Cause {
        by: CauseBy::Module,
        id: Some(new.module.clone()),
        parent: None,
    };
    swap(core, None, cause, &old, &new, &map).await.map(|_| ())
}

/// One device handed over: the old, the new, the old as the new hardware
/// makes it, its parts' mapping, its calendar's `soon` and `every`.
type Handed = (
    DeviceRec,
    DeviceRec,
    DeviceRec,
    BTreeMap<String, String>,
    Option<u32>,
    u32,
);

/// Calendars handed from one module to another (module-protocol.md,
/// "Calendars handed over"): each old device takes the new module's
/// hardware as a device replaced does, keeping its id, name, room, rights,
/// rules, cards and history, all of them in one transaction of `home.db`
/// with each calendar's `soon` and `every` (`(old, new, soon, every)`). The
/// old module is asked nothing: it is told to forget its entries once they
/// are moved. Answers how many moved.
pub(crate) async fn hand_over(
    core: &Arc<Core>,
    pairs: &[(String, String, Option<u32>, u32)],
) -> Result<usize, ApiError> {
    let now = now_ms();
    let recs: Vec<Handed> = {
        let m = lock(&core.model);
        pairs
            .iter()
            .filter_map(|(o, n, soon, every)| {
                let old = m.devices.get(o)?.clone();
                let new = m.devices.get(n)?.clone();
                let map = propose(&old, &new);
                let rec = replaced(&old, &new, &map, now);
                Some((old, new, rec, map, *soon, *every))
            })
            .collect()
    };
    if recs.is_empty() {
        return Ok(0);
    }
    let rows: Vec<(String, Side, Option<u32>, u32)> = recs
        .iter()
        .map(|(_, new, rec, _, soon, every)| (new.id.clone(), Side::of(rec), *soon, *every))
        .collect();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            for (new_id, after, soon, every) in &rows {
                let r = (|| {
                    tx.execute("DELETE FROM device WHERE id = ?1", [new_id])?;
                    tx.execute("DELETE FROM calendar WHERE device = ?1", [new_id])?;
                    update_device(&tx, after)?;
                    tx.execute(
                        "INSERT INTO calendar (device, soon, every) VALUES (?1, coalesce(?2, ?4), ?3)
                         ON CONFLICT(device) DO UPDATE SET soon = coalesce(?2, soon), every = ?3",
                        params![
                            after.id,
                            soon.map(i64::from),
                            i64::from(*every),
                            i64::from(homesm_ical::calendar::SOON.1)
                        ],
                    )
                })();
                r.map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    for (old, new, rec, map, _, _) in &recs {
        let names = renames(map, old, new);
        let moved = {
            let mut m = lock(&core.model);
            m.devices.remove(&new.id);
            m.by_module
                .remove(&(new.module.clone(), new.module_device.clone()));
            m.by_module
                .remove(&(old.module.clone(), old.module_device.clone()));
            m.by_module
                .insert((new.module.clone(), new.module_device.clone()), old.id.clone());
            m.replaced_away
                .insert((old.module.clone(), old.module_device.clone()), now);
            m.devices.insert(old.id.clone(), rec.clone());
            move_values(&mut m, &new.id, &old.id, &names)
        };
        announce(core, &[&old.id], Some(&new.id), moved);
        let (before, after) = (old.hardware(), new.hardware());
        core.activity(
            "replaced",
            Some(&old.id),
            None,
            None,
            None,
            Some(&json!({ "before": before, "after": after })),
            None,
            Some(&Cause {
                by: CauseBy::Module,
                id: Some(new.module.clone()),
                parent: None,
            }),
            Some(format!(
                "handed over: {} → {}",
                hardware_text(&before),
                hardware_text(&after)
            )),
        );
    }
    Ok(recs.len())
}

/// Whether anything of its home uses a device: a document, a card, a
/// right, a token, a helper, a channel (the check's `in_use`).
pub(crate) async fn in_use(core: &Arc<Core>, d: &DeviceRec) -> Result<bool, ApiError> {
    let src = sources(core, &d.home).await?;
    let m = lock(&core.model);
    Ok(!uses_of(&src, &m, &Target::of(d), true, 1).0.is_empty())
}

/// The swap: in one transaction the old id takes the new hardware, then the
/// model, the screens, the activity and the modules follow. Answers what
/// the modules did (`carried_over`, `removal`).
async fn swap(
    core: &Arc<Core>,
    by: Option<String>,
    cause: Cause,
    old: &DeviceRec,
    new: &DeviceRec,
    map: &BTreeMap<String, String>,
) -> Result<(Json, Json), ApiError> {
    let now = now_ms();
    let rec = replaced(old, new, map, now);
    let kept = Kept {
        old: Side::of(old),
        new: Side::of(new),
        mapping: map.clone(),
    };
    let after = Side::of(&rec);
    let (old_id, new_id) = (old.id.clone(), new.id.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &old_id);
            let doc = serde_json::to_string(&kept).map_err(|e| e.to_string())?;
            let r = (|| {
                tx.execute("DELETE FROM device WHERE id = ?1", [&new_id])?;
                update_device(&tx, &after)
            })();
            r.map_err(|e| e.to_string())?;
            crate::changes::record(&tx, by.as_deref(), "device.replaced", &old_id, before)?;
            let change: i64 = tx
                .query_row("SELECT max(id) FROM change", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let r = (|| {
                tx.execute(
                    "INSERT INTO device_replacement (change, device, at, undone, doc) VALUES (?1, ?2, ?3, 0, ?4)",
                    params![change, old_id, now, doc],
                )?;
                tx.execute(
                    "DELETE FROM device_replacement WHERE device = ?1 AND change NOT IN
                     (SELECT change FROM device_replacement WHERE device = ?1 ORDER BY change DESC LIMIT ?2)",
                    params![old_id, MAX_REPLACEMENTS as i64],
                )
            })();
            r.map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    // The model, as the file now has it.
    let names = renames(map, old, new);
    let moved = {
        let mut m = lock(&core.model);
        m.devices.remove(&new.id);
        m.by_module
            .remove(&(new.module.clone(), new.module_device.clone()));
        m.by_module
            .remove(&(old.module.clone(), old.module_device.clone()));
        m.by_module
            .insert((new.module.clone(), new.module_device.clone()), old.id.clone());
        // Hardware that is not here has nothing to keep away.
        if old.waiting.is_none() {
            m.replaced_away
                .insert((old.module.clone(), old.module_device.clone()), now);
        }
        m.devices.insert(old.id.clone(), rec.clone());
        let r = move_values(&mut m, &new.id, &old.id, &names);
        // Its parts' last events, under their new ids.
        if let Some(d) = m.devices.get_mut(&old.id) {
            d.last_events = new
                .last_events
                .iter()
                .filter_map(|(p, e)| Some((names.get(p)?.clone(), e.clone())))
                .collect();
        }
        r
    };
    announce(core, &[&old.id], Some(&new.id), moved);
    let (before, after) = (old.hardware(), new.hardware());
    core.activity(
        "replaced",
        Some(&old.id),
        None,
        None,
        None,
        Some(&json!({ "before": before, "after": after })),
        None,
        Some(&cause),
        Some(format!(
            "replaced: {} → {}",
            hardware_text(&before),
            hardware_text(&after)
        )),
    );
    Ok(tell_modules(core, old, new, map).await)
}

/// Tells the module of both devices, when it offers it, and asks the old
/// one's module to remove the old hardware. Neither failing stops anything.
async fn tell_modules(
    core: &Arc<Core>,
    old: &DeviceRec,
    new: &DeviceRec,
    map: &BTreeMap<String, String>,
) -> (Json, Json) {
    let state = |s: &str, detail: Option<String>| {
        let mut v = json!({ "state": s });
        if let Some(d) = detail {
            v["detail"] = json!(d);
        }
        v
    };
    // A device that waited has no hardware here: its module knows nothing
    // of it to carry over or remove.
    if old.waiting.is_some() {
        return (state("none", None), state("not_known", None));
    }
    let carried = if old.module == new.module
        && core.host.offers(&old.module, proto::offer::REPLACE)
        && core.host.is_running(&old.module)
    {
        let parts: BTreeMap<&str, &str> = map
            .iter()
            .map(|(o, n)| (old.module_part(o), new.module_part(n)))
            .collect();
        let params = json!({ "old": old.module_device, "new": new.module_device, "parts": parts });
        match core
            .host
            .call(&old.module, method::DEVICE_REPLACED, params, MODULE_MS)
            .await
        {
            Ok(_) => state("done", None),
            // It no longer knows the old one: nothing to carry over.
            Err(e) if e.code == code::UNKNOWN_DEVICE => state("none", None),
            Err(e) => state("failed", Some(e.message)),
        }
    } else {
        state("none", None)
    };
    let removal = if core.host.is_running(&old.module) {
        match core
            .host
            .call(
                &old.module,
                method::DEVICE_REMOVE,
                json!({ "device": old.module_device }),
                MODULE_MS,
            )
            .await
        {
            Ok(_) => state("removed", None),
            Err(e) if e.code == code::UNKNOWN_DEVICE => state("not_known", None),
            Err(e) => state("failed", Some(e.message)),
        }
    } else {
        state("not_running", None)
    };
    (carried, removal)
}

// ------------------------------------------------------------------ undo

/// How a `device.replaced` change is undone.
pub enum UndoPlan {
    /// The replacement it made is taken back.
    Unreplace(i64),
    /// It took a replacement back: the request that makes it again.
    Again { path: String, body: Json },
}

/// A replacement as `device_replacement` keeps it: the device, when, whether
/// it was undone, and what it kept.
struct Row {
    device: String,
    at: i64,
    undone: bool,
    kept: Kept,
}

async fn row_of(core: &Core, change: i64) -> Result<Option<Row>, ApiError> {
    Ok(core
        .db
        .call(move |dbs| {
            let r = dbs.home.query_row(
                "SELECT device, at, undone, doc FROM device_replacement WHERE change = ?1",
                [change],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                    ))
                },
            );
            Ok(r.ok().and_then(|(device, at, undone, doc)| {
                let kept = serde_json::from_str::<Kept>(&doc).ok()?;
                Some(Row {
                    device,
                    at,
                    undone,
                    kept,
                })
            }))
        })
        .await?)
}

/// The undo of the change `change`, which undid the change `undoes`, if any.
pub async fn undo_plan(core: &Core, change: i64, undoes: Option<i64>) -> Result<UndoPlan, ApiError> {
    if let Some(r) = row_of(core, change).await?
        && !r.undone
    {
        return Ok(UndoPlan::Unreplace(change));
    }
    if let Some(u) = undoes
        && let Some(r) = row_of(core, u).await?
    {
        return Ok(UndoPlan::Again {
            path: format!("/devices/{}/replace", r.device),
            body: json!({ "with": r.kept.new.id, "parts": r.kept.mapping }),
        });
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "not_undoable",
        "what this replacement kept is no longer there",
    ))
}

/// A device as one side of a replacement kept it.
fn rec_of(s: &Side) -> DeviceRec {
    DeviceRec {
        id: s.id.clone(),
        home: if s.home.is_empty() {
            crate::model::FIRST_HOME.to_owned()
        } else {
            s.home.clone()
        },
        module: s.module.clone(),
        module_device: s.module_device.clone(),
        name: s.name.clone(),
        kind: s.kind.clone(),
        kind_declared_by: s.kind_declared_by.clone(),
        place: s.place.clone(),
        hidden: s.hidden,
        added: s.added,
        info: s.info.clone(),
        parts: s.parts.clone(),
        last_events: BTreeMap::new(),
        helper: None,
        part_map: s.part_map.clone(),
        replacements: Vec::new(),
        icon: s.icon.clone(),
        firmware_run: None,
        person: None,
        waiting: s.waiting.clone().map(Box::new),
        part_of: None,
    }
}

/// Links the device to its hardware before the replacement `change`, and
/// gives the new device its id, name and room back, with the checks of a
/// change to the device.
pub async fn unreplace(core: &Arc<Core>, p: &Principal, change: i64) -> Result<(), ApiError> {
    let Some(row) = row_of(core, change).await? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "not_undoable",
            "nothing kept to undo",
        ));
    };
    if row.undone {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "changed_since",
            "this replacement was undone already",
        ));
    }
    let Row { device, at, kept, .. } = row;
    visible_device(core, p, &device, Right::Configure)?;
    let (old_was, new_rec) = (rec_of(&kept.old), rec_of(&kept.new));
    let cur = {
        let m = lock(&core.model);
        let cur = m
            .devices
            .get(&device)
            .cloned()
            .ok_or_else(|| ApiError::not_found("device"))?;
        if cur.module != new_rec.module || cur.module_device != new_rec.module_device {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "changed_since",
                "the device was replaced again since",
            ));
        }
        if m.devices.contains_key(&new_rec.id) {
            return Err(ApiError::conflict("a device with the new device's id exists"));
        }
        if let Some(other) = m.device_id_for(&old_was.module, &old_was.module_device) {
            let name = m.devices.get(other).map(|d| d.name.clone()).unwrap_or_default();
            return Err(ApiError::conflict(format!(
                "the old hardware is in the home again, as {name}; remove that device first"
            )));
        }
        cur
    };
    // The old device: its hardware, kind and parts before; its name, room
    // and whether it is hidden as they are now.
    let mut old_rec = cur.clone();
    old_rec.module = old_was.module.clone();
    old_rec.module_device = old_was.module_device.clone();
    old_rec.kind = old_was.kind.clone();
    old_rec.kind_declared_by = old_was.kind_declared_by.clone();
    old_rec.info = old_was.info.clone();
    old_rec.info.availability = proto::Availability::Unknown;
    old_rec.parts = old_was.parts.clone();
    old_rec.part_map = old_was.part_map.clone();
    old_rec.waiting = old_was.waiting.clone();
    old_rec.last_events = BTreeMap::new();
    if let Some(i) = old_rec.replacements.iter().position(|r| r.at == at) {
        old_rec.replacements.remove(i);
    }
    // The new device's parts back under their own ids.
    let back: BTreeMap<String, String> = renames(&kept.mapping, &old_was, &new_rec)
        .into_iter()
        .map(|(n, c)| (c, n))
        .collect();
    let (after, new_side, by, did) = (
        Side::of(&old_rec),
        kept.new.clone(),
        p.person.clone(),
        device.clone(),
    );
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &did);
            let r = (|| {
                update_device(&tx, &after)?;
                insert_device(&tx, &new_side)?;
                tx.execute(
                    "UPDATE device_replacement SET undone = 1 WHERE change = ?1",
                    [change],
                )
            })();
            r.map_err(|e| e.to_string())?;
            crate::changes::record(&tx, Some(&by), "device.replaced", &did, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    let new_id = new_rec.id.clone();
    let moved = {
        let mut m = lock(&core.model);
        m.by_module.insert(
            (new_rec.module.clone(), new_rec.module_device.clone()),
            new_id.clone(),
        );
        m.by_module.insert(
            (old_was.module.clone(), old_was.module_device.clone()),
            device.clone(),
        );
        m.replaced_away
            .remove(&(old_was.module.clone(), old_was.module_device.clone()));
        m.devices.insert(new_id.clone(), new_rec);
        m.devices.insert(device.clone(), old_rec);
        move_values(&mut m, &device, &new_id, &back)
    };
    announce(core, &[&device, &new_id], None, moved);
    let (before, after) = (kept.new.hardware(), kept.old.hardware());
    core.activity(
        "replaced",
        Some(&device),
        None,
        None,
        None,
        Some(&json!({ "before": before, "after": after })),
        None,
        Some(&p.cause()),
        Some(format!(
            "its replacement undone: {} → {}",
            hardware_text(&before),
            hardware_text(&after)
        )),
    );
    Ok(())
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/devices/{id}/uses", get(uses))
        .route("/devices/{id}/replace/check", get(check))
        .route("/devices/{id}/replace", post(replace))
}

#[cfg(test)]
mod tests;
