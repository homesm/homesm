//! Homes of one installation (docs/contracts/api.md, "Homes of this
//! installation"; architecture.md, A3): an installation holds one home or
//! several, each a place of type `home` at the top of the places tree with
//! its own devices, documents, screens and history. Every installation is a
//! shared household: a person's rights are for the whole installation, and
//! they may open a home where their rights give them anything.
//!
//! Here: which home a request is for (plain paths, or
//! `/api/v1/homes/{p_…}/api/<path>`, rewritten before routing), the homes a
//! person may open, `/installation` with adding, renaming and removing
//! homes, and the home a new device goes to (pairing windows and set-up
//! conversations held by a home).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use homesm_base::time::MINUTE;
use homesm_base::tz::TimeZone;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Peer, Principal, R, St, check_name, created, no_content, ok};
use crate::chat::gone::Kept;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{FIRST_HOME, HomeTime, Model, Place, Right, Rights};

/// Homes one installation holds at most.
pub const MAX_HOMES: usize = 50;
/// Pairing windows and set-up conversations that add devices to a home,
/// open at once.
pub const MAX_WINDOWS: usize = 64;
/// Devices made by the core itself for a home (a helper, a list, a device
/// shown from a linked home), waiting for their module's inventory.
const MAX_HINTS: usize = 64;
/// How long a set-up conversation adds its devices to its home after its
/// last step.
pub const FLOW_MS: i64 = 10 * MINUTE;

/// The home a request is for when its path names one
/// (`/api/v1/homes/{id}/api/<path>`): a request extension set before
/// routing by [`route_home`].
#[derive(Debug, Clone)]
pub struct InHome(pub String);

