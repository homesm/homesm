//! A conversation as the API answers it (docs/contracts/api.md, "Chat kept
//! in HomeSM"): its header whole (`ChatConversation`), with what "Who reads
//! this" shows; a summary in the asker's overview (`ChatSummary`); the
//! asker's own alerts (`ChatMine`). Each is made for one reader: a group is
//! shown as a group, and named as the way someone is in it, only to readers
//! who may see it, and otherwise as its people.

use homesm_base::time::format_rfc3339;
use serde_json::{Value as Json, json};

use crate::model::Model;

use super::may;
use super::members::MAX_PEOPLE;
use super::roster::Roster;
use super::store::{self, Loaded, Member};

/// Faces in a summary.
pub const FACES: usize = 4;

#[cfg(test)]
thread_local! {
    /// The picture checks ([`Pictures::version`]) made on this thread: a
    /// test counts those of one summary.
    pub(super) static VERSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A conversation read for an answer: its rows, newest number and epoch.
#[derive(Debug, Clone)]
pub struct Read {
    pub loaded: Loaded,
    pub seq: i64,
    pub epoch: String,
    /// The time of its newest message: the overview's order.
    pub newest: Option<i64>,
    /// Its pins, with their messages.
    pub pins: Vec<super::pins::Pin>,
    /// Read marks the writer holds that are newer than those on the disk.
    pub marks: Vec<(String, i64)>,
}

/// "Seen" faces are shown in conversations of at most this many people.
pub const SEEN_UP_TO: usize = 20;

/// Whether a person shows others when they are writing and what they have
/// read (`ChatPersonSettings.show_marks`, on from the start): a person who
/// turned it off gives nobody their marks and gets no one's.
pub fn shows_marks(m: &Model, person: &str) -> bool {
    super::person::shows_marks(m, person)
}

/// A person's read mark: the one the writer holds when newer, else the one
/// on the disk, else their start.
pub fn mark_of(x: &Read, row: &Member) -> i64 {
    let start = row.start.unwrap_or(0);
    let held = x.marks.iter().find(|(p, _)| *p == row.id).map(|(_, s)| *s);
    row.read.unwrap_or(start).max(start).max(held.unwrap_or(0))
}

/// Whose pictures a reader is given: a person's picture's version only
/// where `GET /people/{id}/picture` serves it to them (docs/contracts/api.md,
/// "Chat kept in HomeSM"). The reader as the route judges them is made from
/// the model when a picture first asks for it, so that a conversation whose
/// people have none costs nothing.
pub struct Pictures<'a> {
    m: &'a Model,
    home: &'a str,
    reader: &'a str,
    /// Whether a conversation the reader is in shows them a person's
    /// picture (`Loaded::shows_picture`).
    shows: &'a dyn Fn(&str) -> bool,
    asker: std::cell::OnceCell<Option<crate::api::Principal>>,
}

impl<'a> Pictures<'a> {
    pub fn of(m: &'a Model, home: &'a str, reader: &'a str, shows: &'a dyn Fn(&str) -> bool) -> Pictures<'a> {
        Pictures {
            m,
            home,
            reader,
            shows,
            asker: std::cell::OnceCell::new(),
        }
    }

    /// The version of `id`'s picture, when they have one the reader is
    /// served.
    pub fn version(&self, id: &str) -> Option<String> {
        #[cfg(test)]
        VERSIONS.with(|n| n.set(n.get() + 1));
        let v = crate::pictures::version(self.m, id)?;
        if id == self.reader || ((self.shows)(id) && crate::pictures::by_chat(self.m, self.home, self.reader))
        {
            return Some(v);
        }
        let asker = self
            .asker
            .get_or_init(|| crate::pictures::asker(self.m, self.home, self.reader));
        asker
            .as_ref()
            .filter(|a| crate::pictures::shown(self.m, a, id))
            .map(|_| v)
    }
}

/// A person as a conversation shows them (`ChatPerson`) to a reader.
pub(super) fn person(m: &Model, pics: &Pictures, id: &str) -> Json {
    match m.people.get(id) {
        Some(p) => {
            let mut v = json!({ "id": id, "name": p.name, "colour": crate::presence::colour(p) });
            if let Some(pic) = pics.version(id) {
                v["picture"] = json!(pic);
            }
            v
        }
        None => json!({ "id": id, "name": id, "colour": "slate", "gone": true }),
    }
}

/// A person as [`person`] shows them, but without their picture.
fn named(m: &Model, id: &str) -> Json {
    match m.people.get(id) {
        Some(p) => json!({ "id": id, "name": p.name, "colour": crate::presence::colour(p) }),
        None => json!({ "id": id, "name": id, "colour": "slate", "gone": true }),
    }
}

/// How [`in_order`] shows a person: with their picture ([`person`]) or
/// without ([`named`]).
type Show<'a> = &'a dyn Fn(&str) -> Json;

