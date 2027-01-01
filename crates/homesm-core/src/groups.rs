//! Groups of people (docs/contracts/api.md, "Groups of people").
//!
//! A group holds rights in a person's shape (its `valid` only weekly
//! hours), how presence counts its people and the home network only. A
//! group may sit inside one other, [`MAX_LEVELS`] deep at most (A45). A
//! person is in any number of groups, and in every group around one of
//! theirs as well, and has all their rights and their own together:
//! [`apply`] works that out into `Person.rights` (a household) and
//! `Membership.rights` (a building) whenever a group, where it sits, who is
//! in one or a person's own rights change, so that every check of rights,
//! the command path's among them, reads what the person has with their
//! groups. Nothing of it is worked out per request.
//!
//! In a household groups are the installation's, as its people and their
//! rights are: kept under the first home. In a building each home has its
//! own, as each has its memberships. Every home has four ready-made groups
//! (`preset`); a home without Hosts gets them when the core starts, when a
//! home is added and when the installation's use changes ([`settle`]).
//! Hosts is never removed, so the ready-made groups are made once.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use homesm_base::time::now_ms;
use homesm_rules::Role;
use rusqlite::{Connection, params};
use serde::{Deserialize, Deserializer};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, Principal, R, St, created, no_content, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{FIRST_HOME, Model, Right, Rights};

/// Groups in a home at most.
pub const MAX_GROUPS: usize = 32;
/// A group's name at most, in characters.
pub const MAX_NAME: usize = 40;
/// Levels of groups inside groups at most: a group at the top is on the
/// first.
pub const MAX_LEVELS: usize = 4;

// ------------------------------------------------------------------ groups