/// Whether `id` can be a home's id in a path.
pub(crate) fn home_id_ok(id: &str) -> bool {
    id.len() <= 64
        && id.strip_prefix("p_").is_some_and(|r| {
            !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

/// Before routing: `/api/v1/homes/{p_…}/api/<path>` becomes `/api/v1/<path>`
/// and `/api/v1/homes/{p_…}/events` becomes `/ws/v1/events`, for that home
/// ([`InHome`]). A link's id (`l_…`) stays for Multihome's proxy.
pub async fn route_home(mut req: Request, next: Next) -> Response {
    if let Some(rest) = req.uri().path().strip_prefix("/api/v1/homes/") {
        let (id, after) = rest.split_once('/').unwrap_or((rest, ""));
        if home_id_ok(id) {
            let target = match after.strip_prefix("api/") {
                Some(p) if !p.is_empty() => Some(format!("/api/v1/{p}")),
                _ => (after == "events").then(|| "/ws/v1/events".to_owned()),
            };
            if let Some(t) = target {
                let q = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
                let id = id.to_owned();
                if let Ok(uri) = format!("{t}{q}").parse() {
                    *req.uri_mut() = uri;
                    req.extensions_mut().insert(InHome(id));
                }
            }
        }
    }
    next.run(req).await
}

/// Whether rights give anything in `home`, in a household: its whole, a
/// place in it, a device in it.
pub fn may_open_with(m: &Model, rights: &Rights, home: &str) -> bool {
    if !m.is_home(home) {
        return false;
    }
    if rights.home >= Right::See {
        return true;
    }
    rights
        .places
        .iter()
        .any(|(p, r)| *r >= Right::See && m.place_home(p) == Some(home))
        || rights
            .devices
            .iter()
            .any(|(d, r)| *r >= Right::See && m.device_home(d) == Some(home))
}

/// Whether `person` (asking with `rights`) may open `home`: in a household
/// where their rights give them anything; in a building where their
/// membership or their installation right does (building.rs).
pub fn may_open(m: &Model, person: &str, rights: &Rights, home: &str) -> bool {
    if !m.building.on {
        return may_open_with(m, rights, home);
    }
    m.is_home(home)
        && m.people
            .get(person)
            .and_then(|x| crate::building::rights_in(m, x, home))
            .is_some_and(|r| r.widest() >= Right::See)
}

/// The homes a person may open, the first home first.
pub fn homes_for(m: &Model, person: &str, rights: &Rights) -> Vec<String> {
    m.homes()
        .into_iter()
        .filter(|h| may_open(m, person, rights, &h.id))
        .map(|h| h.id.clone())
        .collect()
}

/// The home plain paths answer for a signed-in browser: the first home the
/// person may open, else the first home.
pub fn own_home(m: &Model, person: &str, rights: &Rights) -> String {
    homes_for(m, person, rights)
        .into_iter()
        .next()
        .unwrap_or_else(|| FIRST_HOME.to_owned())
}

/// A request in the home its path names: a signed-in browser of a person
/// who may open it, or a token made in it. Any other home is `404`. In a
/// building the request's rights become the person's there.
pub fn enter(
    core: &Core,
    p: &mut Principal,
    named: Option<&InHome>,
    peer: Option<std::net::IpAddr>,
) -> Result<(), ApiError> {
    let Some(InHome(home)) = named else { return Ok(()) };
    if p.home == *home {
        return Ok(());
    }
    let m = lock(&core.model);
    if !p.is_person() || !may_open(&m, &p.person, &p.rights, home) {
        return Err(ApiError::not_found("home"));
    }
    // In a building, the person's membership there and its hours, in that
    // home's time zone; a household's hours were judged in it already
    // (api.rs, `principal_in`).
    if m.building.on {
        let person = m.people.get(&p.person).ok_or_else(ApiError::unauthorized)?;
        let r = crate::building::rights_in(&m, person, home).ok_or_else(|| ApiError::not_found("home"))?;
        if let Some(why) = crate::access::refusal(&r, m.tz_of(home), peer, homesm_base::time::now_ms()) {
            return Err(ApiError::refused(why));
        }
        p.read_all = r.is_admin();
        p.rights = r;
    }
    p.home = home.clone();
    Ok(())
}

// ------------------------------------------------------------------ the home of a new device

/// A pairing window, or a set-up conversation, that adds devices to a home.
#[derive(Debug, Clone)]
struct Window {
    module: String,
    network: Option<String>,
    /// For a set-up conversation: its id.
    flow: Option<String>,
    home: String,
    until: i64,
    /// For a set-up conversation a flat's people started in a building: it
    /// proves that they hold what it adds (module-protocol.md, "Who holds
    /// the device").
    held: bool,
}

/// Which home new devices go to.
#[derive(Debug, Default)]
pub struct Adding {
    windows: Vec<Window>,
    /// (module, module's device id) → home, for devices the core makes.
    hints: HashMap<(String, String), String>,
}

impl Adding {
    /// A pairing window opened for `home` on a module's network until
    /// `until`. Refused with the time the open one ends while another home
    /// holds a window on the same network.
    pub fn pairing(
        &mut self,
        module: &str,
        network: Option<&str>,
        home: &str,
        until: i64,
        now: i64,
    ) -> Result<(), i64> {
        self.windows.retain(|w| w.until > now);
        let same = |w: &Window| {
            w.flow.is_none()
                && w.module == module
                && (w.network.is_none() || network.is_none() || w.network.as_deref() == network)
        };
        if let Some(w) = self.windows.iter().find(|w| same(w) && w.home != home) {
            return Err(w.until);
        }
        self.windows.retain(|w| !same(w));
        self.push(Window {
            module: module.into(),
            network: network.map(Into::into),
            flow: None,
            home: home.into(),
            until,
            held: false,
        });
        Ok(())
    }

    /// A set-up conversation of a module started, or answered, in `home`;
    /// `held` when a flat's people started it (`None` keeps what it was).
    pub fn flow(&mut self, module: &str, flow: &str, home: &str, now: i64, held: Option<bool>) {
        let was = self
            .windows
            .iter()
            .any(|w| w.flow.as_deref() == Some(flow) && w.held);
        self.windows
            .retain(|w| w.until > now && w.flow.as_deref() != Some(flow));
        self.push(Window {
            module: module.into(),
            network: None,
            flow: Some(flow.into()),
            home: home.into(),
            until: now + FLOW_MS,
            held: held.unwrap_or(was),
        });
    }

    /// Whether a conversation that is open in `home` was started there by
    /// its people, proving that they hold what it adds.
    pub fn held(&self, flow: &str, home: &str, now: i64) -> bool {
        self.windows
            .iter()
            .any(|w| w.flow.as_deref() == Some(flow) && w.home == home && w.held && w.until > now)
    }

    /// The home a conversation was started in, while it is open.
    pub fn flow_home(&self, flow: &str) -> Option<String> {
        self.windows
            .iter()
            .find(|w| w.flow.as_deref() == Some(flow))
            .map(|w| w.home.clone())
    }

    fn push(&mut self, w: Window) {
        if self.windows.len() >= MAX_WINDOWS {
            self.windows.remove(0);
        }
        self.windows.push(w);
    }

    /// A device the core makes itself goes to `home` when its module lists it.
    pub fn hint(&mut self, module: &str, module_device: &str, home: &str) {
        if self.hints.len() >= MAX_HINTS {
            self.hints.clear();
        }
        self.hints
            .insert((module.into(), module_device.into()), home.into());
    }

    /// The home of a new device of `module`: the one the core made it for,
    /// else the home of an open pairing window on its network, else of the
    /// newest open conversation of its module; none, and it is the first
    /// home's.
    pub fn home_for(
        &mut self,
        module: &str,
        module_device: &str,
        network: Option<&str>,
        now: i64,
    ) -> Option<String> {
        if let Some(h) = self.hints.remove(&(module.to_owned(), module_device.to_owned())) {
            return Some(h);
        }
        let open: Vec<&Window> = self
            .windows
            .iter()
            .filter(|w| w.until > now && w.module == module)
            .collect();
        open.iter()
            .find(|w| w.flow.is_none() && network.is_some() && w.network.as_deref() == network)
            .or_else(|| open.iter().find(|w| w.flow.is_none()))
            .or_else(|| open.iter().rev().find(|w| w.flow.is_some()))
            .map(|w| w.home.clone())
    }

    /// A removed home holds nothing open.
    fn forget(&mut self, home: &str) {
        self.windows.retain(|w| w.home != home);
        self.hints.retain(|_, h| h != home);
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/installation", get(installation).patch(installation_patch))
        .route("/installation/homes", post(home_add))
        .route(
            "/installation/homes/{id}",
            axum::routing::patch(home_change).delete(home_remove),
        )
}

/// A home as `/installation` lists it (`InstallationHome`); in a building
/// with its kind, members and pause, and whether the asker opens it.
fn home_json(core: &Core, p: &Principal, home: &str) -> Json {
    // The engine before the model (automation.rs, "Lock order").
    let documents = crate::automation::count(core, Some(home));
    let m = lock(&core.model);
    let devices = m.devices.values().filter(|d| d.home == home).count();
    let mut v = json!({
        "id": home, "name": m.home_name(home), "first": home == FIRST_HOME,
        "devices": devices, "documents": documents,
    });
    if m.building.on {
        let open = may_open(&m, &p.person, &p.rights, home);
        crate::building::home_fields(&m, home, open, &mut v);
    }
    if m.homes().len() > 1 {
        time_fields(&m, p, home, &mut v);
    }
    v
}

fn installation_json(core: &Core, p: &Principal) -> Json {
    let (ids, name, building) = {
        let m = lock(&core.model);
        // The building's administrators see every home; anyone else those
        // they may open.
        let ids = if m.building.on && p.installation >= Right::See {
            m.homes().iter().map(|h| h.id.clone()).collect()
        } else {
            homes_for(&m, &p.person, &p.rights)
        };
        (ids, m.meta.name.clone(), m.building.on)
    };
    let homes: Vec<Json> = ids.iter().map(|h| home_json(core, p, h)).collect();
    let mut v = json!({
        "name": name, "use": if building { "building" } else { "household" }, "homes": homes,
        "limits": { "homes": MAX_HOMES },
    });
    if building {
        v["limits"]["members"] = json!(crate::building::MAX_MEMBERS);
        v["limits"]["people"] = json!(crate::building::MAX_PEOPLE);
        v["limits"]["devices"] = json!(crate::building::MAX_DEVICES);
        v["limits"]["values"] = json!(crate::building::MAX_VALUES);
        v["limits"]["connections"] = json!(crate::ws::MAX_BUILDING_CONNECTIONS);
        if p.installation > Right::None {
            v["installation"] = json!(p.installation);
        }
    }
    v
}

async fn installation(State(core): St, Auth(p): Auth) -> R {
    ok(installation_json(&core, &p))
}

async fn installation_patch(
    State(core): St,
    Peer(peer): Peer,
    Auth(p): Auth,
    Body(b): Body<crate::building::UseChange>,
) -> R {
    crate::building::use_patch(&core, &p, b).await?;
    // The asker's own rights follow the change.
    let now = crate::api::still(&core, &p.token, peer, None)?;
    ok(installation_json(&core, &now))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeNew {
    name: String,
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeChange {
    name: Option<String>,
    kind: Option<String>,
    paused: Option<bool>,
    limits: Option<LimitsChange>,
    /// Given: the home's own time zone, or null for the installation's.
    #[serde(default, deserialize_with = "present")]
    time_zone: Option<Json>,
    /// Given: the home's own location, or null for the installation's.
    #[serde(default, deserialize_with = "present")]
    location: Option<Json>,
}

/// A field that is present, null included.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsChange {
    devices: Option<usize>,
    values: Option<usize>,
}

/// Whether another home than `except` has this name, letter case aside.
fn name_taken(m: &Model, name: &str, except: Option<&str>) -> bool {
    let lower = name.to_lowercase();
    m.homes()
        .iter()
        .any(|h| Some(h.id.as_str()) != except && m.home_name(&h.id).to_lowercase() == lower)
}

/// A home's kind as asked: only in a building.
fn kind_of(core: &Core, kind: Option<&str>) -> Result<Option<crate::building::Kind>, ApiError> {
    let Some(k) = kind else { return Ok(None) };
    if !lock(&core.model).building.on {
        return Err(ApiError::invalid("/kind", "a home has a kind only in a building"));
    }
    crate::building::Kind::parse(k)
        .map(Some)
        .ok_or_else(|| ApiError::invalid("/kind", "residence or common"))
}

async fn home_add(State(core): St, Auth(p): Auth, Body(b): Body<HomeNew>) -> R {
    p.need_installation(Right::Administer)?;
    let name = check_name("/name", &b.name)?;
    let building = lock(&core.model).building.on;
    let kind = kind_of(&core, b.kind.as_deref())?.unwrap_or(crate::building::Kind::Residence);
    let place = {
        let m = lock(&core.model);
        let homes = m.homes();
        if homes.len() >= MAX_HOMES {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!("at most {MAX_HOMES} homes in an installation"),
            ));
        }
        if name_taken(&m, &name, None) {
            return Err(ApiError::conflict("another home has this name"));
        }
        let base = format!("p_{}", homesm_base::ids::slug(&name, 40));
        let base = if base == "p_" { "p_home".to_owned() } else { base };
        let mut id = base.clone();
        let mut n = 2;
        while m.places.contains_key(&id) {
            id = format!("{base}_{n}");
            n += 1;
        }
        let order = homes.iter().map(|h| h.order).max().unwrap_or(0) + 1;
        Place {
            id: id.clone(),
            name,
            kind: "home".into(),
            parent: None,
            order,
            icon: None,
            home: id,
        }
    };
    let (pl, by) = (place.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord, icon) VALUES (?1, ?2, 'home', NULL, ?3, NULL)",
                    params![pl.id, pl.name, pl.order],
                )
                .map_err(|e| e.to_string())?;
            if building {
                crate::building::home_added(dbs, &pl.id, kind)?;
            }
            crate::db::record_change(&dbs.home, Some(&by), "home.added", Some(&pl.id), None, Some(&pl.name))
        })
        .await?;
    let id = place.id.clone();
    {
        let mut m = lock(&core.model);
        m.places.insert(id.clone(), place.clone());
        if building {
            m.building
                .homes
                .insert(id.clone(), crate::building::HomeInfo { kind, paused: None });
        }
    }
    // Its Energy device, from the first answer on (energy/device.rs).
    crate::energy::device::ensure(&core);
    core.bus
        .send(Topic::Places { home: id.clone() }, json!([place.json()]));
    // In a building every home has groups of its own, the ready-made ones first.
    if building {
        crate::groups::settle(&core).await?;
    }
    core.access_changed();
    created(home_json(&core, &p, &id))
}

