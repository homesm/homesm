//! The home's own things a message links (docs/contracts/api.md, "Chat kept
//! in HomeSM", "Links to the home's own things"): the part `ref`, stored as
//! what it is (`to`) and its ids, nothing else. A thing's name is worked out
//! for each reader from what they may see now ([`seen`]); to anyone else,
//! and once the thing is gone, the part says what it is and nothing of
//! which ([`unnamed`]). Linking a thing gives nobody a right to it.

use std::collections::BTreeSet;

use homesm_rules::DocKind;
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::model::{DeviceRec, Model, Right};

use super::events::{self, Event};
use super::rules;
use super::words::Words;

/// The links to the home's own things in a message.
pub const MAX: usize = 5;
/// The kind of the part.
pub const REF: &str = "ref";

/// What a link leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum To {
    /// One of the home's lists.
    List,
    /// A device, or one part of it.
    Device,
    /// A calendar's event, or one occurrence of it.
    Event,
    /// A room of the home, or a floor or a zone of it.
    Place,
    Routine,
    Scene,
    /// An automation: a rule.
    Rule,
}

impl To {
    pub const ALL: [To; 7] = [
        To::List,
        To::Device,
        To::Event,
        To::Place,
        To::Routine,
        To::Scene,
        To::Rule,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            To::List => "list",
            To::Device => "device",
            To::Event => "event",
            To::Place => "place",
            To::Routine => "routine",
            To::Scene => "scene",
            To::Rule => "rule",
        }
    }

    pub fn parse(s: &str) -> Option<To> {
        To::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// Whether `id` is written as a device's, a list's and a calendar's are.
fn device_ok(id: &str) -> bool {
    short_ok(id, "d_")
}

/// Whether `id` is written as a place's is.
fn place_ok(id: &str) -> bool {
    short_ok(id, "p_")
}

/// Whether `id` is written as a routine's, a scene's and a rule's are.
fn document_ok(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn short_ok(id: &str, begins: &str) -> bool {
    id.strip_prefix(begins).is_some_and(|r| {
        (1..=62).contains(&r.len())
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// Whether `id` is written as a device's part is.
fn part_ok(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}

/// Whether `id` may be an event's or an occurrence's, which its calendar
/// gave it: at most `max` characters, each of them printed.
fn event_ok(id: &str, max: usize) -> bool {
    !id.is_empty() && id.chars().count() <= max && !id.chars().any(char::is_control)
}

/// A part's ids as a client sends them or as they are stored.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ids<'a> {
    pub to: Option<&'a str>,
    pub id: Option<&'a str>,
    /// With a device.
    pub part: Option<&'a str>,
    /// With an event.
    pub calendar: Option<&'a str>,
    pub occurrence: Option<&'a str>,
}

/// The fields of a part that say which thing it links: none of them goes to
/// a reader who does not see it.
pub const IDS: [&str; 4] = ["id", "part", "calendar", "occurrence"];

/// One thing a message links.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thing {
    List(String),
    Device {
        id: String,
        part: Option<String>,
    },
    Event(Event),
    Place(String),
    /// A routine, a scene or a rule.
    Document(DocKind, String),
}

impl Thing {
    pub fn to(&self) -> To {
        match self {
            Thing::Place(_) => To::Place,
            Thing::Document(DocKind::Routine, _) => To::Routine,
            Thing::Document(DocKind::Scene, _) => To::Scene,
            Thing::Document(..) => To::Rule,
            Thing::List(_) => To::List,
            Thing::Device { .. } => To::Device,
            Thing::Event(_) => To::Event,
        }
    }

    fn id(&self) -> &str {
        match self {
            Thing::List(id) | Thing::Device { id, .. } | Thing::Place(id) | Thing::Document(_, id) => id,
            Thing::Event(e) => &e.id,
        }
    }

    /// The thing a part names; else the field at fault and what it holds.
    pub fn read(x: Ids<'_>) -> Result<Thing, (&'static str, String)> {
        let to = x.to.and_then(To::parse).ok_or_else(|| {
            let known: Vec<&str> = To::ALL.iter().map(|t| t.as_str()).collect();
            ("/to", format!("what it links: {}", known.join(", ")))
        })?;
        let id = |ok: &dyn Fn(&str) -> bool| {
            x.id.filter(|i| ok(i))
                .map(str::to_owned)
                .ok_or_else(|| ("/id", format!("the id of a thing of the kind {}", to.as_str())))
        };
        // One left out is fine, one that is not written as its kind is not.
        let more = |v: Option<&str>, at: &'static str, what: &str, ok: &dyn Fn(&str) -> bool| {
            v.map(|s| ok(s).then(|| s.to_owned()).ok_or_else(|| (at, what.to_owned())))
                .transpose()
        };
        Ok(match to {
            To::List => Thing::List(id(&device_ok)?),
            To::Device => Thing::Device {
                id: id(&device_ok)?,
                part: more(x.part, "/part", "a part of the device", &part_ok)?,
            },
            To::Event => Thing::Event(Event {
                id: id(&|i| event_ok(i, 256))?,
                calendar: more(
                    Some(x.calendar.unwrap_or_default()),
                    "/calendar",
                    "the event's calendar",
                    &device_ok,
                )?
                .unwrap_or_default(),
                occurrence: more(x.occurrence, "/occurrence", "an occurrence of the event", &|o| {
                    event_ok(o, 280)
                })?,
            }),
            To::Place => Thing::Place(id(&place_ok)?),
            To::Routine => Thing::Document(DocKind::Routine, id(&document_ok)?),
            To::Scene => Thing::Document(DocKind::Scene, id(&document_ok)?),
            To::Rule => Thing::Document(DocKind::Rule, id(&document_ok)?),
        })
    }

    /// The thing a stored part names; none for a part of another kind, and
    /// for one this version does not know.
    pub fn of(part: &Json) -> Option<Thing> {
        if !is_ref(part) {
            return None;
        }
        let s = |k: &str| part.get(k).and_then(Json::as_str);
        Thing::read(Ids {
            to: s("to"),
            id: s("id"),
            part: s("part"),
            calendar: s("calendar"),
            occurrence: s("occurrence"),
        })
        .ok()
    }

    /// The part as it is stored.
    pub fn part(&self) -> Json {
        let mut v = json!({ "kind": REF, "to": self.to().as_str(), "id": self.id() });
        match self {
            Thing::List(_) | Thing::Place(_) | Thing::Document(..) => {}
            Thing::Device { part, .. } => {
                if let Some(p) = part {
                    v["part"] = json!(p);
                }
            }
            Thing::Event(e) => {
                v["calendar"] = json!(e.calendar);
                if let Some(o) = &e.occurrence {
                    v["occurrence"] = json!(o);
                }
            }
        }
        v
    }
}

/// Whether a part links a thing of the home.
pub fn is_ref(part: &Json) -> bool {
    part.get("kind").and_then(Json::as_str) == Some(REF)
}

/// The things a message's stored parts link.
pub fn all_of(parts: &Json) -> BTreeSet<Thing> {
    parts
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(Thing::of)
        .collect()
}

/// A thing as a person who sees it is told of it: its name as it is now,
/// and what else its part says to them.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub name: String,
    pub more: Vec<(&'static str, Json)>,
}

impl From<String> for Named {
    fn from(name: String) -> Named {
        Named {
            name,
            more: Vec::new(),
        }
    }
}

/// A thing as it is now, for a person who may see it in a home now; none
/// for a person who may not, for a thing that is gone, and for an id that
/// never was, which are alike to whoever asks. An event must be held
/// ([`events::ready`]).
pub fn seen(m: &Model, home: &str, person: &str, t: &Thing) -> Option<Named> {
    match t {
        Thing::List(id) => {
            let d = device(m, home, person, id).filter(|d| d.module == crate::lists::MODULE)?;
            Some(d.name.clone().into())
        }
        Thing::Device { id, part } => {
            let d = device(m, home, person, id)?;
            let Some(part) = part else {
                return Some(d.name.clone().into());
            };
            let p = d.part(part)?;
            let own = d
                .parts
                .get(part)
                .and_then(|o| o.name.clone())
                .or_else(|| p.label.clone());
            Some(match own {
                Some(n) if d.info.parts.len() > 1 && n != d.name => format!("{} · {n}", d.name).into(),
                _ => d.name.clone().into(),
            })
        }
        Thing::Event(e) => events::seen(m, home, person, e).map(|x| Named {
            name: x.title,
            more: x.times.into(),
        }),
        // What the home's own pages list for whoever may see anything in it.
        Thing::Place(id) => m
            .places
            .get(id)
            .filter(|p| p.home == home && p.kind != "home" && sees_any(m, home, person))
            .map(|p| p.name.clone().into()),
        Thing::Document(DocKind::Rule, _) if !rules::sees_rules(m, home, person) => None,
        Thing::Document(kind, id) => rules::document(m, home, *kind, id)
            .filter(|_| sees_any(m, home, person))
            .map(|d| Named {
                name: d.name.clone(),
                more: match kind {
                    DocKind::Rule => vec![("on", json!(d.on))],
                    _ => Vec::new(),
                },
            }),
    }
}

/// Whether a person may see anything at all in a home.
fn sees_any(m: &Model, home: &str, person: &str) -> bool {
    m.people
        .get(person)
        .and_then(|p| crate::building::rights_in(m, p, home))
        .is_some_and(|r| r.widest() >= Right::See)
}

/// A device of the home the person may see.
fn device<'a>(m: &'a Model, home: &str, person: &str, id: &str) -> Option<&'a DeviceRec> {
    let rights = crate::building::rights_in(m, m.people.get(person)?, home)?;
    m.devices
        .get(id)
        .filter(|d| d.home == home && m.right_of(Some(person), &rights, id) >= Right::See)
}

/// What a part says where its reader may not see the thing: "a list".
pub fn unnamed(w: &Words, part: &Json) -> &'static str {
    match part.get("to").and_then(Json::as_str).and_then(To::parse) {
        Some(To::List) => w.a_list,
        Some(To::Device) => w.a_device,
        Some(To::Event) => w.an_event,
        Some(To::Place) => w.a_place,
        Some(To::Routine) => w.a_routine,
        Some(To::Scene) => w.a_scene,
        Some(To::Rule) => w.a_rule,
        // What a newer version linked, in a chat file brought back from it.
        None => "",
    }
}

/// Those of `things` a person may not link in a home, since they may not
/// see them now or there is no such thing.
pub fn unseen(m: &Model, home: &str, person: &str, things: &BTreeSet<Thing>) -> BTreeSet<Thing> {
    things
        .iter()
        .filter(|t| seen(m, home, person, t).is_none())
        .cloned()
        .collect()
}

/// The refusal of a link to something its writer may not see: the same
/// words as for an id that does not exist.
pub fn refused(t: &Thing) -> ApiError {
    ApiError::invalid(
        "/parts",
        format!("{} is no {} you may see", t.id(), t.to().as_str()),
    )
}