/// A ready-made group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// The owners: everything.
    Hosts,
    /// The owners' children: control without locks, alarms or garage doors.
    YoungOnes,
    /// Relatives and close friends: control with the front door.
    InnerCircle,
    /// The cleaner, the babysitter, a weekend guest: the rooms they share,
    /// from the home's network.
    Guests,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::Hosts,
        Preset::YoungOnes,
        Preset::InnerCircle,
        Preset::Guests,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Preset::Hosts => "hosts",
            Preset::YoungOnes => "young_ones",
            Preset::InnerCircle => "inner_circle",
            Preset::Guests => "guests",
        }
    }

    pub fn parse(s: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.as_str() == s)
    }

    fn rank(self) -> usize {
        Preset::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// The rights it starts with: the nearest the rights model says to what
    /// the group is for, which has no right by kind of device.
    pub fn rights(self) -> Rights {
        match self {
            Preset::Hosts => Rights::administrator(),
            Preset::YoungOnes => Rights {
                home: Right::Control,
                ..Default::default()
            },
            Preset::InnerCircle => Rights {
                home: Right::Control,
                protected_kinds: true,
                ..Default::default()
            },
            Preset::Guests => Rights {
                home: Right::None,
                home_network_only: true,
                ..Default::default()
            },
        }
    }

    pub fn role(self) -> Role {
        match self {
            Preset::Hosts | Preset::YoungOnes => Role::Resident,
            Preset::InnerCircle | Preset::Guests => Role::Visitor,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: String,
    /// The home whose group it is: the first home for a household's.
    pub home: String,
    pub preset: Option<Preset>,
    /// `None` for a ready-made group that keeps its own name.
    pub name: Option<String>,
    /// What its people have besides their own; `valid` holds weekly hours
    /// only.
    pub rights: Rights,
    pub role: Role,
    /// When it was made: groups of one's own follow the ready-made ones in
    /// this order.
    pub made: i64,
    /// The group it sits inside, of the same home; `None` at the top.
    pub parent: Option<String>,
}

/// The home's order of groups: the ready-made ones first, then by when
/// they were made.
fn order(g: &&Group) -> (usize, i64, String) {
    (
        g.preset.map_or(Preset::ALL.len(), Preset::rank),
        g.made,
        g.id.clone(),
    )
}

/// The groups and who is in which.
#[derive(Debug, Clone, Default)]
pub struct Groups {
    pub by_id: BTreeMap<String, Group>,
    /// A person's groups, by the home whose groups they are and the person:
    /// those they are in directly.
    pub member: BTreeMap<(String, String), BTreeSet<String>>,
}

impl Groups {
    /// A person's groups among a home's, those they are in directly, the
    /// ready-made ones first.
    pub fn of(&self, scope: &str, person: &str) -> Vec<&Group> {
        let Some(ids) = self.member.get(&(scope.to_owned(), person.to_owned())) else {
            return Vec::new();
        };
        let mut list: Vec<&Group> = ids.iter().filter_map(|g| self.by_id.get(g)).collect();
        list.sort_by_key(order);
        list
    }

    /// The groups around a group, the nearest first: at most
    /// [`MAX_LEVELS`] - 1, and never one twice, whatever is stored.
    pub fn above(&self, id: &str) -> Vec<&Group> {
        let mut out: Vec<&Group> = Vec::new();
        let mut at = self.by_id.get(id).and_then(|g| g.parent.as_deref());
        while let Some(p) = at {
            if out.len() + 1 >= MAX_LEVELS || p == id || out.iter().any(|g| g.id == p) {
                break;
            }
            let Some(g) = self.by_id.get(p) else { break };
            out.push(g);
            at = g.parent.as_deref();
        }
        out
    }

    /// The level a group is on: 1 at the top.
    pub fn level(&self, id: &str) -> usize {
        1 + self.above(id).len()
    }

    /// Every group inside a group, at any depth, in the home's order.
    pub fn inside(&self, id: &str) -> Vec<&Group> {
        let mut list: Vec<&Group> = self
            .by_id
            .values()
            .filter(|g| self.above(&g.id).iter().any(|a| a.id == id))
            .collect();
        list.sort_by_key(order);
        list
    }

    /// The groups right inside a group, in the home's order.
    pub fn children(&self, id: &str) -> Vec<&Group> {
        let mut list: Vec<&Group> = self
            .by_id
            .values()
            .filter(|g| g.parent.as_deref() == Some(id))
            .collect();
        list.sort_by_key(order);
        list
    }

    /// The levels a group and the groups inside it take: 1 for a group
    /// with none inside.
    pub fn height(&self, id: &str) -> usize {
        let at = self.level(id);
        1 + self
            .inside(id)
            .iter()
            .map(|g| self.level(&g.id).saturating_sub(at))
            .max()
            .unwrap_or(0)
    }

    /// These groups and every group around them, each once, in the home's
    /// order.
    pub fn with_above<'a, I: IntoIterator<Item = &'a String>>(&self, ids: I) -> Vec<&Group> {
        let mut set: BTreeSet<&str> = BTreeSet::new();
        for id in ids {
            if let Some(g) = self.by_id.get(id) {
                set.insert(&g.id);
                for a in self.above(id) {
                    set.insert(&a.id);
                }
            }
        }
        let mut list: Vec<&Group> = set.into_iter().filter_map(|g| self.by_id.get(g)).collect();
        list.sort_by_key(order);
        list
    }

    /// The groups a person is in among a home's, directly or through a
    /// group inside one, in the home's order.
    pub fn all_of(&self, scope: &str, person: &str) -> Vec<&Group> {
        match self.member.get(&(scope.to_owned(), person.to_owned())) {
            Some(ids) => self.with_above(ids),
            None => Vec::new(),
        }
    }

    /// Everyone in a group, directly or through a group inside it.
    pub fn everyone_in(&self, group: &str) -> Vec<String> {
        let mut ids: BTreeSet<&str> = self.inside(group).into_iter().map(|g| g.id.as_str()).collect();
        ids.insert(group);
        self.member
            .iter()
            .filter(|(_, g)| g.iter().any(|x| ids.contains(x.as_str())))
            .map(|((_, p), _)| p.clone())
            .collect()
    }

    /// The ids of a person's groups among a home's, in [`Groups::of`]'s order.
    pub fn ids_of(&self, scope: &str, person: &str) -> Vec<String> {
        self.of(scope, person).into_iter().map(|g| g.id.clone()).collect()
    }

    /// Whether a person is in a group.
    pub fn is_in(&self, scope: &str, person: &str, group: &str) -> bool {
        self.member
            .get(&(scope.to_owned(), person.to_owned()))
            .is_some_and(|s| s.contains(group))
    }

    /// Puts a person in exactly these groups of a home (none: in no group).
    pub fn set(&mut self, scope: &str, person: &str, groups: &[String]) {
        let key = (scope.to_owned(), person.to_owned());
        if groups.is_empty() {
            self.member.remove(&key);
        } else {
            self.member.insert(key, groups.iter().cloned().collect());
        }
    }

    /// Takes a person out of one group.
    pub fn leave(&mut self, scope: &str, person: &str, group: &str) {
        let key = (scope.to_owned(), person.to_owned());
        if let Some(s) = self.member.get_mut(&key) {
            s.remove(group);
            if s.is_empty() {
                self.member.remove(&key);
            }
        }
    }

    /// A home's groups, the ready-made ones first.
    pub fn in_scope(&self, scope: &str) -> Vec<&Group> {
        let mut list: Vec<&Group> = self.by_id.values().filter(|g| g.home == scope).collect();
        list.sort_by_key(order);
        list
    }

    /// The people of a group, those in it directly.
    pub fn people_of(&self, group: &str) -> Vec<String> {
        self.member
            .iter()
            .filter(|(_, g)| g.contains(group))
            .map(|((_, p), _)| p.clone())
            .collect()
    }

    /// The id of a home's (scope's) Hosts.
    pub fn hosts_id(&self, scope: &str) -> Option<String> {
        self.hosts(scope).map(|g| g.id.clone())
    }

    fn hosts(&self, scope: &str) -> Option<&Group> {
        self.by_id
            .values()
            .find(|g| g.home == scope && g.preset == Some(Preset::Hosts))
    }

    /// An id for a new group from `base`, free among every home's.
    fn fresh_id(&self, base: &str) -> String {
        if !self.by_id.contains_key(base) {
            return base.to_owned();
        }
        (2..1000)
            .map(|n| format!("{base}_{n}"))
            .find(|id| !self.by_id.contains_key(id))
            .unwrap_or_else(|| homesm_base::ids::new("g_"))
    }

    /// A person is gone from the installation.
    pub fn person_gone(&mut self, person: &str) {
        self.member.retain(|(_, p), _| p != person);
    }

    /// A person's membership in a home of a building ended.
    pub fn left_home(&mut self, home: &str, person: &str) {
        self.member.remove(&(home.to_owned(), person.to_owned()));
    }

    /// A home was removed, with its groups.
    pub fn home_removed(&mut self, home: &str) {
        self.by_id.retain(|_, g| g.home != home);
        self.member.retain(|(h, _), _| h != home);
    }
}

/// The home whose groups a request in `home` has: the first home in a
/// household, where people and their rights are the installation's; the
/// home itself in a building.
pub fn scope(m: &Model, home: &str) -> String {
    if m.building.on {
        home.to_owned()
    } else {
        FIRST_HOME.to_owned()
    }
}

/// The rights of several groups as one, the broader winning: the widest
/// right for the home, each place and each device; locks, alarms and garage
/// doors when any gives them; hours when every one has hours, and then
/// whenever any of them allows (none as soon as one has none); the home
/// network only when every one asks for it. `None` for no group.
pub fn together(list: &[&Rights]) -> Option<Rights> {
    let (first, rest) = list.split_first()?;
    let weekly = |r: &Rights| {
        r.valid
            .as_ref()
            .map(|v| v.weekly.clone())
            .filter(|w| !w.is_empty())
    };
    let mut r = (*first).clone();
    let mut hours = weekly(first);
    for g in rest {
        r.shared = match (r.shared, g.shared) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(r.home).max(b.unwrap_or(g.home))),
        };
        r.home = r.home.max(g.home);
        for (k, v) in &g.places {
            let e = r.places.entry(k.clone()).or_insert(*v);
            *e = (*e).max(*v);
        }
        for (k, v) in &g.devices {
            let e = r.devices.entry(k.clone()).or_insert(*v);
            *e = (*e).max(*v);
        }
        r.protected_kinds = r.protected_kinds || g.protected_kinds;
        r.home_network_only = r.home_network_only && g.home_network_only;
        // Chat's `with` is the one limit that holds when any group sets it.
        r.chat = crate::chat::rights::join(r.chat.as_ref(), g.chat.as_ref());
        hours = match (hours, weekly(g)) {
            (Some(mut a), Some(b)) => {
                for p in b {
                    if !a.contains(&p) {
                        a.push(p);
                    }
                }
                Some(a)
            }
            _ => None,
        };
    }
    r.valid = hours.map(|weekly| crate::hours::Validity {
        weekly,
        ..Default::default()
    });
    Some(r)
}