async fn home_change(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<HomeChange>) -> R {
    if !lock(&core.model).is_home(&id) {
        return Err(ApiError::not_found("home"));
    }
    if b.name.is_none()
        && b.kind.is_none()
        && b.paused.is_none()
        && b.limits.is_none()
        && b.time_zone.is_none()
        && b.location.is_none()
    {
        return Err(ApiError::invalid(
            "",
            "a name, a kind, paused, limits, a time zone or a location",
        ));
    }
    // The home's own time zone and location, checked before anything is changed.
    let time = if b.time_zone.is_some() || b.location.is_some() {
        Some(time_asked(
            &lock(&core.model),
            &p,
            &id,
            b.time_zone.as_ref(),
            b.location.as_ref(),
        )?)
    } else {
        None
    };
    if b.limits.is_some() && !lock(&core.model).building.on {
        return Err(ApiError::invalid(
            "/limits",
            "a home has limits of its own only in a building",
        ));
    }
    let kind = kind_of(&core, b.kind.as_deref())?;
    if b.paused.is_some() && !lock(&core.model).building.on {
        return Err(ApiError::invalid(
            "/paused",
            "a home's rules are paused only in a building",
        ));
    }
    if b.name.is_some() || kind.is_some() || b.limits.is_some() {
        p.need_installation(Right::Administer)?;
    }
    if let Some(l) = &b.limits {
        crate::building::set_limits(&core, &id, l.devices, l.values).await?;
    }
    if let Some(k) = kind {
        crate::building::set_kind(&core, &id, k).await?;
    }
    if let Some(paused) = b.paused {
        crate::building::set_paused(&core, &p, &id, paused).await?;
    }
    if let Some(n) = &b.name {
        rename(&core, &p, &id, n).await?;
    }
    if let Some(t) = time {
        set_time(&core, &p, &id, t).await?;
    }
    ok(home_json(&core, &p, &id))
}

