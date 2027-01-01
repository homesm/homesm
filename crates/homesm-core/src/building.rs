//! A building (docs/contracts/api.md, "A building"; architecture.md, A40):
//! an installation whose use is `building`, chosen on purpose. Its homes are
//! flats (`residence`) and common areas (`common`); a person's rights are a
//! membership per home; the building's administrators hold an installation
//! right that runs the installation and opens the common areas and vacant
//! flats, and of an occupied flat shows only its devices as hardware and its
//! alarms.
//!
//! Here: the model's part (`Building`), the rights a person has in a home,
//! turning a household into a building and back, the building's people and
//! devices, pausing a home's rules, and the alarms the building's
//! administrators are told of. A household holds nothing of it: no rows, no
//! checks.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy, Data};
use homesm_words::{Key, key, text};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::db::Dbs;
use crate::model::{FIRST_HOME, Model, Person, Right, Rights, ValueKey, ValueNames};

/// Members a home has at most.
pub const MAX_MEMBERS: usize = 20;
/// People with a sign-in a building has at most.
pub const MAX_PEOPLE: usize = 500;
/// A flat's devices (helpers and lists included) and values, unless raised.
pub const FLAT_DEVICES: usize = 100;
pub const FLAT_VALUES: usize = 1000;
/// The most a flat's limits are raised to: the installation's.
pub const MAX_DEVICES: usize = 1000;
pub const MAX_VALUES: usize = 5000;

/// A home's kind in a building.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A flat.
    Residence,
    /// The common areas.
    Common,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Residence => "residence",
            Kind::Common => "common",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "residence" => Some(Kind::Residence),
            "common" => Some(Kind::Common),
            _ => None,
        }
    }
}

/// What a building keeps of one home.
#[derive(Debug, Clone)]
pub struct HomeInfo {
    pub kind: Kind,
    /// While its rules are paused: who paused them and when.
    pub paused: Option<(String, i64)>,
}

/// A person's membership in one home.
#[derive(Debug, Clone)]
pub struct Membership {
    /// What the member may do in the home: their own rights there with
    /// their group of that home's, worked out by [`crate::groups::apply`].
    pub rights: Rights,
    /// The membership's own rights, as `home.db` keeps them.
    pub own: Rights,
    pub since: i64,
}

impl Membership {
    /// A membership with these rights of its own and no group yet.
    pub fn new(rights: Rights, since: i64) -> Membership {
        Membership {
            own: rights.clone(),
            rights,
            since,
        }
    }
}

/// The building's part of the model; empty, and `on` false, in a household.
#[derive(Debug, Clone, Default)]
pub struct Building {
    pub on: bool,
    pub homes: BTreeMap<String, HomeInfo>,
    /// By home, then person.
    pub members: BTreeMap<(String, String), Membership>,
    /// Installation rights other than none, by person.
    pub installation: BTreeMap<String, Right>,
    /// What the common areas share with flats, by id.
    pub grants: BTreeMap<String, Grant>,
    /// Invitations waiting to move into a flat, by id.
    pub invitations: BTreeMap<String, moves::Invitation>,
    /// Devices that stay with their flat when the residents leave.
    pub fixtures: BTreeSet<String>,
    /// A flat's documents set aside when its residents moved in, by home,
    /// type and id.
    pub set_aside: BTreeMap<(String, String, String), moves::SetAsideRec>,
    /// The move-out that waits for each flat.
    pub move_outs: BTreeMap<String, moves::MoveOutRec>,
    /// Flats whose move-out runs now.
    pub moving: BTreeSet<String>,
    /// Flats' limits raised above [`FLAT_DEVICES`] and [`FLAT_VALUES`]: devices, values.
    pub limits: BTreeMap<String, (usize, usize)>,
}

impl Building {
    /// A home's kind: a flat unless it is the common areas.
    pub fn kind(&self, home: &str) -> Kind {
        self.homes.get(home).map_or(Kind::Residence, |h| h.kind)
    }
    /// Whether a home has members.
    pub fn occupied(&self, home: &str) -> bool {
        self.members.keys().any(|(h, _)| h == home)
    }
    /// The members of a home.
    pub fn members_of(&self, home: &str) -> Vec<&str> {
        self.members
            .keys()
            .filter(|(h, _)| h == home)
            .map(|(_, p)| p.as_str())
            .collect()
    }
    /// The homes a person is a member of.
    pub fn homes_of(&self, person: &str) -> Vec<&str> {
        self.members
            .keys()
            .filter(|(_, p)| p == person)
            .map(|(h, _)| h.as_str())
            .collect()
    }
    pub fn membership(&self, home: &str, person: &str) -> Option<&Membership> {
        self.members.get(&(home.to_owned(), person.to_owned()))
    }
    /// A person's installation right.
    pub fn installation(&self, person: &str) -> Right {
        self.installation.get(person).copied().unwrap_or_default()
    }
    /// Whether the building's administrators open a home through their
    /// installation right: the common areas and a vacant flat.
    pub fn open_to_installation(&self, home: &str) -> bool {
        self.kind(home) == Kind::Common || !self.occupied(home)
    }
    pub fn paused(&self, home: &str) -> Option<&(String, i64)> {
        self.homes.get(home).and_then(|h| h.paused.as_ref())
    }
    /// A flat's limits: its devices and values.
    pub fn limits(&self, home: &str) -> (usize, usize) {
        self.limits
            .get(home)
            .copied()
            .unwrap_or((FLAT_DEVICES, FLAT_VALUES))
    }
}