/// A group's rights as they count: a ready-made group's chat is the
/// core's default while it has none written (`chat::rights::of_group`).
pub fn counted(groups: &Groups, g: &Group) -> Rights {
    let mut r = g.rights.clone();
    r.chat = crate::chat::rights::of_group(groups, g);
    r
}

/// The rights of a person's groups among a home's as one ([`together`]):
/// those they are in directly and every group around them.
pub fn of_person(groups: &Groups, scope: &str, person: &str) -> Option<Rights> {
    let list: Vec<Rights> = groups
        .all_of(scope, person)
        .iter()
        .map(|g| counted(groups, g))
        .collect();
    together(&list.iter().collect::<Vec<_>>())
}

/// The rights of these groups and every group around them as one: what
/// someone in exactly these has from them.
pub fn rights_of(groups: &Groups, ids: &[String]) -> Option<Rights> {
    let list: Vec<Rights> = groups
        .with_above(ids)
        .iter()
        .map(|g| counted(groups, g))
        .collect();
    together(&list.iter().collect::<Vec<_>>())
}

/// How presence counts someone in these groups: living here when any of
/// them or the groups around them says so; `None` for no group.
fn role_of(groups: &Groups, ids: &[String]) -> Option<Role> {
    let list = groups.with_above(ids);
    if list.iter().any(|g| g.role == Role::Resident) {
        return Some(Role::Resident);
    }
    list.first().map(|g| g.role)
}

/// What someone has with their groups: the groups' rights together and
/// their own; none for a person without a sign-in.
pub fn effective(own: &Rights, group: Option<&Rights>, signs_in: bool) -> Rights {
    match group {
        Some(g) if signs_in => own.joined(g),
        _ => own.clone(),
    }
}

/// Works out what everyone has with their group, and how presence counts
/// them. The model only: [`changed`] tells the rest.
pub fn apply(m: &mut Model) {
    let Model {
        people,
        building,
        groups,
        presence,
        ..
    } = m;
    if building.on {
        for p in people.values_mut() {
            p.rights = p.own.clone();
        }
        for ((home, person), x) in building.members.iter_mut() {
            let signs = people.get(person).is_some_and(|p| p.user.is_some());
            x.rights = effective(&x.own, of_person(groups, home, person).as_ref(), signs);
            crate::chat::rights::settle(&mut x.rights, groups, home, signs);
        }
    } else {
        for p in people.values_mut() {
            p.rights = effective(
                &p.own,
                of_person(groups, FIRST_HOME, &p.id).as_ref(),
                p.user.is_some(),
            );
            crate::chat::rights::settle(&mut p.rights, groups, FIRST_HOME, p.user.is_some());
        }
    }
    // Someone lives here when any of their groups, or a group around one,
    // says so.
    let mut all: BTreeMap<String, Role> = BTreeMap::new();
    let mut by_home: BTreeMap<String, BTreeMap<String, Role>> = BTreeMap::new();
    for ((home, person), ids) in &groups.member {
        let ids: Vec<String> = ids.iter().cloned().collect();
        let Some(role) = role_of(groups, &ids) else {
            continue;
        };
        if building.on {
            by_home
                .entry(home.clone())
                .or_default()
                .insert(person.clone(), role);
        } else if home == FIRST_HOME {
            all.insert(person.clone(), role);
        }
    }
    presence.set_group_roles(all, by_home);
}

/// After a change of groups, of who is in one or of someone's own rights:
/// everyone's rights and presence again, sessions and event connections
/// judged again, and the pages that show groups, people and the household
/// told.
pub fn changed(core: &Arc<Core>) {
    let (homes, scopes) = {
        let mut m = lock(&core.model);
        let before = m.presence.group_roles();
        apply(&mut m);
        let after = m.presence.group_roles();
        let homes: Vec<String> = m
            .presence
            .homes
            .keys()
            .filter(|h| before.get(*h) != after.get(*h))
            .cloned()
            .collect();
        let scopes: Vec<String> = if m.building.on {
            m.homes().iter().map(|h| h.id.clone()).collect()
        } else {
            vec![FIRST_HOME.to_owned()]
        };
        (homes, scopes)
    };
    crate::presence::roles_changed(core, &homes);
    core.access_changed();
    // Chat's conversations follow their people (nothing without chat).
    crate::chat::members::people_changed(core);
    // Rules that tell a group of people are checked again: a group removed
    // is a problem of theirs (docs/contracts/rules.md, `notify`). A step
    // that waits for answers a group gives looks again at who may answer.
    crate::automation::recheck(core);
    crate::automation::people_groups_changed(core);
    for s in scopes {
        core.bus.send(Topic::Groups { home: s.clone() }, Json::Null);
        // Presets given to groups follow who is in them.
        crate::menus::changed(core, &s, None);
    }
}