// ------------------------------------------------------------------ a home's time zone and location

/// Whether the asker may set a home's own time zone and location (api.md,
/// "A home's time zone and location"): in a household a person with
/// `configure` for the home; in a building the building's administrators
/// with `configure`, never a flat's own people, since a flat lies where its
/// building does.
pub fn may_set_time(m: &Model, p: &Principal, home: &str) -> bool {
    if m.building.on {
        p.installation >= Right::Configure
    } else {
        m.is_home(home) && m.right_for_place(&p.rights, home) >= Right::Configure
    }
}

/// What a change asks of a home's own time zone and location: each given
/// one replaces the home's (null: the installation's again).
struct TimeAsked {
    tz: Option<Option<TimeZone>>,
    location: Option<Option<(f64, f64)>>,
}

fn time_asked(
    m: &Model,
    p: &Principal,
    home: &str,
    tz: Option<&Json>,
    location: Option<&Json>,
) -> Result<TimeAsked, ApiError> {
    if !may_set_time(m, p, home) {
        if m.building.on {
            return Err(crate::building::installation_only());
        }
        if !may_open(m, &p.person, &p.rights, home) {
            return Err(ApiError::not_found("home"));
        }
        return Err(ApiError::forbidden(
            "you may not change this home's time zone and location",
        ));
    }
    let field = if tz.is_some() { "/time_zone" } else { "/location" };
    if home == FIRST_HOME {
        return Err(ApiError::invalid(
            field,
            "the first home's time zone and location are the installation's: they are changed in the home's settings",
        ));
    }
    let tz = match tz {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::String(z)) => {
            Some(Some(TimeZone::named(z).ok_or_else(|| {
                ApiError::invalid("/time_zone", "unknown time zone")
            })?))
        }
        Some(_) => return Err(ApiError::invalid("/time_zone", "an IANA name or null")),
    };
    let location = match location {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::Object(o)) => {
            if let Some(k) = o.keys().find(|k| *k != "latitude" && *k != "longitude") {
                return Err(ApiError::invalid(
                    format!("/location/{k}"),
                    "latitude and longitude only",
                ));
            }
            let lat = o.get("latitude").and_then(Json::as_f64);
            let lon = o.get("longitude").and_then(Json::as_f64);
            match (lat, lon) {
                (Some(a), _) if !(-90.0..=90.0).contains(&a) => {
                    return Err(ApiError::invalid("/location/latitude", "between -90 and 90"));
                }
                (_, Some(b)) if !(-180.0..=180.0).contains(&b) => {
                    return Err(ApiError::invalid("/location/longitude", "between -180 and 180"));
                }
                (Some(a), Some(b)) => Some(Some((a, b))),
                (None, _) => return Err(ApiError::invalid("/location/latitude", "a number is needed")),
                (_, None) => return Err(ApiError::invalid("/location/longitude", "a number is needed")),
            }
        }
        Some(_) => return Err(ApiError::invalid("/location", "latitude and longitude, or null")),
    };
    Ok(TimeAsked { tz, location })
}