/// A home's devices and values now, but its Energy device's: the core
/// makes that one for every home (energy/device.rs), and it takes none of
/// a flat's room.
pub fn usage(m: &Model, home: &str) -> (usize, usize) {
    let devices: BTreeSet<&str> = m
        .devices
        .values()
        .filter(|d| d.home == home && d.module != crate::energy::device::MODULE)
        .map(|d| d.id.as_str())
        .collect();
    let values = m.values.keys().filter(|k| devices.contains(k.0.as_str())).count();
    (devices.len(), values)
}

/// Whether a flat has room for something new (a device, a pairing window,
/// a set-up conversation): below its limits of devices and values. Anything
/// else, and a household, always has.
pub fn room(m: &Model, home: &str) -> Result<(), ApiError> {
    if !m.building.on || m.building.kind(home) != Kind::Residence {
        return Ok(());
    }
    let (dl, vl) = m.building.limits(home);
    let (devices, values) = usage(m, home);
    if devices >= dl {
        return Err(ApiError::limit_reached(
            crate::api::Limit::Devices,
            format!("this flat has {devices} devices, as many as it may ({dl})"),
        ));
    }
    if values >= vl {
        return Err(ApiError::limit_reached(
            crate::api::Limit::Values,
            format!("this flat's devices have {values} values, as many as it may ({vl})"),
        ));
    }
    Ok(())
}

/// Raises or lowers a flat's limits, within the installation's.
pub async fn set_limits(
    core: &Arc<Core>,
    home: &str,
    devices: Option<usize>,
    values: Option<usize>,
) -> Result<(), ApiError> {
    let (d0, v0) = {
        let m = lock(&core.model);
        if m.building.kind(home) != Kind::Residence {
            return Err(ApiError::invalid("/limits", "only a flat has limits of its own"));
        }
        m.building.limits(home)
    };
    let d = devices.unwrap_or(d0);
    let v = values.unwrap_or(v0);
    if !(1..=MAX_DEVICES).contains(&d) {
        return Err(ApiError::invalid(
            "/limits/devices",
            format!("1 to {MAX_DEVICES}"),
        ));
    }
    if !(1..=MAX_VALUES).contains(&v) {
        return Err(ApiError::invalid("/limits/values", format!("1 to {MAX_VALUES}")));
    }
    let h = home.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO home_limit (home, devices, value_count) VALUES (?1, ?2, ?3)",
                    params![h, d as i64, v as i64],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).building.limits.insert(home.to_owned(), (d, v));
    Ok(())
}

/// The rights a person has in a home: in a household their own; in a
/// building their membership there or, in the common areas and a vacant
/// flat, what their installation right gives, whichever is wider. `None`
/// where a building gives them nothing.
pub fn rights_in(m: &Model, person: &Person, home: &str) -> Option<Rights> {
    if !m.building.on {
        return Some(person.rights.clone());
    }
    let b = &m.building;
    let member = b.membership(home, &person.id).map(|x| x.rights.clone());
    let inst = b.installation(&person.id);
    let by_installation = (inst >= Right::See && b.open_to_installation(home)).then(|| Rights {
        home: inst,
        protected_kinds: true,
        ..Default::default()
    });
    match (member, by_installation) {
        (Some(mr), Some(ir)) if ir.home >= mr.widest() => Some(ir),
        (Some(mr), _) => Some(mr),
        (None, ir) => ir,
    }
}

/// A person's rights narrowed to one home: its places and devices only.
pub fn narrowed_to(m: &Model, rights: &Rights, home: &str) -> Rights {
    Rights {
        home: rights.home,
        places: rights
            .places
            .iter()
            .filter(|(p, _)| m.place_home(p) == Some(home))
            .map(|(k, v)| (k.clone(), *v))
            .collect(),
        devices: rights
            .devices
            .iter()
            .filter(|(d, _)| m.device_home(d) == Some(home))
            .map(|(k, v)| (k.clone(), *v))
            .collect(),
        protected_kinds: rights.protected_kinds,
        valid: rights.valid.clone(),
        home_network_only: rights.home_network_only,
        shared: rights.shared,
        chat: rights.chat.clone(),
    }
}

/// A set-up step of `module` as `home` sees it, in a building: without the
/// entries of a `choice` whose id is the module's id of a device of another
/// home (module-protocol.md, "Who holds the device").
pub fn step_for(m: &Model, module: &str, home: &str, step: &mut Json) {
    if !m.building.on {
        return;
    }
    let Some(list) = step
        .get_mut("step")
        .and_then(|s| s.get_mut("choices"))
        .and_then(Json::as_array_mut)
    else {
        return;
    };
    list.retain(|c| {
        c["id"]
            .as_str()
            .and_then(|id| m.device_id_for(module, id))
            .and_then(|d| m.device_home(d))
            .is_none_or(|h| h == home)
    });
}

/// Members of a home who administer it at all hours, `without` aside.
pub fn admins_at_all_hours(m: &Model, home: &str, without: &str) -> usize {
    m.building
        .members
        .iter()
        .filter(|((h, p), x)| h == home && p != without && x.rights.is_admin() && x.rights.valid.is_none())
        .count()
}

/// Whether a change leaves an occupied flat without an administrator at
/// all hours: the building's administrators no longer see inside it, so
/// its members must be able to run it.
pub fn leaves_no_admin(m: &Model, home: &str, person: &str, new: Option<&Rights>) -> bool {
    if m.building.kind(home) != Kind::Residence {
        return false;
    }
    let others = m.building.members_of(home).into_iter().any(|p| p != person);
    let stays_admin = new.is_some_and(|r| r.is_admin() && r.valid.is_none());
    others && !stays_admin && admins_at_all_hours(m, home, person) == 0
}