/// In a direct conversation, its other person while they are out of it, as
/// a page shows them, so that it is still named by them and its lines of
/// their leaving and coming back find their name: once removed from the
/// home gone (`gone::writer`), by the name the file
/// keeps or, while they are of the installation still, by their name now;
/// while they are of the home still (their chat `none`) `out`, by their
/// name now, shown as `show` shows a person. None in any other case.
fn other_out(m: &Model, show: Show, home: &str, reader: &str, l: &Loaded) -> Option<Json> {
    if l.conv.kind != store::DIRECT {
        return None;
    }
    let x = l
        .members
        .iter()
        .find(|x| x.kind == store::PERSON && x.id != reader && !x.is_in())?;
    if let Some(g) = super::gone::writer(m, home, &x.id, &l.gone) {
        return Some(g);
    }
    let mut v = show(&x.id);
    v["out"] = json!(true);
    Some(v)
}

/// Its people as they are now, in name order, each with whether they run
/// it and, to a reader who may see it, the group they are in through; in a
/// direct conversation whose other person is out of it, that person too,
/// gone or `out`, so that it is named by them on its page and in the
/// overview alike ([`other_out`]).
fn people(m: &Model, r: &Roster, home: &str, reader: &str, l: &Loaded) -> Vec<Json> {
    let shows = |id: &str| l.shows_picture(reader, id);
    let pics = Pictures::of(m, home, reader, &shows);
    in_order(m, &|id| person(m, &pics, id), home, reader, l, |x, v| {
        if let Some(g) = x.through.as_deref().filter(|g| g.starts_with("g_"))
            && may::sees(r, reader, g)
        {
            v["through"] = json!(g);
        }
        if may::runs(l, r, &x.id) {
            v["admin"] = json!(true);
        }
    })
}

/// Its people in [`people`]'s order, by their name, each shown as `show`
/// shows a person and given what `with` adds: a summary takes its faces
/// before it works out any picture.
fn in_order(
    m: &Model,
    show: Show,
    home: &str,
    reader: &str,
    l: &Loaded,
    with: impl Fn(&Member, &mut Json),
) -> Vec<Json> {
    let key = |v: &Json| v["name"].as_str().unwrap_or_default().to_lowercase();
    let mut list: Vec<(String, Json)> = l
        .people()
        .take(MAX_PEOPLE)
        .map(|x| {
            let mut v = show(&x.id);
            with(x, &mut v);
            (key(&v), v)
        })
        .chain(other_out(m, show, home, reader, l).map(|v| (key(&v), v)))
        .collect();
    list.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1["id"].as_str().cmp(&b.1["id"].as_str()))
    });
    list.into_iter().map(|(_, v)| v).collect()
}

/// Its members as the reader may see them (`ChatMember`): the home,
/// `residents`, the groups they may see and the people in their own name.
fn members(m: &Model, r: &Roster, reader: &str, l: &Loaded) -> Vec<Json> {
    l.members
        .iter()
        .filter_map(|x| {
            let joined = format_rfc3339(x.since);
            match x.kind.as_str() {
                store::HOME | store::RESIDENTS => {
                    Some(json!({ "kind": x.kind, "role": "member", "joined": joined }))
                }
                store::GROUP if may::sees(r, reader, &x.id) => {
                    let mut v = json!({ "kind": "group", "id": x.id, "role": "member", "joined": joined });
                    // A ready-made group nobody renamed: the name null, with
                    // its preset, which the page says in the reader's
                    // language, as `ChatContact` has it.
                    if let Some(g) = m.groups.by_id.get(&x.id) {
                        v["name"] = json!(g.name);
                        if let Some(p) = g.preset {
                            v["preset"] = json!(p.as_str());
                        }
                    }
                    Some(v)
                }
                store::PERSON if x.is_in() && x.own => {
                    let role = if may::runs(l, r, &x.id) { "admin" } else { "member" };
                    Some(json!({ "kind": "person", "id": x.id, "role": role, "joined": joined }))
                }
                _ => None,
            }
        })
        .collect()
}

/// The reader's alerts for it (`ChatMine`): a mute that ended is none.
pub fn mine(row: Option<&Member>, now: i64) -> Json {
    let mut v = json!({ "alerts": row.and_then(|m| m.alerts.clone()).unwrap_or_else(|| "all".to_owned()) });
    match row.and_then(|m| m.muted) {
        Some(-1) => v["muted"] = json!(true),
        Some(until) if until > now => v["muted"] = json!(format_rfc3339(until)),
        _ => {}
    }
    v
}

