//! The people of a home as chat's members are worked out from them
//! (docs/contracts/api.md, "Chat kept in HomeSM", "Members"): who of the
//! home has chat, with their `Rights.chat` and the groups they are in,
//! who lives here (`residents`), and the people of each group. Made from
//! the model, once for each change of people, groups and rights, and handed
//! to the writer, which applies it to the conversations of the home's chat
//! file when they differ ([`super::members`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::model::Model;

use super::rights::{self, Chat};

/// One person of the home who has chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Someone {
    pub chat: Chat,
    /// The groups of the home they are in, directly or through a group
    /// inside one (`Groups::all_of`): whom a `with` names, and which groups
    /// they may see.
    pub groups: BTreeSet<String>,
    /// Whether they live here, as presence counts them: `residents`.
    pub lives_here: bool,
    /// In a building: since when they are a member of the home, ms; the one
    /// who came to live here later is the one left out of Family when each
    /// leaves the other out.
    pub since: Option<i64>,
}

impl Someone {
    /// Whether they may see a group: an administrator of the home sees every
    /// one of it, anyone else those they are in.
    pub fn sees(&self, group: &str) -> bool {
        self.chat.admin || self.groups.contains(group)
    }
}

/// The people of a home as chat sees them, at one version of the home's
/// people, groups and rights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roster {
    /// Which change of people it was made after (`Chat::version`).
    pub version: u64,
    /// A flat of a building: its smaller limits.
    pub flat: bool,
    /// The people of the home who have chat: at most the home's people.
    pub people: BTreeMap<String, Someone>,
    /// The people of the home without chat: `Rights.chat` `none`, or no
    /// sign-in.
    pub without: BTreeSet<String>,
    /// Each group of the home: its people who have chat, groups inside it
    /// included; at most the home's 32 groups.
    pub groups: BTreeMap<String, BTreeSet<String>>,
}

impl Roster {
    /// The roster of a home now.
    pub fn of(m: &Model, home: &str, version: u64) -> Roster {
        let scope = crate::groups::scope(m, home);
        let mut r = Roster {
            version,
            flat: m.building.on && m.building.kind(home) == crate::building::Kind::Residence,
            ..Default::default()
        };
        for id in m.people.keys() {
            if m.building.on && m.building.membership(home, id).is_none() {
                continue;
            }
            let chat = rights::of(m, home, id);
            if !chat.has_chat() {
                r.without.insert(id.clone());
                continue;
            }
            r.people.insert(
                id.clone(),
                Someone {
                    chat,
                    groups: m
                        .groups
                        .all_of(&scope, id)
                        .into_iter()
                        .map(|g| g.id.clone())
                        .collect(),
                    lives_here: crate::presence::lives_here(m, home, id),
                    since: m.building.membership(home, id).map(|x| x.since),
                },
            );
        }
        for g in m.groups.in_scope(&scope) {
            let people = m
                .groups
                .everyone_in(&g.id)
                .into_iter()
                .filter(|p| r.people.contains_key(p))
                .collect();
            r.groups.insert(g.id.clone(), people);
        }
        r
    }

    /// Whether two people of the home who have chat may be in one
    /// conversation: neither one's `with` leaves the other out
    /// (`rights::may_talk`).
    pub fn may_talk(&self, a: &str, b: &str) -> bool {
        match (self.people.get(a), self.people.get(b)) {
            (Some(x), Some(y)) => {
                !rights::leaves_out(&x.chat, &y.chat, &y.groups)
                    && !rights::leaves_out(&y.chat, &x.chat, &x.groups)
            }
            _ => false,
        }
    }

    /// Whether `a`'s list leaves `b` out.
    pub fn leaves_out(&self, a: &str, b: &str) -> bool {
        match (self.people.get(a), self.people.get(b)) {
            (Some(x), Some(y)) => rights::leaves_out(&x.chat, &y.chat, &y.groups),
            _ => true,
        }
    }

    /// Whether two people may have a direct conversation: they may talk, or
    /// one of them is an administrator of the home, with whom anyone who
    /// has chat may start one whatever `with` says.
    pub fn may_be_direct(&self, a: &str, b: &str) -> bool {
        self.may_talk(a, b)
            || [a, b]
                .iter()
                .any(|x| self.people.get(*x).is_some_and(|s| s.chat.admin))
    }

    /// The people who live here and have chat: `residents`.
    pub fn residents(&self) -> impl Iterator<Item = &String> {
        self.people.iter().filter(|(_, s)| s.lives_here).map(|(id, _)| id)
    }

    /// Whether a person of the home is gone for chat: not of the home, or
    /// without a sign-in, or without chat.
    pub fn has(&self, person: &str) -> bool {
        self.people.contains_key(person)
    }

    /// Whether a person of the home who has chat lives here now.
    pub fn lives_here(&self, person: &str) -> bool {
        self.people.get(person).is_some_and(|s| s.lives_here)
    }
}

/// The roster of a home: the one held while chat is on, made again after a
/// change of people; a new one while chat is off, when nothing is held.
pub fn get(m: &mut Model, home: &str) -> Arc<Roster> {
    let version = m.chat.version;
    if let Some(r) = m
        .chat
        .homes
        .get(home)
        .and_then(|h| h.live.as_ref())
        .and_then(|l| l.roster.clone())
        .filter(|r| r.version == version)
    {
        return r;
    }
    let r = Arc::new(Roster::of(m, home, version));
    if let Some(l) = m.chat.homes.get_mut(home).and_then(|h| h.live.as_mut()) {
        l.roster = Some(r.clone());
    }
    r
}