// ------------------------------------------------------------------ loading

/// Reads the building's part of `home.db`; empty for a household.
pub fn load(dbs: &Dbs, meta: &HashMap<String, String>) -> Result<Building, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut b = Building {
        on: meta.get("use").is_some_and(|u| u == "building"),
        ..Default::default()
    };
    if !b.on {
        return Ok(b);
    }
    let mut st = dbs
        .home
        .prepare("SELECT id, kind, paused_by, paused_at FROM home")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })
        .map_err(e)?;
    for (id, kind, by, at) in rows.flatten() {
        b.homes.insert(
            id,
            HomeInfo {
                kind: Kind::parse(&kind).unwrap_or(Kind::Residence),
                paused: by.zip(at),
            },
        );
    }
    let mut st = dbs
        .home
        .prepare("SELECT home, person, rights, since FROM membership")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(e)?;
    for (home, person, rights, since) in rows.flatten() {
        b.members.insert(
            (home, person),
            Membership::new(serde_json::from_str(&rights).unwrap_or_default(), since),
        );
    }
    let mut st = dbs
        .home
        .prepare("SELECT id, installation FROM person WHERE installation IS NOT NULL")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(e)?;
    for (id, r) in rows.flatten() {
        if let Ok(r) = serde_json::from_value::<Right>(json!(r))
            && r > Right::None
        {
            b.installation.insert(id, r);
        }
    }
    b.grants = load_grants(dbs)?;
    moves::load(dbs, &mut b)?;
    let mut st = dbs
        .home
        .prepare("SELECT home, devices, value_count FROM home_limit")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, i64>(1)?.max(1) as usize,
                    r.get::<_, i64>(2)?.max(1) as usize,
                ),
            ))
        })
        .map_err(e)?;
    b.limits = rows.flatten().collect();
    Ok(b)
}

fn right_str(r: Right) -> String {
    serde_json::to_value(r)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "none".into())
}

// ------------------------------------------------------------------ memberships

/// Makes `person` a member of `home` with `rights`, or changes their rights
/// there, in `home.db` and the model.
pub async fn set_member(core: &Arc<Core>, home: &str, person: &str, rights: Rights) -> Result<(), ApiError> {
    let now = now_ms();
    let (h, p, r) = (
        home.to_owned(),
        person.to_owned(),
        serde_json::to_string(&rights).map_err(|e| ApiError::internal(e.to_string()))?,
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO membership (home, person, rights, since) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(home, person) DO UPDATE SET rights = ?3",
                    params![h, p, r, now],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    let mut m = lock(&core.model);
    let since = m.building.membership(home, person).map_or(now, |x| x.since);
    m.building.members.insert(
        (home.to_owned(), person.to_owned()),
        Membership::new(rights, since),
    );
    crate::groups::apply(&mut m);
    Ok(())
}

/// Ends a person's membership in a home: the tokens made there by them
/// end, their presence there goes, and so do the pages drafted for them
/// there, the home's presets given to them and what its administrators
/// turned on and off in their menu, in one transaction. Answers whether they are left with no membership and no
/// installation right.
pub async fn end_membership(core: &Arc<Core>, home: &str, person: &str) -> Result<bool, ApiError> {
    let (h, p) = (home.to_owned(), person.to_owned());
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            tx.execute(
                "DELETE FROM membership WHERE home = ?1 AND person = ?2",
                params![h, p],
            )
            .map_err(e)?;
            tx.execute("DELETE FROM token WHERE person = ?1 AND home = ?2", params![p, h])
                .map_err(e)?;
            crate::groups::write_member(&tx, &h, &p, &[])?;
            tx.execute(
                "DELETE FROM person_presence WHERE person = ?1 AND home = ?2",
                params![p, h],
            )
            .map_err(e)?;
            tx.execute(
                "DELETE FROM page_draft WHERE person = ?1 AND home = ?2",
                params![p, h],
            )
            .map_err(e)?;
            crate::menus::forget_member(&tx, &h, &p)?;
            tx.commit().map_err(e)
        })
        .await?;
    let alone = {
        let mut m = lock(&core.model);
        m.building.members.remove(&(home.to_owned(), person.to_owned()));
        m.groups.left_home(home, person);
        m.menus.left_home(home, person);
        m.building.homes_of(person).is_empty() && m.building.installation(person) == Right::None
    };
    lock(&core.tokens).retain(|_, t| !(t.person == person && t.home.as_deref() == Some(home)));
    crate::presence::left_home(core, home, person);
    crate::calendars::person_left(core, Some(home), person).await;
    crate::groups::changed(core);
    Ok(alone)
}

// ------------------------------------------------------------------ the installation's use