/// The header whole (`ChatConversation`) for a reader who is in it.
pub fn header(m: &Model, home: &str, r: &Roster, reader: &str, x: &Read, now: i64) -> Json {
    let l = &x.loaded;
    let row = l.person(reader);
    let start = row.and_then(|m| m.start).unwrap_or(0);
    let rd = super::message::Reader {
        m,
        r,
        home,
        person: reader,
        start,
        now,
    };
    let pins: Vec<Json> = x.pins.iter().map(|p| super::pins::view(&rd, p)).collect();
    let mut v = json!({
        "id": l.conv.id,
        "kind": l.conv.kind,
        "scope": l.conv.scope,
        "name": l.conv.name,
        "members": members(m, r, reader, l),
        "people": people(m, r, home, reader, l),
        "pass_on": l.conv.pass_on,
        "seq": x.seq,
        "epoch": x.epoch,
        "expired_before": l.conv.expired_before,
        "start": start,
        "pins": pins,
        "mine": mine(row, now),
        "automations": super::rules::automations(m, home, &l.conv.id, reader),
    });
    if l.has(store::HOME, store::HOME) {
        v["home_hears"] = json!(l.conv.home_hears);
    }
    if may::read_only(l, r) {
        v["read_only"] = json!(true);
    }
    if let Some(me) = row.filter(|m| m.is_in()) {
        v["my_read"] = json!(mark_of(x, me));
    }
    // "Seen": in a conversation of at most 20 people, the marks of those who
    // show them, to a reader who shows theirs.
    if l.people().count() <= SEEN_UP_TO && shows_marks(m, reader) {
        let seen: Vec<Json> = l
            .people()
            .filter(|p| shows_marks(m, &p.id))
            .take(SEEN_UP_TO)
            .map(|p| json!({ "person": p.id, "seq": mark_of(x, p) }))
            .collect();
        v["read"] = json!(seen);
    }
    // Each with their name, since they are no members.
    if l.conv.kind == store::FAMILY && may::runs(l, r, reader) {
        let out: Vec<Json> = l
            .members
            .iter()
            .filter(|x| {
                x.kind == store::PERSON
                    && !x.is_in()
                    && r.lives_here(&x.id)
                    && matches!(x.left_how.as_deref(), Some(store::TAKEN_OUT | store::LEFT_OUT))
            })
            .map(|x| json!({ "id": x.id, "name": name_of(m, &x.id) }))
            .take(MAX_PEOPLE)
            .collect();
        if !out.is_empty() {
            v["left_out"] = json!(out);
        }
    }
    // A group conversation's people who could not be added when one of its
    // groups or the residents grew, for who runs it.
    if l.conv.kind == store::GROUP_KIND && may::runs(l, r, reader) {
        let list = not_added_json(m, &super::members::not_added_of(l, r));
        if !list.is_empty() {
            v["not_added"] = json!(list);
        }
    }
    v
}

/// `ChatNotAdded` entries: who, by their name, since they are no members,
/// and with whom they may not talk (left out when the conversation
/// was full).
pub fn not_added_json(m: &Model, list: &[(String, Option<String>)]) -> Vec<Json> {
    list.iter()
        .take(MAX_PEOPLE)
        .map(|(p, w)| {
            let mut v = json!({ "person": p, "name": name_of(m, p) });
            if let Some(w) = w {
                v["with"] = json!(w);
            }
            v
        })
        .collect()
}

/// A person's name as the home has it now; their id where it has none.
fn name_of(m: &Model, id: &str) -> String {
    m.people.get(id).map_or_else(|| id.to_owned(), |p| p.name.clone())
}

/// A conversation in the reader's overview (`ChatSummary`); while chat is
/// off only its id, kind, name and epoch.
#[allow(clippy::too_many_arguments)]
pub fn summary(
    m: &Model,
    r: &Roster,
    home: &str,
    reader: &str,
    x: &Read,
    on: bool,
    now: i64,
    facts: Option<&super::overview::Facts>,
) -> Json {
    let l = &x.loaded;
    let mut v = json!({ "id": l.conv.id, "epoch": x.epoch, "kind": l.conv.kind, "name": l.conv.name });
    if !on {
        return v;
    }
    // A direct conversation whose other person was removed from the home
    // shows them, gone, so that it is still named by them:
    // they are among its people. The faces are taken first, and only their
    // pictures are worked out: at most FACES picture checks, however many
    // people it has. A gone face is as its people show it, without one.
    let shows = |id: &str| l.shows_picture(reader, id);
    let pics = Pictures::of(m, home, reader, &shows);
    let mut faces: Vec<Json> = in_order(m, &|id| named(m, id), home, reader, l, |_, _| {})
        .into_iter()
        .filter(|p| p["id"] != json!(reader))
        .take(FACES)
        .map(|f| match f["id"].as_str() {
            Some(id) if f.get("gone").is_none() => {
                let mut p = person(m, &pics, id);
                if let Some(out) = f.get("out") {
                    p["out"] = out.clone();
                }
                p
            }
            _ => f,
        })
        .collect();
    if faces.is_empty() {
        faces = vec![person(m, &pics, reader)];
    }
    v["faces"] = json!(faces);
    let mine = mine(l.person(reader), now);
    v["alerts"] = mine["alerts"].clone();
    if let Some(mu) = mine.get("muted") {
        v["muted"] = mu.clone();
    }
    v["seq"] = json!(x.seq);
    if may::read_only(l, r) {
        v["read_only"] = json!(true);
    }
    // Whether the home is in it, and then what it hears and whether words
    // may be passed on, so that the editor needs no header of each.
    if l.has(store::HOME, store::HOME) {
        v["home"] = json!(true);
        v["home_hears"] = json!(l.conv.home_hears);
        v["pass_on"] = json!(l.conv.pass_on);
    }
    if let Some(f) = facts {
        super::overview::fill(m, r, home, reader, &mut v, f);
    }
    v
}