/// Sets a home's own time zone and location: a row only while it has one,
/// in the record of changes, and at once in the home's engine and timers,
/// no other home's.
async fn set_time(core: &Arc<Core>, p: &Principal, home: &str, asked: TimeAsked) -> Result<(), ApiError> {
    let before = lock(&core.model).home_time.get(home).cloned().unwrap_or_default();
    let mut next = before.clone();
    if let Some(z) = asked.tz {
        next.tz = z;
    }
    if let Some(l) = asked.location {
        next.location = l;
    }
    if next == before {
        return Ok(());
    }
    let zones_before = crate::energy::days::zones(&lock(&core.model));
    let (h, by) = (home.to_owned(), p.person.clone());
    let zone = next.tz.as_ref().map(|z| z.name.clone());
    let place = next.location.map(|(a, b)| format!("{a},{b}"));
    let empty = next.is_empty();
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "home", &h);
            if empty {
                dbs.home
                    .execute("DELETE FROM home_time WHERE home = ?1", params![h])
                    .map_err(|e| e.to_string())?;
            } else {
                dbs.home
                    .execute(
                        "INSERT OR REPLACE INTO home_time (home, time_zone, location) VALUES (?1, ?2, ?3)",
                        params![h, zone, place],
                    )
                    .map_err(|e| e.to_string())?;
            }
            crate::changes::record(&dbs.home, Some(&by), "home.changed", &h, before)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        if empty {
            m.home_time.remove(home);
        } else {
            m.home_time.insert(home.to_owned(), next);
        }
    }
    // Its energy days of another time zone are made again (energy/days.rs).
    crate::energy::days::zones_changed(core, zones_before).await;
    core.time_changed(&[home.to_owned()]);
    Ok(())
}