/// Turns a household into a building: every home gets its kind, each
/// person's rights become memberships in the homes they may open, narrowed
/// to each, and the administrators get the installation right `administer`.
pub fn to_building(m: &Model, kinds: &BTreeMap<String, Kind>) -> Result<Building, ApiError> {
    let mut b = Building {
        on: true,
        ..Default::default()
    };
    let now = now_ms();
    for h in m.homes() {
        b.homes.insert(
            h.id.clone(),
            HomeInfo {
                kind: kinds.get(&h.id).copied().unwrap_or(Kind::Residence),
                paused: None,
            },
        );
    }
    for p in m.people.values() {
        let mut joined = false;
        if p.user.is_some() {
            for h in m.homes() {
                if crate::installation::may_open_with(m, &p.rights, &h.id) {
                    b.members.insert(
                        (h.id.clone(), p.id.clone()),
                        Membership::new(narrowed_to(m, &p.rights, &h.id), now),
                    );
                    joined = true;
                }
            }
            if p.rights.is_admin() {
                b.installation.insert(p.id.clone(), Right::Administer);
            }
        }
        if !joined {
            // Someone without a sign-in (a child with a tag) belongs where
            // they are tracked; else to the first home.
            let homes: Vec<String> = m
                .presence
                .homes
                .iter()
                .filter(|(_, hp)| hp.state.contains_key(&p.id))
                .map(|(h, _)| h.clone())
                .filter(|h| m.is_home(h))
                .collect();
            let homes = if homes.is_empty() {
                vec![FIRST_HOME.to_owned()]
            } else {
                homes
            };
            for h in homes {
                b.members
                    .insert((h, p.id.clone()), Membership::new(Rights::default(), now));
            }
        }
    }
    for h in b.homes.keys() {
        if b.members_of(h).len() > MAX_MEMBERS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!(
                    "{} would have more than {MAX_MEMBERS} members, the most a home of a building may have",
                    m.home_name(h)
                ),
            ));
        }
    }
    Ok(b)
}

/// A building's people's rights as a household's: the membership in the one
/// home, and an installation administrator an administrator.
pub fn to_household(m: &Model) -> BTreeMap<String, Rights> {
    let home = m
        .homes()
        .first()
        .map(|h| h.id.clone())
        .unwrap_or_else(|| FIRST_HOME.to_owned());
    m.people
        .values()
        .map(|p| {
            let mut r = m
                .building
                .membership(&home, &p.id)
                .map(|x| x.rights.clone())
                .unwrap_or_default();
            if p.user.is_some() && m.building.installation(&p.id) == Right::Administer {
                r = Rights {
                    valid: None,
                    ..Rights::administrator()
                };
            }
            if p.user.is_none() {
                r = Rights::default();
            }
            (p.id.clone(), r)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseChange {
    #[serde(rename = "use")]
    use_: String,
    #[serde(default)]
    kinds: BTreeMap<String, String>,
}

/// `PATCH /installation`: a household becomes a building, or back.
pub async fn use_patch(core: &Arc<Core>, p: &Principal, b: UseChange) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    let on = lock(&core.model).building.on;
    match b.use_.as_str() {
        "building" if on => Ok(()),
        "household" if !on => Ok(()),
        "building" => {
            p.need_admin()?;
            let mut kinds = BTreeMap::new();
            {
                let m = lock(&core.model);
                for (h, k) in &b.kinds {
                    if !m.is_home(h) {
                        return Err(ApiError::invalid(
                            format!("/kinds/{h}"),
                            "not a home of this installation",
                        ));
                    }
                    let k = Kind::parse(k)
                        .ok_or_else(|| ApiError::invalid(format!("/kinds/{h}"), "residence or common"))?;
                    kinds.insert(h.clone(), k);
                }
            }
            let nb = to_building(&lock(&core.model), &kinds)?;
            let (rows, by) = (nb.clone(), p.person.clone());
            core.db
                .call(move |dbs| {
                    let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
                    let e = |e: rusqlite::Error| e.to_string();
                    tx.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES ('use', 'building')",
                        [],
                    )
                    .map_err(e)?;
                    tx.execute("DELETE FROM home", []).map_err(e)?;
                    tx.execute("DELETE FROM membership", []).map_err(e)?;
                    // Each person keeps what they had with their group as their own.
                    crate::groups::forget_rows(&tx)?;
                    tx.execute("UPDATE person SET installation = NULL", [])
                        .map_err(e)?;
                    for (id, h) in &rows.homes {
                        tx.execute(
                            "INSERT INTO home (id, kind) VALUES (?1, ?2)",
                            params![id, h.kind.as_str()],
                        )
                        .map_err(e)?;
                    }
                    for ((home, person), x) in &rows.members {
                        tx.execute(
                            "INSERT INTO membership (home, person, rights, since) VALUES (?1, ?2, ?3, ?4)",
                            params![
                                home,
                                person,
                                serde_json::to_string(&x.rights).unwrap_or_default(),
                                x.since
                            ],
                        )
                        .map_err(e)?;
                    }
                    for (person, r) in &rows.installation {
                        tx.execute(
                            "UPDATE person SET installation = ?1 WHERE id = ?2",
                            params![right_str(*r), person],
                        )
                        .map_err(e)?;
                    }
                    crate::db::record_change(
                        &tx,
                        Some(&by),
                        "installation.use",
                        None,
                        Some("household"),
                        Some("building"),
                    )?;
                    tx.commit().map_err(e)
                })
                .await?;
            {
                let mut m = lock(&core.model);
                m.building = nb;
                m.groups = crate::groups::Groups::default();
                m.menus.groups_gone();
            }
            crate::groups::settle(core).await?;
            changed(core);
            Ok(())
        }
        "household" => {
            p.need_installation(Right::Administer)?;
            let rights = {
                let m = lock(&core.model);
                if m.homes().len() > 1 {
                    return Err(ApiError::conflict(
                        "a building with several homes stays a building: remove the other homes first",
                    ));
                }
                to_household(&m)
            };
            let (rows, by) = (rights.clone(), p.person.clone());
            core.db
                .call(move |dbs| {
                    let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
                    let e = |e: rusqlite::Error| e.to_string();
                    tx.execute("DELETE FROM meta WHERE key = 'use'", []).map_err(e)?;
                    tx.execute("DELETE FROM home", []).map_err(e)?;
                    tx.execute("DELETE FROM membership", []).map_err(e)?;
                    // Each person keeps what they had with their group as their own.
                    crate::groups::forget_rows(&tx)?;
                    moves::forget_rows(&tx, None)?;
                    tx.execute("UPDATE person SET installation = NULL", [])
                        .map_err(e)?;
                    for (id, r) in &rows {
                        tx.execute(
                            "UPDATE person SET rights = ?1 WHERE id = ?2",
                            params![serde_json::to_string(r).unwrap_or_default(), id],
                        )
                        .map_err(e)?;
                    }
                    crate::db::record_change(
                        &tx,
                        Some(&by),
                        "installation.use",
                        None,
                        Some("building"),
                        Some("household"),
                    )?;
                    tx.commit().map_err(e)
                })
                .await?;
            {
                let mut m = lock(&core.model);
                for (id, r) in rights {
                    if let Some(x) = m.people.get_mut(&id) {
                        x.own = r.clone();
                        x.rights = r;
                    }
                }
                m.building = Building::default();
                m.groups = crate::groups::Groups::default();
                m.menus.groups_gone();
            }
            crate::groups::settle(core).await?;
            // Rules paused in the building run again.
            crate::automation::pause_all(core);
            changed(core);
            Ok(())
        }
        _ => Err(ApiError::invalid("/use", "household or building")),
    }
}

/// Everyone's rights may have changed: sessions, connections and screens
/// follow.
fn changed(core: &Core) {
    core.access_changed();
    core.bus.send(crate::events::Topic::System, Json::Null);
}

/// The first run of a building: the first home is its common areas, the
/// person who sets it up its administrator.
pub fn first_run(conn: &rusqlite::Connection, person: &str) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('use', 'building')",
        [],
    )
    .map_err(e)?;
    conn.execute(
        "INSERT OR REPLACE INTO home (id, kind) VALUES (?1, 'common')",
        [FIRST_HOME],
    )
    .map_err(e)?;
    conn.execute(
        "UPDATE person SET installation = 'administer' WHERE id = ?1",
        [person],
    )
    .map(|_| ())
    .map_err(e)
}