// ------------------------------------------------------------------ storage

/// Reads the groups and who is in which.
pub fn load(conn: &Connection) -> Result<Groups, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut g = Groups::default();
    let mut st = conn
        .prepare("SELECT id, home, preset, name, rights, role, made, parent FROM person_group")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ),
                (
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ),
            ))
        })
        .map_err(e)?;
    for ((id, home, preset, name), (rights, role, made, parent)) in rows.flatten() {
        g.by_id.insert(
            id.clone(),
            Group {
                id,
                home,
                preset: preset.as_deref().and_then(Preset::parse),
                name,
                rights: serde_json::from_str(&rights).unwrap_or_default(),
                role: crate::presence::role_of(&role).unwrap_or(Role::Visitor),
                made,
                parent,
            },
        );
    }
    // A parent that is gone, of another home or the group itself puts a
    // group at the top; `above` stops at a loop and at four levels.
    let bad: Vec<String> = g
        .by_id
        .values()
        .filter(|x| {
            x.parent
                .as_deref()
                .is_some_and(|p| p == x.id || g.by_id.get(p).is_none_or(|pg| pg.home != x.home))
        })
        .map(|x| x.id.clone())
        .collect();
    for id in bad {
        if let Some(x) = g.by_id.get_mut(&id) {
            x.parent = None;
        }
    }
    let mut st = conn
        .prepare("SELECT home, person, grp FROM group_member")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(e)?;
    for (home, person, grp) in rows.flatten() {
        if g.by_id.contains_key(&grp) {
            g.member.entry((home, person)).or_default().insert(grp);
        }
    }
    Ok(g)
}