/// A home's own time zone and location as `InstallationHome` holds them,
/// with more than one home: the time zone for everyone who sees the home,
/// the location for those who may set it.
fn time_fields(m: &Model, p: &Principal, home: &str, v: &mut Json) {
    let own = m.home_time.get(home);
    let loc = |(a, b): (f64, f64)| json!({ "latitude": a, "longitude": b });
    v["time_zone"] = own
        .and_then(|o| o.tz.as_ref())
        .map_or(Json::Null, |z| json!(z.name));
    let zone = match own.and_then(|o| o.tz.as_ref()) {
        Some(z) => z.name.clone(),
        None => m.meta.time_zone.clone(),
    };
    let mut effective = json!({ "time_zone": zone });
    if may_set_time(m, p, home) {
        v["location"] = own.and_then(|o| o.location).map_or(Json::Null, loc);
        if let Some(l) = m.location_of(home) {
            effective["location"] = loc(l);
        }
    }
    v["effective"] = effective;
}

/// The homes' own time zones and locations from `home.db`: a home other than
/// the first that still exists; a zone this machine does not know is the
/// installation's.
pub fn load_time(home: &rusqlite::Connection, m: &Model) -> Result<BTreeMap<String, HomeTime>, String> {
    let mut st = home
        .prepare("SELECT home, time_zone, location FROM home_time")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for (h, z, l) in rows.flatten() {
        if h == FIRST_HOME || !m.is_home(&h) {
            continue;
        }
        let t = HomeTime {
            tz: z.as_deref().and_then(|z| {
                let tz = TimeZone::named(z);
                if tz.is_none() {
                    tracing::warn!("{h}: the time zone {z} is unknown here; the installation's is used");
                }
                tz
            }),
            location: l.as_deref().and_then(crate::model::parse_location),
        };
        if !t.is_empty() {
            out.insert(h, t);
        }
    }
    Ok(out)
}

async fn rename(core: &Arc<Core>, p: &Principal, id: &str, name: &str) -> Result<(), ApiError> {
    let name = check_name("/name", name)?;
    if name_taken(&lock(&core.model), &name, Some(id)) {
        return Err(ApiError::conflict("another home has this name"));
    }
    let first = id == FIRST_HOME;
    let (id2, name2, by) = (id.to_owned(), name.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "place", &id2);
            dbs.home
                .execute("UPDATE place SET name = ?1 WHERE id = ?2", params![name2, id2])
                .map_err(|e| e.to_string())?;
            if first {
                dbs.home
                    .execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES ('name', ?1)",
                        params![name2],
                    )
                    .map_err(|e| e.to_string())?;
            }
            crate::changes::record(&dbs.home, Some(&by), "place.changed", &id2, before)
        })
        .await?;
    let place = {
        let mut m = lock(&core.model);
        if first {
            m.meta.name = name.clone();
        }
        let Some(pl) = m.places.get_mut(id) else {
            return Err(ApiError::not_found("home"));
        };
        pl.name = name;
        pl.clone()
    };
    core.bus
        .send(Topic::Places { home: id.to_owned() }, json!([place.json()]));
    core.bus.send(Topic::System, Json::Null);
    Ok(())
}