/// The model of a building's first run.
pub fn first_run_model(person: &str) -> Building {
    let mut b = Building {
        on: true,
        ..Default::default()
    };
    b.homes.insert(
        FIRST_HOME.to_owned(),
        HomeInfo {
            kind: Kind::Common,
            paused: None,
        },
    );
    b.installation.insert(person.to_owned(), Right::Administer);
    b
}

// ------------------------------------------------------------------ homes

/// A new home's row in a building.
pub fn home_added(dbs: &Dbs, home: &str, kind: Kind) -> Result<(), String> {
    dbs.home
        .execute(
            "INSERT OR REPLACE INTO home (id, kind) VALUES (?1, ?2)",
            params![home, kind.as_str()],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// What a building adds to a home of `GET /installation`.
pub fn home_fields(m: &Model, home: &str, open: bool, v: &mut Json) {
    let b = &m.building;
    let kind = b.kind(home);
    v["kind"] = json!(kind.as_str());
    if kind == Kind::Residence {
        v["occupied"] = json!(b.occupied(home));
        let (dl, vl) = b.limits(home);
        v["limits"] = json!({ "devices": dl, "values": vl });
        v["values"] = json!(usage(m, home).1);
    }
    v["open"] = json!(open);
    v["members"] = json!(b.members_of(home).len());
    if let Some((by, at)) = b.paused(home) {
        let mut pj = json!({ "by": by, "at": format_rfc3339(*at) });
        if let Some(x) = m.people.get(by) {
            pj["by_name"] = json!(x.name);
        }
        v["paused"] = pj;
    }
    if !open && let Some(o) = v.as_object_mut() {
        o.remove("documents");
    }
}

/// Changes a home's kind: only one without members.
pub async fn set_kind(core: &Arc<Core>, home: &str, kind: Kind) -> Result<(), ApiError> {
    if lock(&core.model).building.occupied(home) {
        return Err(not_vacant());
    }
    let h = home.to_owned();
    core.db.call(move |dbs| home_added(dbs, &h, kind)).await?;
    let mut m = lock(&core.model);
    let paused = m.building.paused(home).cloned();
    m.building
        .homes
        .insert(home.to_owned(), HomeInfo { kind, paused });
    Ok(())
}

pub fn not_vacant() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "not_vacant",
        "this home has members: they move out first",
    )
}

pub fn installation_only() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "installation_only",
        "only the building's administrators may do this",
    )
}