fn write(conn: &Connection, g: &Group) -> Result<(), String> {
    conn.execute(
        "INSERT INTO person_group (id, home, preset, name, rights, role, made, parent) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET name = ?4, rights = ?5, role = ?6, parent = ?8",
        params![
            g.id,
            g.home,
            g.preset.map(Preset::as_str),
            g.name,
            serde_json::to_string(&g.rights).map_err(|e| e.to_string())?,
            crate::presence::role_str(g.role),
            g.made,
            g.parent,
        ],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Puts a person in exactly these groups of a home (none: in no group).
pub fn write_member(conn: &Connection, scope: &str, person: &str, groups: &[String]) -> Result<(), String> {
    conn.execute(
        "DELETE FROM group_member WHERE home = ?1 AND person = ?2",
        params![scope, person],
    )
    .map_err(|e| e.to_string())?;
    for g in groups {
        conn.execute(
            "INSERT OR REPLACE INTO group_member (home, person, grp) VALUES (?1, ?2, ?3)",
            params![scope, person, g],
        )
        .map_err(|e| e.to_string())?;
    }
    // The screen of a group they left is no longer theirs to follow.
    crate::screens::forget_left(conn, scope, person)
}

/// Every group and who is in which goes, when the installation's use
/// changes: each person's rights with their group's were written onto them
/// first.
pub fn forget_rows(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("DELETE FROM group_member; DELETE FROM person_group;")
        .map_err(|e| e.to_string())
}

/// The ready-made groups of every home that has no Hosts yet: in a
/// household the first home's, in a building each home's.
fn missing_presets(m: &Model) -> Vec<Group> {
    let scopes: Vec<String> = if m.building.on {
        m.homes().iter().map(|h| h.id.clone()).collect()
    } else if m.is_home(FIRST_HOME) {
        vec![FIRST_HOME.to_owned()]
    } else {
        Vec::new()
    };
    let mut groups = m.groups.clone();
    let mut out = Vec::new();
    let now = now_ms();
    for s in scopes {
        if groups.hosts(&s).is_some() {
            continue;
        }
        for p in Preset::ALL {
            let base = if s == FIRST_HOME {
                format!("g_{}", p.as_str())
            } else {
                format!("g_{}_{}", p.as_str(), s.strip_prefix("p_").unwrap_or(&s))
            };
            let g = Group {
                id: groups.fresh_id(&base),
                home: s.clone(),
                preset: Some(p),
                name: None,
                rights: p.rights(),
                role: p.role(),
                made: now,
                parent: None,
            };
            groups.by_id.insert(g.id.clone(), g.clone());
            out.push(g);
        }
    }
    out
}

/// At start, on the writer thread: the ready-made groups of a home that
/// has none, written.
pub fn load_presets(conn: &Connection, m: &mut Model) -> Result<(), String> {
    for g in missing_presets(m) {
        write(conn, &g)?;
        m.groups.by_id.insert(g.id.clone(), g);
    }
    Ok(())
}

/// Makes the ready-made groups of a home that has none (after the first
/// run, a home added, the installation's use changed), and works everyone's
/// rights out again.
pub async fn settle(core: &Arc<Core>) -> Result<(), ApiError> {
    let new = missing_presets(&lock(&core.model));
    if !new.is_empty() {
        let rows = new.clone();
        core.db
            .call(move |dbs| {
                for g in &rows {
                    write(&dbs.home, g)?;
                }
                Ok(())
            })
            .await?;
        let mut m = lock(&core.model);
        for g in new {
            m.groups.by_id.insert(g.id.clone(), g);
        }
    }
    changed(core);
    Ok(())
}

/// The first run of a household: its first administrator is one of its
/// Hosts.
pub async fn first_host(core: &Arc<Core>, person: &str) -> Result<(), ApiError> {
    let Some(hosts) = lock(&core.model).groups.hosts(FIRST_HOME).map(|g| g.id.clone()) else {
        return Ok(());
    };
    let (p, g) = (person.to_owned(), hosts.clone());
    core.db
        .call(move |dbs| write_member(&dbs.home, FIRST_HOME, &p, &[g]))
        .await?;
    lock(&core.model).groups.set(FIRST_HOME, person, &[hosts]);
    changed(core);
    Ok(())
}

/// A group as one version for the record of changes.
pub fn snap(conn: &Connection, id: &str) -> Option<Json> {
    conn.query_row(
        "SELECT preset, name, rights, role, parent FROM person_group WHERE id = ?1",
        [id],
        |r| {
            let mut v = json!({
                "format": crate::changes::FORMAT,
                "rights": serde_json::from_str::<Json>(&r.get::<_, String>(2)?).unwrap_or_else(|_| json!({ "home": "none" })),
                "role": r.get::<_, String>(3)?,
            });
            if let Some(p) = r.get::<_, Option<String>>(0)? {
                v["preset"] = json!(p);
            }
            if let Some(n) = r.get::<_, Option<String>>(1)? {
                v["name"] = json!(n);
            }
            if let Some(p) = r.get::<_, Option<String>>(4)? {
                v["parent"] = json!(p);
            }
            Ok(v)
        },
    )
    .ok()
}

/// A household person's groups, for their version in the record of
/// changes; in a building none (a membership's changes keep no versions).
/// Read twice for every change of a person: prepared once,
/// and sorted here, since SQLite prepares a statement of one table with an
/// `ORDER BY` and a term `= ?N` again at each use from the cache
/// (`chat::store::members` says why).
pub fn member_in_db(conn: &Connection, person: &str) -> Vec<String> {
    let building = crate::db::row_cached(conn, "SELECT value FROM meta WHERE key = 'use'", [], |r| {
        r.get::<_, String>(0)
    })
    .is_ok_and(|u| u == "building");
    if building {
        return Vec::new();
    }
    let Ok(mut st) = conn.prepare_cached("SELECT grp FROM group_member WHERE home = ?1 AND person = ?2")
    else {
        return Vec::new();
    };
    let mut list: Vec<String> = st
        .query_map(params![FIRST_HOME, person], |r| r.get::<_, String>(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    list.sort();
    list
}

// ------------------------------------------------------------------ checks

/// A group's rights as the API takes them: weekly hours only, at most
/// [`crate::model::MAX_DEVICE_RIGHTS`] devices, in a building only the
/// home's places and devices.
fn check_rights(m: &Model, scope: &str, r: &Rights) -> Result<(), ApiError> {
    if r.devices.len() > crate::model::MAX_DEVICE_RIGHTS {
        return Err(ApiError::invalid(
            "/rights/devices",
            format!("at most {} devices", crate::model::MAX_DEVICE_RIGHTS),
        ));
    }
    if let Some(v) = &r.valid {
        if v.from.is_some() || v.until.is_some() {
            return Err(ApiError::invalid(
                "/rights/valid",
                "a group's hours are weekly; dates are each person's own",
            ));
        }
        v.check("/rights/valid")
            .map_err(|(field, msg)| ApiError::invalid(field, msg))?;
    }
    if m.building.on {
        if let Some(pl) = r.places.keys().find(|pl| m.place_home(pl) != Some(scope)) {
            return Err(ApiError::invalid(
                format!("/rights/places/{pl}"),
                "not a place of this home",
            ));
        }
        if let Some(d) = r.devices.keys().find(|d| m.device_home(d) != Some(scope)) {
            return Err(ApiError::invalid(
                format!("/rights/devices/{d}"),
                "not a device of this home",
            ));
        }
    }
    crate::chat::rights::check(m, scope, r, "/rights")
}

fn check_name(s: &str) -> Result<String, ApiError> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > MAX_NAME {
        return Err(ApiError::invalid(
            "/name",
            format!("a name of 1 to {MAX_NAME} characters is needed"),
        ));
    }
    Ok(t.to_owned())
}

/// How many of a home's people would administer it, and how many of them
/// at all hours, with the groups `groups` and the own rights `own` in place
/// of theirs.
fn admins_with(m: &Model, scope: &str, groups: &Groups, own: &BTreeMap<String, Rights>) -> (usize, usize) {
    let eff = |mine: &Rights, signs: bool, person: &str| {
        let mine = own.get(person).unwrap_or(mine);
        effective(mine, of_person(groups, scope, person).as_ref(), signs)
    };
    let list: Vec<Rights> = if m.building.on {
        m.building
            .members
            .iter()
            .filter(|((h, _), _)| h == scope)
            .map(|((_, p), x)| eff(&x.own, m.people.get(p).is_some_and(|q| q.user.is_some()), p))
            .collect()
    } else {
        m.people
            .values()
            .map(|p| eff(&p.own, p.user.is_some(), &p.id))
            .collect()
    };
    (
        list.iter().filter(|r| r.is_admin()).count(),
        list.iter().filter(|r| r.is_admin() && r.valid.is_none()).count(),
    )
}

/// Refuses a change of groups that would leave the home without an
/// administrator at all hours: a household always; in a building an
/// occupied flat, as for its members' own rights. `groups` and `own` are
/// what would be.
fn keeps_admin(
    m: &Model,
    scope: &str,
    groups: &Groups,
    own: &BTreeMap<String, Rights>,
) -> Result<(), ApiError> {
    if m.building.on {
        let flat = m.building.kind(scope) == crate::building::Kind::Residence;
        if flat && m.building.occupied(scope) && admins_with(m, scope, groups, own).1 == 0 {
            return Err(ApiError::conflict(
                "an occupied flat keeps an administrator at all hours",
            ));
        }
        return Ok(());
    }
    let (any, at_all_hours) = admins_with(m, scope, groups, own);
    if any == 0 {
        return Err(ApiError::conflict("the home needs at least one administrator"));
    }
    if at_all_hours == 0 {
        return Err(ApiError::conflict(
            "the home needs at least one administrator at all hours",
        ));
    }
    Ok(())
}

/// Refuses a change of groups that would leave Hosts with nobody in it,
/// directly or through a group inside it, when someone is in it now.
fn keeps_hosts(m: &Model, scope: &str, after: &Groups) -> Result<(), ApiError> {
    let Some(hosts) = m.groups.hosts(scope) else {
        return Ok(());
    };
    if !m.groups.everyone_in(&hosts.id).is_empty() && after.everyone_in(&hosts.id).is_empty() {
        return Err(ApiError::conflict(
            "the last person in Hosts stays in it: put someone else in Hosts first",
        ));
    }
    Ok(())
}

/// Refuses taking the last person in Hosts out of it, or removing them.
/// `to`: the groups they would be in from now on (none, or gone: empty).
pub fn keeps_a_host(m: &Model, scope: &str, person: &str, to: &[String]) -> Result<(), ApiError> {
    let mut after = m.groups.clone();
    after.set(scope, person, to);
    keeps_hosts(m, scope, &after)
}

/// Where a group may go: inside `parent`, a group of the same home, never
/// itself or a group inside it (`id`: the group that moves, `None` for a
/// new one), and with the groups inside it no deeper than [`MAX_LEVELS`].
fn check_parent(groups: &Groups, scope: &str, id: Option<&str>, parent: &str) -> Result<(), ApiError> {
    if !groups.by_id.get(parent).is_some_and(|g| g.home == scope) {
        return Err(ApiError::invalid(
            "/parent",
            format!("{parent} is not a group of this home"),
        ));
    }
    if let Some(id) = id
        && (parent == id || groups.above(parent).iter().any(|g| g.id == id))
    {
        return Err(ApiError::invalid(
            "/parent",
            "a group never sits inside itself or a group inside it",
        ));
    }
    let height = id.map_or(1, |i| groups.height(i));
    if groups.level(parent) + height > MAX_LEVELS {
        return Err(ApiError::invalid(
            "/parent",
            format!("groups sit at most {MAX_LEVELS} levels deep, the groups inside this one counted"),
        ));
    }
    Ok(())
}

/// A group of a request's home by its id, as an asked-for `group`.
pub fn check_group(m: &Model, home: &str, group: &str) -> Result<(), ApiError> {
    let s = scope(m, home);
    match m.groups.by_id.get(group) {
        Some(g) if g.home == s => Ok(()),
        _ => Err(ApiError::invalid(
            "/groups",
            format!("{group} is not a group of this home"),
        )),
    }
}

/// The groups a person is asked to be in: each one of the home, each once,
/// in the order the home lists them.
pub fn check_groups(m: &Model, home: &str, list: &[String]) -> Result<Vec<String>, ApiError> {
    for g in list {
        check_group(m, home, g)?;
    }
    let s = scope(m, home);
    Ok(m.groups
        .in_scope(&s)
        .into_iter()
        .filter(|g| list.contains(&g.id))
        .map(|g| g.id.clone())
        .collect())
}

/// What someone keeps as their own when their group is removed: the
/// group's rights with their own, its home network only, its weekly hours
/// within their own. Someone whose hours never meet the group's keeps no
/// rights. More than the weekly periods a person may have is refused.
pub fn removal_own(own: &Rights, group: &Rights) -> Result<Rights, String> {
    let mut r = own.joined(group);
    let Some(v) = r.valid.as_mut() else {
        return Ok(r);
    };
    let gw = std::mem::take(&mut v.group_weekly);
    if gw.is_empty() {
        return Ok(r);
    }
    match crate::hours::intersect(&v.weekly, &gw) {
        Some(w) if w.len() > crate::hours::MAX_PERIODS => Err(format!(
            "their hours and the group's together make more than {} weekly periods",
            crate::hours::MAX_PERIODS
        )),
        Some(w) => {
            v.weekly = w;
            Ok(r)
        }
        None => Ok(Rights {
            home: Right::None,
            valid: own.valid.clone(),
            home_network_only: r.home_network_only,
            ..Default::default()
        }),
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/people/groups", get(list).post(add))
        .route("/people/groups/{id}", get(one).patch(change).delete(remove))
}

/// A group as the API's `Group`; its people for administrators.
fn group_json(m: &Model, g: &Group, people: bool) -> Json {
    // A ready-made group shows the core's chat for it as its own.
    let mut v = json!({
        "id": g.id, "name": g.name, "rights": counted(&m.groups, g), "role": crate::presence::role_str(g.role),
    });
    if let Some(p) = g.preset {
        v["preset"] = json!(p.as_str());
    }
    if let Some(p) = &g.parent {
        v["parent"] = json!(p);
    }
    if let Some(e) = rights_of(&m.groups, std::slice::from_ref(&g.id)) {
        v["effective"] = json!(e);
    }
    if people {
        v["people"] = json!(m.groups.people_of(&g.id));
    }
    v
}

/// The groups as the asker may see them: every one for an administrator,
/// else those they are in, directly or through a group inside one.
pub fn list_json(m: &Model, p: &Principal) -> Json {
    let s = scope(m, &p.home);
    if p.is_admin() {
        return json!(
            m.groups
                .in_scope(&s)
                .into_iter()
                .map(|g| group_json(m, g, true))
                .collect::<Vec<_>>()
        );
    }
    json!(
        m.groups
            .all_of(&s, &p.person)
            .into_iter()
            .map(|g| group_json(m, g, false))
            .collect::<Vec<_>>()
    )
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    ok(list_json(&lock(&core.model), &p))
}

/// A group of the request's home.
fn find<'a>(m: &'a Model, p: &Principal, id: &str) -> Result<&'a Group, ApiError> {
    let s = scope(m, &p.home);
    m.groups
        .by_id
        .get(id)
        .filter(|g| g.home == s)
        .ok_or_else(|| ApiError::not_found("group"))
}

async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let m = lock(&core.model);
    let g = find(&m, &p, &id)?;
    if p.is_admin() {
        return ok(group_json(&m, g, true));
    }
    if m.groups.all_of(&g.home, &p.person).iter().any(|x| x.id == g.id) {
        return ok(group_json(&m, g, false));
    }
    Err(ApiError::not_found("group"))
}

fn role_in(v: Option<&str>) -> Result<Option<Role>, ApiError> {
    v.map(|r| crate::presence::role_of(r).ok_or_else(|| ApiError::invalid("/role", "resident or visitor")))
        .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupNew {
    name: String,
    parent: Option<String>,
    rights: Option<Rights>,
    role: Option<String>,
}

async fn add(State(core): St, Auth(p): Auth, Body(b): Body<GroupNew>) -> R {
    p.need_admin()?;
    let name = check_name(&b.name)?;
    let role = role_in(b.role.as_deref())?;
    let g = {
        let m = lock(&core.model);
        let s = scope(&m, &p.home);
        if let Some(pa) = &b.parent {
            check_parent(&m.groups, &s, None, pa)?;
        }
        // Inside another group: the hours and the home network only that
        // hold there, and its people counted as there, unless given.
        let around = b
            .parent
            .as_ref()
            .and_then(|pa| rights_of(&m.groups, std::slice::from_ref(pa)));
        let rights = b.rights.clone().unwrap_or_else(|| Rights {
            home: Right::None,
            valid: around.as_ref().and_then(|r| r.valid.clone()),
            home_network_only: around.as_ref().is_some_and(|r| r.home_network_only),
            ..Default::default()
        });
        check_rights(&m, &s, &rights)?;
        if m.groups.in_scope(&s).len() >= MAX_GROUPS {
            return Err(ApiError::limit_reached(
                Limit::Groups,
                format!("a home has at most {MAX_GROUPS} groups of people"),
            ));
        }
        let slug = homesm_base::ids::slug(&name, 30);
        let id = if slug.is_empty() {
            homesm_base::ids::new("g_")
        } else {
            m.groups.fresh_id(&format!("g_{slug}"))
        };
        // Someone whose rights have hours visits, as a person does.
        let visits = rights.valid.is_some();
        let there = b
            .parent
            .as_ref()
            .and_then(|pa| role_of(&m.groups, std::slice::from_ref(pa)));
        Group {
            id,
            home: s,
            preset: None,
            name: Some(name),
            role: role
                .or(there)
                .unwrap_or(if visits { Role::Visitor } else { Role::Resident }),
            rights,
            made: now_ms(),
            parent: b.parent.clone(),
        }
    };
    let (row, by) = (g.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            write(&dbs.home, &row)?;
            crate::changes::record(&dbs.home, Some(&by), "group.added", &row.id, None)
        })
        .await?;
    lock(&core.model).groups.by_id.insert(g.id.clone(), g.clone());
    changed(&core);
    let m = lock(&core.model);
    created(group_json(&m, &g, true))
}

/// `null` as `Some(None)`, a value as `Some(Some(_))`, left out as `None`.
pub fn some_or_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupChange {
    #[serde(default, deserialize_with = "some_or_null")]
    name: Option<Option<String>>,
    rights: Option<Rights>,
    role: Option<String>,
    #[serde(default, deserialize_with = "some_or_null")]
    parent: Option<Option<String>>,
}

async fn change(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<GroupChange>) -> R {
    p.need_admin()?;
    let role = role_in(b.role.as_deref())?;
    let next = {
        let m = lock(&core.model);
        let g = find(&m, &p, &id)?;
        let mut next = g.clone();
        match &b.name {
            Some(Some(n)) => next.name = Some(check_name(n)?),
            Some(None) if g.preset.is_some() => next.name = None,
            Some(None) => return Err(ApiError::invalid("/name", "a group of one's own keeps a name")),
            None => {}
        }
        if let Some(r) = &b.rights {
            check_rights(&m, &g.home, r)?;
            next.rights = r.clone();
            // A ready-made group's chat right that is its default is not
            // stored: a page that hands back what the group's answer showed
            // writes nothing for chat.
            next.rights.chat =
                crate::chat::rights::to_store(&m.groups, &g.home, g.preset, next.rights.chat.take());
        }
        if let Some(r) = role {
            next.role = r;
        }
        if let Some(to) = &b.parent {
            if let Some(pa) = to {
                check_parent(&m.groups, &g.home, Some(&g.id), pa)?;
            }
            next.parent = to.clone();
        }
        // What everyone would have: the home keeps an administrator at all
        // hours, and Hosts someone in it.
        if next.rights != g.rights || next.parent != g.parent {
            let mut after = m.groups.clone();
            after.by_id.insert(next.id.clone(), next.clone());
            keeps_admin(&m, &g.home, &after, &BTreeMap::new())?;
            keeps_hosts(&m, &g.home, &after)?;
        }
        next
    };
    let (row, by) = (next.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &row.id);
            write(&dbs.home, &row)?;
            crate::changes::record(&dbs.home, Some(&by), "group.changed", &row.id, before)
        })
        .await?;
    let renamed = lock(&core.model)
        .groups
        .by_id
        .insert(next.id.clone(), next.clone())
        .is_some_and(|was| was.name != next.name);
    changed(&core);
    // Open pages of the conversations it is a member of show its new name.
    if renamed {
        crate::chat::members::renamed(&core, crate::chat::members::Named::Group, &next.id);
    }
    let m = lock(&core.model);
    ok(group_json(&m, &next, true))
}