async fn home_remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_installation(Right::Administer)?;
    {
        let m = lock(&core.model);
        if !m.is_home(&id) {
            return Err(ApiError::not_found("home"));
        }
        if id == FIRST_HOME {
            return Err(ApiError::conflict("the first home is never removed"));
        }
        if m.building.on && m.building.occupied(&id) {
            return Err(crate::building::not_vacant());
        }
        // The home's Energy device is the core's own and goes with it.
        if m.devices
            .values()
            .any(|d| d.home == id && d.module != crate::energy::device::MODULE)
        {
            return Err(ApiError::conflict(
                "this home holds devices: move them to another home or remove them first",
            ));
        }
    }
    // Its chat is never gone without its 7 days: refused until
    // the home's chat is erased, as moving it away is. This answers at once;
    // what holds is the refusal in the removal's own step (A68).
    let (h, c2) = (id.clone(), core.clone());
    if core
        .db
        .call(move |dbs| crate::chat::settings::keeps_file(&c2, dbs, &h))
        .await?
    {
        return Err(crate::chat::gone::keeps_chat());
    }
    remove_empty(&core, &p.person, &id, Kept::Refused).await?;
    no_content()
}

/// Removes a home that holds no devices: its places, documents, screens,
/// record of changes, what a building keeps of it, and the tokens made in
/// it. After the checks of `DELETE /installation/homes/{id}`, and at the
/// end of moving a home away (moving.rs). `chat` says what becomes of a
/// chat file it keeps: [`Kept::Refused`] for `DELETE`, refused `409
/// conflict` before anything goes, in the step that would take it, so that
/// chat turned on since the check never goes without its 7 days;
/// [`Kept::Taken`] at the end of a move away, its chat taken after its
/// documents. Either way the home is marked as being removed from that chat
/// step to the end of this, on every path, so that its chat is not turned
/// on meanwhile.
pub(crate) async fn remove_empty(core: &Arc<Core>, by: &str, id: &str, chat: Kept) -> Result<(), ApiError> {
    let id = id.to_owned();
    let places: Vec<String> = {
        let m = lock(&core.model);
        // Inner places first, so that no parent goes before its children.
        let mut list: Vec<(usize, String)> = m
            .places
            .values()
            .filter(|x| x.home == id)
            .map(|x| (m.place_chain(&x.id).len(), x.id.clone()))
            .collect();
        list.sort_by_key(|x| std::cmp::Reverse(x.0));
        list.into_iter().map(|(_, x)| x).collect()
    };
    // From its chat step to its end the home is marked as being removed,
    // for `DELETE` and at the end of a move away alike, and chat is not
    // turned on there meanwhile: the mark is taken just before
    // the chat step and held to the end of this, going on every path, an
    // error's and a request given up included.
    let mut _removing = None;
    // A home that keeps chat is refused first, while nothing of it has gone;
    // one that keeps none has its chat's settings go at once.
    if chat == Kept::Refused {
        _removing = Some(crate::chat::gone::Removing::mark(core, &id));
        crate::chat::gone::home(core, &id, Kept::Refused).await?;
    }
    crate::automation::remove_home(core, &id).await?;
    // At the end of a move away its chat, if it kept any (turned on again
    // while the move ran), goes whole after its documents, which might write
    // in it: no folder is left for a home made later under the same id.
    if chat == Kept::Taken {
        _removing = Some(crate::chat::gone::Removing::mark(core, &id));
        crate::chat::gone::home(core, &id, Kept::Taken).await?;
    }
    let (id2, by) = (id.clone(), by.to_owned());
    let name = lock(&core.model).home_name(&id);
    let gone_tokens: Vec<String> = lock(&core.tokens)
        .values()
        .filter(|t| t.home.as_deref() == Some(id.as_str()))
        .map(|t| t.hash.clone())
        .collect();
    let one_left = lock(&core.model).homes().len() <= 2;
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            for pl in &places {
                tx.execute("DELETE FROM place WHERE id = ?1", params![pl])
                    .map_err(|e| e.to_string())?;
            }
            tx.execute("DELETE FROM screen WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM screen_group WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM panel WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM token WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            // Its changes' versions with them: a change's id is used again
            // once the newest rows are gone, and a version left behind would
            // refuse the next change that takes it.
            tx.execute(
                "DELETE FROM change_version WHERE change IN (SELECT id FROM change WHERE home = ?1)",
                params![id2],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM change WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM home_time WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM quiet_hours WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::energy::tariffs::write(&tx, &id2, None)?;
            tx.execute("DELETE FROM energy_budget WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM energy_bill WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM energy_fix WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM energy_budget_alert WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM energy_digest WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::energy::power_down::forget(&tx, &id2)?;
            crate::energy::switch::write(&tx, &id2, false, 0)?;
            tx.execute("DELETE FROM zones WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM adaptive_lighting WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM room_lighting WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM home_mode WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM hunch_answer WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::energy::forecast::forget_home(&tx, &id2)?;
            crate::energy::hunt::forget(&tx, &id2)?;
            crate::networks::forget_home(&tx, &id2, one_left)?;
            crate::building::moves::forget_rows(&tx, Some(&id2))?;
            crate::db::record_change(&tx, Some(&by), "home.removed", Some(&id2), Some(&name), None)?;
            tx.commit().map_err(|e| e.to_string())?;
            // The record of its modes and the periods its weekly line and
            // monthly letter were last sent for (state.db).
            crate::presence::modes::remove_home(dbs, &id2)?;
            dbs.state
                .execute("DELETE FROM energy_digest_sent WHERE home = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            // Its energy days' documents, profiles and mark (stats.db), so
            // that a home made or restored later under its id starts clean.
            crate::energy::days::delete_home(&dbs.stats, &id2).map(|_| ())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.places.retain(|_, x| x.home != id);
        m.building.homes.remove(&id);
        m.building.invitations.retain(|_, i| i.home != id);
        m.panel_people.retain(|(h, _)| *h != id);
        m.building.set_aside.retain(|(h, _, _), _| *h != id);
        m.building.move_outs.remove(&id);
        m.groups.home_removed(&id);
        m.menus.home_removed(&id);
        m.home_time.remove(&id);
        m.quiet.remove(&id);
        m.tariffs.set(&id, None);
        m.main_fuses.remove(&id);
        m.whereabouts.remove_home(&id);
        m.adaptive.remove(&id);
        m.room_lighting.remove_home(&id);
        m.hunches.remove(&id);
        m.hunt.remove(&id);
        m.power_down.remove(&id);
        m.energy.set(&id, false, 0);
        crate::networks::forget_home_in(&mut m, &id, one_left);
        let places = std::mem::take(&mut m.places);
        m.radio_places.retain(|_, pl| places.contains_key(pl));
        m.places = places;
    }
    {
        let mut t = lock(&core.tokens);
        for h in gone_tokens {
            t.remove(&h);
        }
    }
    lock(&core.adding).forget(&id);
    crate::networks::forget_claims(core, &id);
    // Its Energy device and alerts, once it is no home the core makes one for.
    crate::energy::alerts::home_removed(core, &id).await?;
    // The energy tasks follow, as when energy is turned off (energy/switch.rs).
    crate::energy::switch::removed(core, &id).await;
    core.bus.send(
        Topic::Places { home: id.clone() },
        json!([{ "id": id, "removed": true }]),
    );
    core.access_changed();
    Ok(())
}

#[cfg(test)]
mod api_tests;

#[cfg(test)]
mod time_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_window_is_one_homes_at_a_time() {
        let mut a = Adding::default();
        assert!(a.pairing("zigbee", Some("n1"), "p_home", 1_000, 0).is_ok());
        assert_eq!(a.pairing("zigbee", Some("n1"), "p_flat", 2_000, 10), Err(1_000));
        // The same home opens it again; another network is free.
        assert!(a.pairing("zigbee", Some("n1"), "p_home", 3_000, 10).is_ok());
        assert!(a.pairing("zigbee", Some("n2"), "p_flat", 3_000, 10).is_ok());
        assert_eq!(
            a.home_for("zigbee", "0x01", Some("n2"), 20).as_deref(),
            Some("p_flat")
        );
        assert_eq!(
            a.home_for("zigbee", "0x02", Some("n1"), 20).as_deref(),
            Some("p_home")
        );
        // An ended window holds nothing.
        assert!(a.pairing("zigbee", Some("n1"), "p_flat", 9_000, 3_001).is_ok());
        assert_eq!(a.home_for("wled", "w1", None, 20), None);
    }

    #[test]
    fn conversations_and_hints() {
        let mut a = Adding::default();
        a.flow("wled", "f1", "p_flat", 0, None);
        assert_eq!(a.home_for("wled", "w1", None, 1).as_deref(), Some("p_flat"));
        assert_eq!(a.flow_home("f1").as_deref(), Some("p_flat"));
        assert_eq!(a.home_for("wled", "w2", None, FLOW_MS + 1), None);
        a.hint("helpers", "h1", "p_flat");
        assert_eq!(a.home_for("helpers", "h1", None, 1).as_deref(), Some("p_flat"));
        assert_eq!(a.home_for("helpers", "h1", None, 1), None);
    }

    #[test]
    fn home_ids_in_paths() {
        assert!(home_id_ok("p_home"));
        assert!(home_id_ok("p_garden_flat_2"));
        assert!(!home_id_ok("l_abcdefgh"));
        assert!(!home_id_ok("p_"));
        assert!(!home_id_ok("p_A"));
        assert!(!home_id_ok("p_../x"));
    }
}