/// Pauses or resumes a home's rules: `true` by a building's administrator
/// with `configure`; `false` by the same or the home's administrators. The
/// home's administrators are told who paused them.
pub async fn set_paused(core: &Arc<Core>, p: &Principal, home: &str, paused: bool) -> Result<(), ApiError> {
    let own_admin = p.home == home && p.is_admin();
    if paused || !own_admin {
        p.need_installation(Right::Configure)?;
    }
    let now = now_ms();
    let by = paused.then(|| (p.person.clone(), now));
    let (h, row, who) = (home.to_owned(), by.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE home SET paused_by = ?1, paused_at = ?2 WHERE id = ?3",
                    params![row.as_ref().map(|r| r.0.clone()), row.as_ref().map(|r| r.1), h],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(
                &dbs.home,
                Some(&who),
                if paused { "home.paused" } else { "home.resumed" },
                Some(&h),
                None,
                None,
            )
        })
        .await?;
    let (admins, name) = {
        let mut m = lock(&core.model);
        let kind = m.building.kind(home);
        m.building
            .homes
            .entry(home.to_owned())
            .or_insert(HomeInfo { kind, paused: None })
            .paused = by;
        let admins: Vec<String> = m
            .building
            .members
            .iter()
            .filter(|((h, _), x)| h == home && x.rights.is_admin())
            .map(|((_, pp), _)| pp.clone())
            .collect();
        let name = m
            .people
            .get(&p.person)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        (admins, name)
    };
    crate::automation::pause(core, home, paused, &name);
    if paused {
        let cause = p.cause();
        for a in admins.iter().filter(|a| **a != p.person) {
            let lang = crate::lists::words::language_of(core, a);
            crate::automation::notify_one(
                core,
                home,
                a,
                Some(text(&lang, key!("building.paused_title"))),
                &text(&lang, key!("building.paused")).replace("{name}", &name),
                "high",
                &[],
                &cause,
                now,
            );
        }
    }
    core.bus.send(crate::events::Topic::System, Json::Null);
    Ok(())
}

// ------------------------------------------------------------------ alarms

/// A value whose `true` is an alarm the building's administrators are told
/// of: water, smoke, carbon monoxide.
fn alarm_of(capability: &str, value: &str) -> Option<Key> {
    match (capability, value) {
        ("water_leak", "leak") => Some(key!("building.water_leak")),
        ("smoke", "detected") => Some(key!("building.smoke")),
        ("carbon_monoxide", "detected") => Some(key!("building.carbon_monoxide")),
        _ => None,
    }
}

/// Readings that changed: a water leak, smoke or carbon monoxide detected
/// in any home of a building is a notification to everyone with an
/// installation right, naming the home and the device.
pub fn on_values(core: &Arc<Core>, changes: &[(ValueKey, Option<Data>, Data)]) {
    let alarms: Vec<(String, Key)> = changes
        .iter()
        .filter(|(_, old, new)| *new == Data::Bool(true) && old.as_ref() != Some(&Data::Bool(true)))
        .filter_map(|(k, _, _)| alarm_of(&k.2, &k.3).map(|w| (k.0.clone(), w)))
        .collect();
    if alarms.is_empty() {
        return;
    }
    let (to, what): (Vec<String>, Vec<(String, String, Key)>) = {
        let m = lock(&core.model);
        if !m.building.on {
            return;
        }
        let to = m
            .building
            .installation
            .iter()
            .filter(|(_, r)| **r >= Right::See)
            .map(|(p, _)| p.clone())
            .collect();
        let what = alarms
            .into_iter()
            .filter_map(|(d, w)| {
                let dev = m.devices.get(&d)?;
                Some((
                    dev.home.clone(),
                    format!("{} · {}", m.home_name(&dev.home), dev.name),
                    w,
                ))
            })
            .collect();
        (to, what)
    };
    let now = now_ms();
    let cause = Cause {
        by: CauseBy::Device,
        id: None,
        parent: None,
    };
    for (home, title, w) in what {
        for person in &to {
            crate::automation::notify_one(
                core,
                &home,
                person,
                Some(&title),
                text(&crate::lists::words::language_of(core, person), w),
                "critical",
                &[],
                &cause,
                now,
            );
        }
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/installation/people", get(people))
        .route("/installation/people/{id}", patch(person_patch))
        .route("/installation/devices", get(devices))
        .route("/installation/grants", get(grants).post(grant_add))
        .route("/installation/grants/{id}", axum::routing::delete(grant_delete))
        .merge(moves::routes())
}

/// The building's pages are for its administrators.
fn need_see(core: &Core, p: &Principal) -> Result<(), ApiError> {
    if !lock(&core.model).building.on || p.installation < Right::See {
        return Err(installation_only());
    }
    Ok(())
}

fn person_json(m: &Model, x: &Person) -> Json {
    let homes: Vec<Json> = m
        .building
        .members
        .iter()
        .filter(|((_, p), _)| *p == x.id)
        .map(|((h, _), mm)| json!({ "id": h, "name": m.home_name(h), "administrator": mm.rights.is_admin() }))
        .collect();
    let mut v = json!({ "id": x.id, "name": x.name, "homes": homes });
    if let Some(u) = &x.user {
        v["user"] = json!(u);
    }
    let r = m.building.installation(&x.id);
    if r > Right::None {
        v["installation"] = json!(r);
    }
    v
}

async fn people(State(core): St, Auth(p): Auth) -> R {
    need_see(&core, &p)?;
    let m = lock(&core.model);
    let list: Vec<Json> = m
        .people
        .values()
        .filter(|x| x.user.is_some())
        .take(MAX_PEOPLE)
        .map(|x| person_json(&m, x))
        .collect();
    ok(json!(list))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallationRight {
    installation: Right,
}

async fn person_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<InstallationRight>,
) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    {
        let m = lock(&core.model);
        let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        if x.user.is_none() && b.installation > Right::None {
            return Err(ApiError::invalid(
                "/installation",
                "a person without a sign-in has no installation right",
            ));
        }
        let others = m
            .building
            .installation
            .iter()
            .filter(|(pp, r)| **pp != id && **r == Right::Administer)
            .count();
        if b.installation < Right::Administer && others == 0 {
            return Err(ApiError::conflict(
                "the building needs an administrator with administer",
            ));
        }
    }
    let (id2, r, by) = (id.clone(), b.installation, p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE person SET installation = ?1 WHERE id = ?2",
                    params![(r > Right::None).then(|| right_str(r)), id2],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&by), "person.changed", Some(&id2), None, None)
        })
        .await?;
    let j = {
        let mut m = lock(&core.model);
        if b.installation > Right::None {
            m.building.installation.insert(id.clone(), b.installation);
        } else {
            m.building.installation.remove(&id);
        }
        let x = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        person_json(&m, x)
    };
    core.access_changed();
    ok(j)
}