/// What removing a group does, worked out before anything is written.
#[derive(Debug)]
struct Removal {
    group: Group,
    /// Its own people, each with what they keep as their own rights and
    /// the groups they are in directly from then on.
    people: Vec<(String, Rights, Vec<String>)>,
    /// The groups right inside it, a level up, with its rights and its
    /// living here added to theirs.
    children: Vec<Group>,
}

/// Works out removing `g`: its people keep what it gave them as their own
/// and go into the group around it; the groups inside it move up a level
/// with its rights joined to theirs, so that nobody gains or loses
/// anything. Refused where that would make more than the hours or devices
/// rights hold, or leave the home without an administrator at all hours.
fn removal(m: &Model, g: &Group) -> Result<Removal, ApiError> {
    let mut after = m.groups.clone();
    // What it gives as it counts: a ready-made group's chat too, whose
    // `with` no longer names the group itself.
    let mut gives = counted(&m.groups, g);
    let unnamed = |r: &mut Rights| {
        if let Some(w) = r.chat.as_mut().and_then(|c| c.with.as_mut()) {
            w.retain(|x| *x != g.id);
        }
    };
    unnamed(&mut gives);
    let mut own: BTreeMap<String, Rights> = BTreeMap::new();
    let mut people = Vec::new();
    for person in m.groups.people_of(&g.id) {
        let mine = if m.building.on {
            m.building.membership(&g.home, &person).map(|x| x.own.clone())
        } else {
            m.people.get(&person).map(|x| x.own.clone())
        };
        let Some(mine) = mine else { continue };
        let name = m.people.get(&person).map_or(person.as_str(), |x| x.name.as_str());
        let signs = m.people.get(&person).is_some_and(|x| x.user.is_some());
        let mut keep = if signs {
            removal_own(&mine, &gives)
                .map_err(|e| ApiError::conflict(format!("{name}: {e}; make their hours simpler first")))?
        } else {
            mine
        };
        unnamed(&mut keep);
        let mut ids: Vec<String> = m
            .groups
            .ids_of(&g.home, &person)
            .into_iter()
            .filter(|x| *x != g.id)
            .collect();
        if let Some(pa) = &g.parent
            && !ids.contains(pa)
        {
            ids.push(pa.clone());
        }
        after.set(&g.home, &person, &ids);
        own.insert(person.clone(), keep.clone());
        people.push((person, keep, ids));
    }
    let mut children = Vec::new();
    for c in m.groups.children(&g.id) {
        let mut next = c.clone();
        next.parent = g.parent.clone();
        next.rights = together(&[&counted(&m.groups, c), &gives]).unwrap_or_else(|| c.rights.clone());
        unnamed(&mut next.rights);
        if g.role == Role::Resident {
            next.role = Role::Resident;
        }
        let name = c.name.clone().unwrap_or_else(|| c.id.clone());
        if next.rights.devices.len() > crate::model::MAX_DEVICE_RIGHTS {
            return Err(ApiError::conflict(format!(
                "{name}: its rights and the removed group's together name more than {} devices; give fewer first",
                crate::model::MAX_DEVICE_RIGHTS
            )));
        }
        if next
            .rights
            .valid
            .as_ref()
            .is_some_and(|v| v.weekly.len() > crate::hours::MAX_PERIODS)
        {
            return Err(ApiError::conflict(format!(
                "{name}: its hours and the removed group's together make more than {} weekly periods; make them simpler first",
                crate::hours::MAX_PERIODS
            )));
        }
        after.by_id.insert(next.id.clone(), next.clone());
        children.push(next);
    }
    after.by_id.remove(&g.id);
    keeps_admin(m, &g.home, &after, &own)?;
    keeps_hosts(m, &g.home, &after)?;
    Ok(Removal {
        group: g.clone(),
        people,
        children,
    })
}

