//! Energy per room (`include=rooms` of `GET /energy`; docs/contracts/api.md,
//! "Energy"; architecture.md, "Energy"): the figures the answer worked out
//! for each part, grouped by the place its device is in and every place
//! around it (`Model::place_chain`), so a floor holds its rooms and a room's
//! figures always agree with its parts': the same hours at the same prices.
//! The parts in no room have a row of their own; the grid and home parts
//! are in no room.
//!
//! Who sees what: the answer holds only the parts the person may see, so a
//! part they may not see is in no room. A room given to one person (a place
//! named in the own rights of exactly one person who lives in the home, and
//! in no group's, as a child's own room is given on their page; visitors
//! given it too leave it theirs) names its parts only to that person and to
//! administrators; anyone else gets them in its totals, and in those of the
//! places inside and above it, as a count (`hidden_parts`). The answer's
//! own `parts` leave them out by the same rule ([`Snapshot::named`]).
//!
//! What the grouping needs of the model is taken under its lock as a
//! [`Snapshot`]; the grouping itself, [`group`], reads nothing else.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value as Json, json};

use super::{Counted, MAX_PARTS, round};
use crate::api::Principal;
use crate::model::{Model, Right, Rights};

/// Rooms in one answer, the most costly first.
pub const MAX_ROOMS: usize = 500;

/// What the grouping needs of the model and the asker.
#[derive(Debug, Default, Clone)]
pub(super) struct Snapshot {
    /// The places each counted device is in, innermost first, the home left
    /// out: none for a device in no room.
    chains: HashMap<String, Vec<String>>,
    /// The counted devices whose parts are in their places' totals without
    /// a name: in a place given to someone else, for an asker who does not
    /// administer the home.
    unnamed: HashSet<String>,
    /// Whether the rooms were asked for (`include=rooms`).
    pub(super) rooms: bool,
}