async fn devices(State(core): St, Auth(p): Auth) -> R {
    need_see(&core, &p)?;
    let m = lock(&core.model);
    let list: Vec<Json> = m.devices.values().map(|d| device_hw_json(&m, d)).collect();
    ok(json!(list))
}

/// A device as hardware, as the building's administrators see it.
pub fn device_hw_json(m: &Model, d: &crate::model::DeviceRec) -> Json {
    let mut v = json!({
        "id": d.id, "name": d.name, "kind": d.kind, "home": d.home, "module": d.module,
        "availability": d.info.availability, "added": format_rfc3339(d.added),
    });
    if let Some(x) = &d.info.maker {
        v["maker"] = json!(x);
    }
    if let Some(x) = &d.info.model {
        v["model"] = json!(x);
    }
    if let Some(x) = &d.info.network {
        v["network"] = json!(x);
    }
    let battery: BTreeSet<&str> = ["level", "low"].into_iter().collect();
    for part in &d.info.parts {
        for c in part.capabilities.iter().filter(|c| c.capability == "battery") {
            for value in battery.iter() {
                let key: ValueNames = (
                    d.id.clone(),
                    part.part.clone(),
                    c.capability.clone(),
                    (*value).to_owned(),
                );
                match (m.values.get(&key).map(|x| &x.data), *value) {
                    (Some(Data::Number(n)), "level") => v["battery"] = json!(n.clamp(0.0, 100.0)),
                    (Some(Data::Bool(l)), "low") => v["battery_low"] = json!(l),
                    _ => {}
                }
            }
        }
    }
    if m.building.fixtures.contains(&d.id) {
        v["fixture"] = json!(true);
    }
    v
}

// ------------------------------------------------------------------ what the common areas share

/// Grants a home of the common areas gives at most.
pub const MAX_GRANTS: usize = 200;
/// Parts one grant names at most.
const MAX_GRANT_PARTS: usize = 64;

/// What the common areas share with one flat: a place with everything in
/// it, a device, or some of a device's parts.
#[derive(Debug, Clone)]
pub struct Grant {
    pub id: String,
    /// The common areas that share it.
    pub home: String,
    /// The flat it is shared with.
    pub to: String,
    pub place: Option<String>,
    pub device: Option<String>,
    /// With `device`: only these parts; every part when empty.
    pub parts: Vec<String>,
    /// `See` or `Control`.
    pub right: Right,
    pub protected: bool,
    pub history: bool,
    pub added: i64,
}

impl Grant {
    fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "home": self.home, "to": self.to, "right": self.right,
            "protected_kinds": self.protected, "history": self.history, "added": format_rfc3339(self.added),
        });
        if let Some(p) = &self.place {
            v["place"] = json!(p);
        }
        if let Some(d) = &self.device {
            v["device"] = json!(d);
        }
        if !self.parts.is_empty() {
            v["parts"] = json!(self.parts);
        }
        v
    }
}

fn load_grants(dbs: &Dbs) -> Result<BTreeMap<String, Grant>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut st = dbs
        .home
        .prepare(
            "SELECT id, home, flat, place, device, parts, level, protected, history, added FROM home_grant",
        )
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok(Grant {
                id: r.get(0)?,
                home: r.get(1)?,
                to: r.get(2)?,
                place: r.get(3)?,
                device: r.get(4)?,
                parts: r
                    .get::<_, Option<String>>(5)?
                    .and_then(|p| serde_json::from_str(&p).ok())
                    .unwrap_or_default(),
                right: serde_json::from_value(json!(r.get::<_, String>(6)?)).unwrap_or(Right::See),
                protected: r.get::<_, i64>(7)? != 0,
                history: r.get::<_, i64>(8)? != 0,
                added: r.get(9)?,
            })
        })
        .map_err(e)?;
    Ok(rows.flatten().map(|g| (g.id.clone(), g)).collect())
}

/// What a flat may have of a device the common areas share with it, every
/// grant that covers it together.
#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    /// The common areas the device is in.
    pub home: String,
    pub right: Right,
    pub protected: bool,
    pub history: bool,
    /// The parts shared; every part when `None`.
    pub parts: Option<Vec<String>>,
}

impl Shared {
    /// Whether a part of the device is shared.
    pub fn covers(&self, part: &str) -> bool {
        self.parts.as_ref().is_none_or(|p| p.iter().any(|x| x == part))
    }
}

/// What the common areas share of `device` with `flat`, if anything.
pub fn shared(m: &Model, flat: &str, device: &str) -> Option<Shared> {
    if !m.building.on {
        return None;
    }
    let d = m.devices.get(device)?;
    if d.home == flat {
        return None;
    }
    let mut out: Option<Shared> = None;
    for g in m.building.grants.values() {
        if g.to != flat || g.home != d.home {
            continue;
        }
        let parts = match (&g.device, &g.place) {
            (Some(x), _) if x == device => (!g.parts.is_empty()).then(|| g.parts.clone()),
            (None, Some(pl)) if d.place.as_ref().is_some_and(|dp| m.place_contains(pl, dp)) => None,
            _ => continue,
        };
        let s = out.get_or_insert(Shared {
            home: g.home.clone(),
            right: Right::None,
            protected: false,
            history: false,
            parts: Some(Vec::new()),
        });
        s.right = s.right.max(g.right);
        s.protected |= g.protected;
        s.history |= g.history;
        s.parts = match (s.parts.take(), parts) {
            (Some(mut a), Some(b)) => {
                a.extend(b);
                a.sort();
                a.dedup();
                Some(a)
            }
            _ => None,
        };
    }
    out
}