async fn remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    let plan = {
        let m = lock(&core.model);
        let g = find(&m, &p, &id)?.clone();
        if g.preset == Some(Preset::Hosts) {
            return Err(ApiError::conflict("Hosts is never removed"));
        }
        removal(&m, &g)?
    };
    let building = lock(&core.model).building.on;
    let (rows, kids, gid, home, by) = (
        plan.people.clone(),
        plan.children.clone(),
        plan.group.id.clone(),
        plan.group.home.clone(),
        p.person.clone(),
    );
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            for (person, r, ids) in &rows {
                let before = crate::changes::snap(&tx, "person", person);
                let doc = serde_json::to_string(r).map_err(|e| e.to_string())?;
                if building {
                    tx.execute(
                        "UPDATE membership SET rights = ?1 WHERE home = ?2 AND person = ?3",
                        params![doc, home, person],
                    )
                    .map_err(|e| e.to_string())?;
                } else {
                    tx.execute(
                        "UPDATE person SET rights = ?1 WHERE id = ?2",
                        params![doc, person],
                    )
                    .map_err(|e| e.to_string())?;
                }
                write_member(&tx, &home, person, ids)?;
                crate::changes::record(&tx, Some(&by), "person.group_removed", person, before)?;
            }
            for c in &kids {
                let before = snap(&tx, &c.id);
                write(&tx, c)?;
                crate::changes::record(&tx, Some(&by), "group.parent_removed", &c.id, before)?;
            }
            let before = snap(&tx, &gid);
            crate::screens::group_removed(&tx, &gid)?;
            tx.execute("DELETE FROM person_group WHERE id = ?1", params![gid])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&tx, Some(&by), "group.removed", &gid, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        let g = &plan.group;
        for (person, r, ids) in plan.people {
            if building {
                if let Some(x) = m.building.members.get_mut(&(g.home.clone(), person.clone())) {
                    x.own = r;
                }
            } else if let Some(x) = m.people.get_mut(&person) {
                x.own = r;
            }
            m.groups.set(&g.home, &person, &ids);
        }
        for c in plan.children {
            m.groups.by_id.insert(c.id.clone(), c);
        }
        m.groups.by_id.remove(&g.id);
        m.menus.group_gone(&g.id);
    }
    changed(&core);
    no_content()
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_nested;