impl Snapshot {
    /// Of the parts `counted`, for `p`; `rooms` when the rooms are asked
    /// for.
    pub(super) fn of(m: &Model, p: &Principal, counted: &[Counted], rooms: bool) -> Snapshot {
        let home = p.home.as_str();
        // A device's place when it is in a room: neither without a place
        // nor in the whole home.
        let room = |id: &str| {
            m.devices
                .get(id)
                .filter(|d| d.home == home && !d.in_no_room())
                .and_then(|d| d.place.clone())
        };
        let owners = owners_for(m, p);
        let mut s = Snapshot {
            rooms,
            ..Snapshot::default()
        };
        for c in counted {
            if s.chains.contains_key(&c.device) {
                continue;
            }
            // An energy-from-power helper with no room of its own is in the
            // room of the part whose power it counts.
            let counted = c.counts.as_ref().and_then(|(d, _)| room(d));
            let own = room(&c.device);
            let chain_of = |place: Option<String>| -> Vec<String> {
                place
                    .map(|x| {
                        m.place_chain(&x)
                            .into_iter()
                            .filter(|y| y != home && m.place_home(y) == Some(home))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let given = |chain: &[String]| {
                chain
                    .iter()
                    .any(|x| owners.get(x).is_some_and(|o| *o != p.person))
            };
            // Unnamed when either room is given to someone else: a helper
            // with a room of its own still names the device it counts.
            let other = own.is_some().then(|| chain_of(counted.clone()));
            let chain = chain_of(own.or(counted));
            if given(&chain) || other.as_deref().is_some_and(given) {
                s.unnamed.insert(c.device.clone());
            }
            s.chains.insert(c.device.clone(), chain);
        }
        s
    }

    /// The devices whose parts are not named to the asker, in order.
    pub(super) fn unnamed_sorted(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.unnamed.iter().map(String::as_str).collect();
        out.sort_unstable();
        out
    }

    /// Whether a device's parts are named to the asker.
    pub(super) fn named(&self, device: &str) -> bool {
        !self.unnamed.contains(device)
    }
}

/// Whether a device's parts are named to `p` by the rule of
/// [`Snapshot::named`], for a device in a place of its own (always on, which
/// names parts `/energy` may not count): not when its place, or one it is in,
/// is given to someone else, unless `p` administers the home.
pub(super) fn named_to<'a>(m: &'a Model, p: &'a Principal) -> impl Fn(&crate::model::DeviceRec) -> bool + 'a {
    let owners = owners_for(m, p);
    move |d| named_with(m, &owners, &p.person, d)
}

/// The rooms given to one person, for `p`: none for an administrator, to
/// whom every part is named.
pub(super) fn owners_for(m: &Model, p: &Principal) -> HashMap<String, String> {
    if p.is_admin() {
        HashMap::new()
    } else {
        own_rooms(m, &p.home)
    }
}

/// Whether `d` is named to `person`, given the rooms of [`owners_for`]:
/// in no room, or in no room given to someone else.
pub(super) fn named_with(
    m: &Model,
    owners: &HashMap<String, String>,
    person: &str,
    d: &crate::model::DeviceRec,
) -> bool {
    d.in_no_room()
        || d.place.as_ref().is_none_or(|place| {
            !m.place_chain(place)
                .iter()
                .any(|x| owners.get(x).is_some_and(|o| o != person))
        })
}

/// The places of `home` given to one person who lives there, with that
/// person: named, above `none`, in the own rights of exactly one person who
/// lives there, and in no group's. Visitors given it as well leave it that
/// person's; a place given to visitors alone is no one's own.
fn own_rooms(m: &Model, home: &str) -> HashMap<String, String> {
    let own: Vec<(&str, &Rights)> = if m.building.on {
        m.building
            .members
            .iter()
            .filter(|((h, _), _)| h == home)
            .map(|((_, person), x)| (person.as_str(), &x.own))
            .collect()
    } else {
        m.people.iter().map(|(id, x)| (id.as_str(), &x.own)).collect()
    };
    let mut given: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (person, rights) in own {
        if !crate::presence::lives_here(m, home, person) {
            continue;
        }
        for (place, r) in &rights.places {
            if *r >= Right::See && place != home && m.place_home(place) == Some(home) {
                given.entry(place.as_str()).or_default().push(person);
            }
        }
    }
    for g in m.groups.in_scope(&crate::groups::scope(m, home)) {
        for (place, r) in &g.rights.places {
            if *r >= Right::See {
                given.remove(place.as_str());
            }
        }
    }
    given
        .into_iter()
        .filter_map(|(place, people)| match people[..] {
            [one] => Some((place.to_owned(), one.to_owned())),
            _ => None,
        })
        .collect()
}

/// One row of `rooms` as it is added up.
#[derive(Debug, Default)]
struct Row {
    /// The place, none for the parts in no room.
    place: Option<String>,
    /// The place it is in, itself a row; none right in the home.
    parent: Option<String>,
    /// How many places it is in, the home aside: a place comes before the
    /// places inside it when their figures are the same.
    depth: usize,
    measured: f64,
    estimated: f64,
    cost: f64,
    parts: Vec<Json>,
    hidden: usize,
}

/// The rooms of an answer: `parts` are its counted parts with their energy
/// in watt-hours and their cost, in the answer's order (the most costly
/// first); `priced` when the answer gives costs.
pub(super) fn group<'a>(
    s: &Snapshot,
    parts: impl IntoIterator<Item = (&'a Counted, f64, f64)>,
    priced: bool,
) -> Json {
    let mut rows: BTreeMap<Option<String>, Row> = BTreeMap::new();
    for (c, wh, cost) in parts {
        // The grid and home parts measure every room, and are a share of
        // none.
        if matches!(c.role, super::Role::Grid | super::Role::Home) || wh <= 0.0 {
            continue;
        }
        let estimated = c.how.estimated();
        let named = !s.unnamed.contains(&c.device);
        let chain = s.chains.get(&c.device).map_or(&[][..], Vec::as_slice);
        let places: Vec<(Option<String>, Option<String>, usize)> = if chain.is_empty() {
            vec![(None, None, 0)]
        } else {
            chain
                .iter()
                .enumerate()
                .map(|(i, x)| (Some(x.clone()), chain.get(i + 1).cloned(), chain.len() - 1 - i))
                .collect()
        };
        for (place, parent, depth) in places {
            let r = rows.entry(place.clone()).or_insert_with(|| Row {
                place,
                parent,
                depth,
                ..Row::default()
            });
            if estimated {
                r.estimated += wh;
            } else {
                r.measured += wh;
            }
            r.cost += cost;
            if named && r.parts.len() < MAX_PARTS {
                let mut v =
                    json!({ "device": c.device, "part": c.part, "wh": round(wh, 1), "estimated": estimated });
                if priced {
                    v["cost"] = json!(round(cost, 4));
                }
                if let Some((d, p)) = &c.counts {
                    v["counts"] = json!({ "device": d, "part": p });
                }
                r.parts.push(v);
            } else {
                r.hidden += 1;
            }
        }
    }
    let mut rows: Vec<Row> = rows.into_values().collect();
    let energy = |r: &Row| r.measured + r.estimated;
    let by = |r: &Row| if priced { r.cost } else { energy(r) };
    rows.sort_by(|a, b| {
        by(b)
            .total_cmp(&by(a))
            .then(energy(b).total_cmp(&energy(a)))
            .then(a.place.is_none().cmp(&b.place.is_none()))
            .then(a.depth.cmp(&b.depth))
            .then(a.place.cmp(&b.place))
    });
    rows.into_iter()
        .take(MAX_ROOMS)
        .map(|r| {
            let mut v = json!({
                "place": r.place,
                "parent": r.parent,
                "measured_wh": round(r.measured, 1),
                "estimated_wh": round(r.estimated, 1),
                "parts": r.parts,
                "hidden_parts": r.hidden,
            });
            if priced {
                v["cost"] = json!(round(r.cost, 4));
            }
            v
        })
        .collect()
}

#[cfg(test)]
#[path = "rooms_tests.rs"]
mod tests;