/// A person's right for a shared device: the grant's for a home's
/// administrators and its rules; else the smaller of the grant's and their
/// `shared` right (their `home` right when not set).
pub fn shared_right(rights: &Rights, grant: Right) -> Right {
    if rights.is_admin() {
        grant
    } else {
        grant.min(rights.shared.unwrap_or(rights.home))
    }
}

/// A device as a flat sees it when the common areas share it: with
/// `shared`, and only the parts shared.
pub fn shared_json(m: &Model, flat: &str, device: &str, v: &mut Json) {
    let Some(s) = shared(m, flat, device) else { return };
    let mut sj =
        json!({ "home": s.home, "name": m.home_name(&s.home), "right": s.right, "history": s.history });
    if let Some(parts) = &s.parts {
        sj["parts"] = json!(parts);
        if let Some(list) = v.get_mut("parts").and_then(Json::as_array_mut) {
            list.retain(|p| p["id"].as_str().is_some_and(|x| s.covers(x)));
        }
    }
    v["shared"] = sj;
    if let Some(o) = v.as_object_mut() {
        // The common areas' room means nothing in the flat.
        o.remove("place");
    }
}

async fn grants(State(core): St, Auth(p): Auth) -> R {
    need_see(&core, &p)?;
    let m = lock(&core.model);
    ok(json!(
        m.building.grants.values().map(Grant::json).collect::<Vec<_>>()
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantNew {
    home: String,
    to: String,
    place: Option<String>,
    device: Option<String>,
    parts: Option<Vec<String>>,
    right: Right,
    #[serde(default)]
    protected_kinds: bool,
    #[serde(default)]
    history: bool,
}

async fn grant_add(State(core): St, Auth(p): Auth, Body(b): Body<GrantNew>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Configure)?;
    let g = {
        let m = lock(&core.model);
        if !m.is_home(&b.home) || m.building.kind(&b.home) != Kind::Common {
            return Err(ApiError::invalid("/home", "a home of the common areas"));
        }
        if !m.is_home(&b.to) || m.building.kind(&b.to) == Kind::Common {
            return Err(ApiError::invalid("/to", "a flat of this building"));
        }
        if !matches!(b.right, Right::See | Right::Control) {
            return Err(ApiError::invalid("/right", "see or control"));
        }
        let parts = b.parts.clone().unwrap_or_default();
        match (&b.place, &b.device) {
            (Some(pl), None) if m.place_home(pl) == Some(b.home.as_str()) && parts.is_empty() => {}
            (None, Some(d)) if m.device_home(d) == Some(b.home.as_str()) => {
                if parts.len() > MAX_GRANT_PARTS {
                    return Err(ApiError::invalid("/parts", format!("at most {MAX_GRANT_PARTS}")));
                }
                let dev = m
                    .devices
                    .get(d)
                    .ok_or_else(|| ApiError::invalid("/device", "no such device"))?;
                if let Some(x) = parts
                    .iter()
                    .find(|x| !dev.info.parts.iter().any(|pp| pp.part == **x))
                {
                    return Err(ApiError::invalid("/parts", format!("the device has no part {x}")));
                }
            }
            _ => {
                return Err(ApiError::invalid(
                    "",
                    "a place or a device of the common areas, and parts only with a device",
                ));
            }
        }
        if m.building.grants.values().filter(|g| g.home == b.home).count() >= MAX_GRANTS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!("a home shares at most {MAX_GRANTS} things"),
            ));
        }
        Grant {
            id: homesm_base::ids::new("g_"),
            home: b.home,
            to: b.to,
            place: b.place,
            device: b.device,
            parts,
            right: b.right,
            protected: b.protected_kinds,
            history: b.history,
            added: now_ms(),
        }
    };
    let (row, by) = (g.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO home_grant (id, home, flat, place, device, parts, level, protected, history, added)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        row.id,
                        row.home,
                        row.to,
                        row.place,
                        row.device,
                        (!row.parts.is_empty()).then(|| json!(row.parts).to_string()),
                        right_str(row.right),
                        row.protected as i64,
                        row.history as i64,
                        row.added
                    ],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&by), "grant.added", Some(&row.id), None, Some(&row.to))
        })
        .await?;
    let j = g.json();
    lock(&core.model).building.grants.insert(g.id.clone(), g);
    shares_changed(&core);
    crate::api::created(j)
}

async fn grant_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Configure)?;
    if !lock(&core.model).building.grants.contains_key(&id) {
        return Err(ApiError::not_found("grant"));
    }
    let (id2, by) = (id.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM home_grant WHERE id = ?1", params![id2])
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&by), "grant.removed", Some(&id2), None, None)
        })
        .await?;
    lock(&core.model).building.grants.remove(&id);
    shares_changed(&core);
    crate::api::no_content()
}

/// What is shared changed: the flats' documents are checked again, and
/// their screens read their devices again.
fn shares_changed(core: &Arc<Core>) {
    crate::automation::recheck(core);
    core.access_changed();
    core.bus.send(crate::events::Topic::System, Json::Null);
}

pub mod moves;

#[cfg(test)]
mod tests;
