//! Format 1 to format 2. A document of format 1 is one whole arrangement:
//! the UI wrote a place's whole list of cards on its first change, and a
//! person's first change copied the home's whole arrangement. Converting it
//! works out what the screen shows with it (its rendering, as the web UI
//! drew format 1), what the layers below show (the generated screen and,
//! for a person, the home's layer), and keeps only the difference: cards
//! changed, added and hidden, rooms hidden, and moves.
//!
//! Moves come two ways. Where the core is sure every browser orders a list
//! as it does (plain names, none alike) and the owner sees every device,
//! the fewest moves that give the old order are kept (the longest run
//! already in order stays put), so the rest of the list keeps arranging
//! itself. Elsewhere what the old document named is put first, one after
//! another, which holds whatever a browser's own order of the rest.
//!
//! This mirrors the web UI's generated screen (`ui/src/home/model.ts`,
//! `cards.ts`): a room's devices by name, a tile per switchable part, the
//! automatic card by kind. It runs when the core starts and when a document
//! of format 1 is sent or brought in, never for a view.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};
use serde_json::{Map, Value as Json, json};

use super::{BADGES, CardRef, OWN_TYPES, card_ref};
use crate::model::{DeviceRec, Model, Place, Right};

// ------------------------------------------------------------ the generated screen

/// A device's card in its place.
#[derive(Debug, Clone)]
struct Tile {
    device: String,
    part: String,
    /// The device has a card per part: its id names the part.
    many: bool,
    /// Its automatic card.
    auto: Json,
    /// Whether the browser makes the same automatic card for certain.
    auto_sure: bool,
}

impl Tile {
    fn id(&self) -> String {
        if self.many {
            format!("{}/{}", self.device, self.part)
        } else {
            self.device.clone()
        }
    }
}

/// A list of the generated screen and whether every browser orders it so.
#[derive(Debug, Clone, Default)]
struct Section {
    tiles: Vec<Tile>,
    sure: bool,
}

/// What a home's generated screen is made of, as far as converting needs:
/// each place's devices' cards in order, the floors, each floor's rooms.
#[derive(Debug, Default)]
pub struct Generated {
    sections: HashMap<String, Section>,
    floors: Vec<String>,
    /// Rooms directly in the home first, then each floor's; with whether
    /// their order is sure.
    groups: Vec<(Vec<String>, bool)>,
    /// Every device of the installation that is known.
    devices: HashSet<String>,
}

/// One step of a name as every UI language sorts it (`Intl.Collator` with
/// base sensitivity and numbers as numbers, the Unicode root order for
/// plain characters): a space, then punctuation, then a number by its
/// value, then a letter without its case.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Space,
    Punct(char),
    /// Its digits without leading zeros, and as written.
    Number(String, String),
    Letter(char),
}

/// Punctuation that sorts after spaces and before digits in the root order.
const PUNCT: &str = "_-,;:!?.'\"()[]{}@*/\\&#%";

/// A name's steps; none for a name with anything beyond ASCII letters,
/// digits, spaces and common punctuation, whose order differs between
/// languages.
fn steps(name: &str) -> Option<Vec<Step>> {
    let mut out = Vec::new();
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut Vec<Step>| {
        if !digits.is_empty() {
            let v = digits.trim_start_matches('0');
            out.push(Step::Number(
                if v.is_empty() { "0".into() } else { v.into() },
                digits.clone(),
            ));
            digits.clear();
        }
    };
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        flush(&mut digits, &mut out);
        out.push(match c {
            ' ' => Step::Space,
            c if c.is_ascii_alphabetic() => Step::Letter(c.to_ascii_lowercase()),
            c if PUNCT.contains(c) => Step::Punct(c),
            _ => return None,
        });
    }
    flush(&mut digits, &mut out);
    Some(out)
}

/// How two steps compare; none where languages may differ (two kinds of
/// punctuation) or a browser goes by more ("01" and "1").
fn step_cmp(a: &Step, b: &Step) -> Option<Ordering> {
    let rank = |s: &Step| match s {
        Step::Space => 0,
        Step::Punct(_) => 1,
        Step::Number(..) => 2,
        Step::Letter(_) => 3,
    };
    match (a, b) {
        (Step::Punct(x), Step::Punct(y)) if x != y => None,
        (Step::Number(x, a), Step::Number(y, b)) => match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
            Ordering::Equal if a != b => None,
            o => Some(o),
        },
        (Step::Letter(x), Step::Letter(y)) => Some(x.cmp(y)),
        _ => Some(rank(a).cmp(&rank(b))),
    }
}

/// How two names compare in every UI language, when that is sure: names of
/// plain characters that are not alike (two names alike keep the order a
/// browser has them in, which the core does not know).
fn sure_cmp(a: &str, b: &str) -> Option<Ordering> {
    let (x, y) = (steps(a)?, steps(b)?);
    for (p, q) in x.iter().zip(&y) {
        match step_cmp(p, q)? {
            Ordering::Equal => {}
            o => return Some(o),
        }
    }
    match x.len().cmp(&y.len()) {
        Ordering::Equal => None,
        o => Some(o),
    }
}

/// The core's own order of two names, a total one: every browser's where
/// that is sure (`sure_cmp`), else by the same steps with any other
/// character as a letter, then as written.
fn name_cmp(a: &str, b: &str) -> Ordering {
    fn key(name: &str) -> Vec<(u8, String)> {
        let mut out = Vec::new();
        let mut digits = String::new();
        let flush = |digits: &mut String, out: &mut Vec<(u8, String)>| {
            if !digits.is_empty() {
                let v = digits.trim_start_matches('0');
                let v = if v.is_empty() { "0" } else { v };
                out.push((2, format!("{:04}{v}", v.len())));
                digits.clear();
            }
        };
        for c in name.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            flush(&mut digits, &mut out);
            out.push(match c {
                ' ' => (0, String::new()),
                c if PUNCT.contains(c) => (1, c.to_string()),
                c => (3, c.to_lowercase().collect()),
            });
        }
        flush(&mut digits, &mut out);
        out
    }
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

/// Whether a sorted list is in an order every browser has, by its names.
fn sure_names<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let names: Vec<&str> = names.collect();
    names
        .windows(2)
        .all(|w| sure_cmp(w[0], w[1]) == Some(Ordering::Less))
}

/// Places in the UI's order (theirs, then by name); with whether it is sure.
fn by_order(list: &mut [&Place]) -> bool {
    list.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| name_cmp(&a.name, &b.name)));
    list.windows(2)
        .all(|w| w[0].order != w[1].order || sure_cmp(&w[0].name, &w[1].name) == Some(Ordering::Less))
}

/// What the main part of a device with no switch is, as its tile goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Thermostat,
    Choice,
    Other,
    /// A sensor or nothing at all: the UI looks further for a plain part.
    Maybe,
}

const STRUCTURAL: [&str; 13] = [
    "window_covering",
    "lock",
    "alarm_panel",
    "media_playback",
    "vacuum",
    "valve",
    "siren",
    "timer",
    "number",
    "counter",
    "push_button",
    "text",
    "date_time",
];

fn kind_of(caps: &[&str]) -> Kind {
    let has = |c: &str| caps.contains(&c);
    if has("list") {
        Kind::Other
    } else if has("thermostat") {
        Kind::Thermostat
    } else if has("onoff") {
        Kind::Other
    } else if has("choice") {
        Kind::Choice
    } else if STRUCTURAL.iter().any(|c| has(c))
        || (has("wake_on_lan") && !has("reachability"))
        || has("button")
        || has("light_effect")
        || has("stored_scenes")
    {
        Kind::Other
    } else {
        Kind::Maybe
    }
}

/// A device's cards in its place: one per part that can be switched, else
/// one for the device (`tilesOf` in the UI).
fn tiles_of(d: &DeviceRec) -> Vec<Tile> {
    let parts = &d.info.parts;
    let caps: Vec<Vec<&str>> = parts
        .iter()
        .map(|p| p.capabilities.iter().map(|c| c.capability.as_str()).collect())
        .collect();
    let Some(first) = parts.first() else {
        return Vec::new();
    };
    let one = |part: &str, auto: Json, sure: bool| {
        vec![Tile {
            device: d.id.clone(),
            part: part.to_owned(),
            many: false,
            auto,
            auto_sure: sure,
        }]
    };
    let device = json!({ "type": "device", "device": d.id });
    let remote = caps
        .iter()
        .all(|c| !c.is_empty() && c.iter().all(|x| *x == "infrared" || *x == "radio_button"));
    if remote {
        return one(&first.part, device, true);
    }
    if caps
        .iter()
        .any(|c| c.contains(&"weather") || c.contains(&"solar_forecast"))
    {
        return one(&first.part, json!({ "type": "forecast", "device": d.id }), true);
    }
    let switchable: Vec<usize> = (0..parts.len())
        .filter(|&i| caps[i].contains(&"onoff") && !caps[i].contains(&"thermostat"))
        .collect();
    if switchable.len() > 1 {
        return switchable
            .iter()
            .map(|&i| Tile {
                device: d.id.clone(),
                part: parts[i].part.clone(),
                many: true,
                auto: json!({ "type": "device", "device": d.id, "part": parts[i].part }),
                auto_sure: true,
            })
            .collect();
    }
    if let Some(&i) = switchable.first() {
        return one(&parts[i].part, device, true);
    }
    let kinds: Vec<Kind> = caps.iter().map(|c| kind_of(c)).collect();
    let Some(main) = kinds.iter().position(|k| *k != Kind::Maybe) else {
        // Sensors or plain parts only: its tile, whichever is main.
        return one(&first.part, device, true);
    };
    // A part before the main one may be a sensor, and then the main one.
    let sure = !kinds[..main].contains(&Kind::Maybe);
    let part = &parts[main].part;
    match kinds[main] {
        Kind::Thermostat => one(part, json!({ "type": "thermostat", "device": d.id }), sure),
        Kind::Choice => one(
            part,
            json!({ "type": "device", "device": d.id, "size": "wide" }),
            sure,
        ),
        _ => one(part, device, true),
    }
}

impl Generated {
    /// The generated screen of a home, from the model.
    pub fn of(m: &Model, home: &str) -> Generated {
        let mut kids: HashMap<&str, Vec<&Place>> = HashMap::new();
        for p in m.places.values().filter(|p| p.home == home) {
            if let Some(parent) = &p.parent {
                kids.entry(parent.as_str()).or_default().push(p);
            }
        }
        let mut kids_sure: HashMap<&str, bool> = HashMap::new();
        for (k, list) in kids.iter_mut() {
            kids_sure.insert(k, by_order(list));
        }
        let mut by_place: HashMap<&str, Vec<&DeviceRec>> = HashMap::new();
        for d in m.devices.values() {
            if let Some(p) = &d.place
                && !d.hidden
                && d.part_of.is_none()
            {
                by_place.entry(p.as_str()).or_default().push(d);
            }
        }
        let mut place_sure: HashMap<&str, bool> = HashMap::new();
        for (p, list) in by_place.iter_mut() {
            list.sort_by(|a, b| name_cmp(&a.name, &b.name));
            place_sure.insert(p, sure_names(list.iter().map(|d| d.name.as_str())));
        }
        let mut sections = HashMap::new();
        for p in m.places.values().filter(|p| p.home == home) {
            // A room shows the places inside it too, each after it.
            let mut within = vec![p.id.as_str()];
            let mut sure = true;
            if p.kind == "room" {
                let mut stack = vec![p.id.as_str()];
                let mut order = Vec::new();
                while let Some(x) = stack.pop() {
                    if x != p.id {
                        order.push(x);
                    }
                    sure &= kids_sure.get(x).copied().unwrap_or(true);
                    for c in kids.get(x).map(Vec::as_slice).unwrap_or_default().iter().rev() {
                        stack.push(c.id.as_str());
                    }
                }
                within.extend(order);
            }
            let mut tiles = Vec::new();
            for x in &within {
                sure &= place_sure.get(x).copied().unwrap_or(true);
                for d in by_place.get(x).map(Vec::as_slice).unwrap_or_default() {
                    tiles.extend(tiles_of(d));
                }
            }
            sections.insert(p.id.clone(), Section { tiles, sure });
        }
        let top = kids.get(home).map(Vec::as_slice).unwrap_or_default();
        let top_sure = kids_sure.get(home).copied().unwrap_or(true);
        let loose: Vec<&Place> = top.iter().copied().filter(|p| p.kind == "room").collect();
        let floors: Vec<&Place> = top.iter().copied().filter(|p| p.kind == "floor").collect();
        let mut groups = Vec::new();
        if !loose.is_empty() {
            groups.push((loose.iter().map(|p| p.id.clone()).collect(), top_sure));
        }
        for f in &floors {
            let rooms: Vec<String> = kids
                .get(f.id.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter(|p| p.kind == "room")
                .map(|p| p.id.clone())
                .collect();
            groups.push((rooms, kids_sure.get(f.id.as_str()).copied().unwrap_or(true)));
        }
        Generated {
            sections,
            floors: floors.iter().map(|p| p.id.clone()).collect(),
            groups,
            devices: m.devices.keys().cloned().collect(),
        }
    }

    fn tile(&self, place: &str, id: &str) -> Option<&Tile> {
        self.sections.get(place)?.tiles.iter().find(|t| t.id() == id)
    }
}

/// Whether a person sees every device of a home: then the fewest moves are
/// kept for them, which name devices they see.
pub fn sees_all(m: &Model, person: &str, home: &str) -> bool {
    m.people
        .get(person)
        .and_then(|p| crate::building::rights_in(m, p, home))
        .is_some_and(|r| r.home >= Right::See)
}

// ------------------------------------------------------------ lists as a screen shows them

/// One entry of a list as the screen shows it.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    /// Its id; empty for a card of format 1 not yet named.
    id: String,
    /// The device and part of a device's card in its place.
    tile: Option<(String, String)>,
    /// The card; none for a device's automatic card (and for rooms, floors, pages).
    card: Option<Json>,
    hidden: bool,
    /// Placed by the old document (not where the automatic order put it).
    named: bool,
}

impl Item {
    fn of_id(id: &str) -> Item {
        Item {
            id: id.to_owned(),
            tile: None,
            card: None,
            hidden: false,
            named: false,
        }
    }
}

/// Where an id is in a list: its own, or a device's (its first card, or the
/// card of its part).
fn find(list: &[Item], id: &str) -> Option<usize> {
    if let Some(i) = list.iter().position(|x| x.id == id) {
        return Some(i);
    }
    let Some(CardRef::Device(d, p)) = card_ref(id) else {
        return None;
    };
    list.iter().position(|x| {
        x.tile
            .as_ref()
            .is_some_and(|(xd, xp)| xd == d && p.is_none_or(|p| p == xp))
    })
}

fn strs(v: Option<&Json>) -> Vec<&str> {
    v.and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_str).collect())
        .unwrap_or_default()
}

fn without_id(c: &Json) -> Json {
    let mut c = c.clone();
    if let Some(o) = c.as_object_mut() {
        o.shift_remove("id");
    }
    c
}

/// Moves, hides and shows again (`ScreenOrder`, and the same of `ScreenCards`).
fn apply_order(list: &mut Vec<Item>, ch: &Json) {
    for m in ch.get("move").and_then(Json::as_array).into_iter().flatten() {
        let Some(id) = m.get("id").and_then(Json::as_str) else {
            continue;
        };
        let Some(i) = find(list, id) else { continue };
        let item = list.remove(i);
        match m.get("after").and_then(Json::as_str) {
            None => list.insert(0, item),
            Some(a) => match find(list, a) {
                Some(j) => list.insert(j + 1, item),
                None => list.insert(i, item),
            },
        }
    }
    for id in strs(ch.get("show")) {
        if let Some(i) = find(list, id) {
            list[i].hidden = false;
        }
    }
    for id in strs(ch.get("hide")) {
        if let Some(i) = find(list, id) {
            list[i].hidden = true;
        }
    }
}

/// A layer's changes to a list of cards (`ScreenCards`), as the browser
/// makes them: changes, then what it adds, then its moves, then shown and
/// hidden.
fn apply_cards(list: &mut Vec<Item>, ch: &Json) {
    if let Some(o) = ch.get("change").and_then(Json::as_object) {
        for (k, c) in o {
            if let Some(i) = find(list, k) {
                list[i].card = Some(without_id(c));
            }
        }
    }
    for c in ch.get("add").and_then(Json::as_array).into_iter().flatten() {
        let Some(id) = c.get("id").and_then(Json::as_str) else {
            continue;
        };
        list.push(Item {
            id: id.to_owned(),
            tile: None,
            card: Some(without_id(c)),
            hidden: false,
            named: false,
        });
    }
    apply_order(list, ch);
}

/// A page as the screen shows it.
#[derive(Debug, Clone, PartialEq)]
struct Page {
    id: String,
    name: String,
    icon: String,
    hidden: bool,
    cards: Vec<Item>,
}

/// The screen as the layers make it, as far as converting needs.
#[derive(Debug, Clone, PartialEq, Default)]
struct View {
    favourites: Vec<Json>,
    status_lines: bool,
    badges: Vec<String>,
    groups: Vec<Vec<Item>>,
    places: HashMap<String, Vec<Item>>,
    pages: Vec<Page>,
}

fn generated_place(g: &Generated, place: &str) -> Vec<Item> {
    g.sections
        .get(place)
        .map(|s| {
            s.tiles
                .iter()
                .map(|t| Item {
                    id: t.id(),
                    tile: Some((t.device.clone(), t.part.clone())),
                    card: None,
                    hidden: false,
                    named: false,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The places a view needs: those any layer names, and those `more` names.
fn named_places<'a>(layers: &'a [Json], more: &'a [&'a str]) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for l in layers {
        for k in l
            .get("places")
            .and_then(Json::as_object)
            .into_iter()
            .flat_map(Map::keys)
        {
            if !out.contains(&k.as_str()) {
                out.push(k);
            }
        }
    }
    for k in more {
        if !out.contains(k) {
            out.push(k);
        }
    }
    out
}

/// What layers of format 2 show, over the generated screen.
fn merge(layers: &[Json], g: &Generated, places: &[&str]) -> View {
    let mut v = View {
        status_lines: true,
        badges: BADGES.iter().map(|b| (*b).to_owned()).collect(),
        ..View::default()
    };
    let mut floors: Vec<Item> = g.floors.iter().map(|f| Item::of_id(f)).collect();
    v.groups = g
        .groups
        .iter()
        .map(|(rooms, _)| rooms.iter().map(|r| Item::of_id(r)).collect())
        .collect();
    for p in places {
        v.places.insert((*p).to_owned(), generated_place(g, p));
    }
    for l in layers {
        if let Some(f) = l.get("favourites").and_then(Json::as_array) {
            v.favourites = f.clone();
        }
        if let Some(s) = l.get("status_lines").and_then(Json::as_bool) {
            v.status_lines = s;
        }
        if l.get("badges").is_some() {
            v.badges = strs(l.get("badges")).into_iter().map(str::to_owned).collect();
        }
        if let Some(r) = l.get("rooms") {
            // Each move in the list that holds what it moves.
            for m in r.get("move").and_then(Json::as_array).into_iter().flatten() {
                let one = json!({ "move": [m] });
                let id = m.get("id").and_then(Json::as_str).unwrap_or_default();
                if find(&floors, id).is_some() {
                    apply_order(&mut floors, &one);
                } else if let Some(gr) = v.groups.iter_mut().find(|gr| find(gr, id).is_some()) {
                    apply_order(gr, &one);
                }
            }
            let rest = json!({ "hide": r.get("hide"), "show": r.get("show") });
            apply_order(&mut floors, &rest);
            for gr in v.groups.iter_mut() {
                apply_order(gr, &rest);
            }
        }
        if let Some(o) = l.get("places").and_then(Json::as_object) {
            for (k, ch) in o {
                if let Some(list) = v.places.get_mut(k) {
                    apply_cards(list, ch);
                }
            }
        }
        for p in l.get("pages").and_then(Json::as_array).into_iter().flatten() {
            let Some(id) = p.get("id").and_then(Json::as_str) else {
                continue;
            };
            let name = p.get("name").and_then(Json::as_str);
            let icon = p.get("icon").and_then(Json::as_str);
            let page = match v.pages.iter().position(|x| x.id == id) {
                Some(i) => &mut v.pages[i],
                None => {
                    v.pages.push(Page {
                        id: id.to_owned(),
                        name: String::new(),
                        icon: String::new(),
                        hidden: false,
                        cards: Vec::new(),
                    });
                    let n = v.pages.len() - 1;
                    &mut v.pages[n]
                }
            };
            if let Some(n) = name {
                page.name = n.to_owned();
            }
            if let Some(i) = icon {
                page.icon = i.to_owned();
            }
            apply_cards(&mut page.cards, p);
        }
        if let Some(po) = l.get("page_order") {
            let mut items: Vec<Item> = v
                .pages
                .iter()
                .map(|p| Item {
                    hidden: p.hidden,
                    ..Item::of_id(&p.id)
                })
                .collect();
            apply_order(&mut items, po);
            let mut pages = std::mem::take(&mut v.pages);
            v.pages = items
                .iter()
                .filter_map(|it| {
                    let i = pages.iter().position(|p| p.id == it.id)?;
                    let mut p = pages.remove(i);
                    p.hidden = it.hidden;
                    Some(p)
                })
                .collect();
        }
    }
    v
}

/// What a document of format 1 shows (`placeCards`, `arrangeRooms`,
/// `pageCards` of the web UI before layers).
fn render_v1(doc: &Json, g: &Generated, places: &[&str]) -> View {
    let mut v = View {
        status_lines: doc.get("status_lines").and_then(Json::as_bool).unwrap_or(true),
        badges: match doc.get("badges") {
            Some(b) => strs(Some(b)).into_iter().map(str::to_owned).collect(),
            None => BADGES.iter().map(|b| (*b).to_owned()).collect(),
        },
        ..View::default()
    };
    let refs = |t: &Json| -> Option<(String, Option<String>)> {
        Some((
            t.get("device")?.as_str()?.to_owned(),
            t.get("part").and_then(Json::as_str).map(str::to_owned),
        ))
    };
    for f in doc
        .get("favourites")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        if let Some((d, p)) = refs(f)
            && g.devices.contains(&d)
        {
            v.favourites.push(json!(match p {
                Some(p) => format!("{d}/{p}"),
                None => d,
            }));
        }
    }
    let order = strs(doc.get("room_order"));
    let hidden = strs(doc.get("hidden_rooms"));
    for (rooms, _) in &g.groups {
        let mut list: Vec<(usize, Item)> = rooms
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let at = order.iter().position(|x| x == r);
                (
                    at.unwrap_or(order.len() + i),
                    Item {
                        hidden: hidden.contains(&r.as_str()),
                        named: at.is_some(),
                        ..Item::of_id(r)
                    },
                )
            })
            .collect();
        list.sort_by_key(|(k, _)| *k);
        v.groups.push(list.into_iter().map(|(_, x)| x).collect());
    }
    let rooms = doc.get("rooms").and_then(Json::as_object);
    for place in places {
        let r = rooms.and_then(|o| o.get(*place));
        v.places.insert((*place).to_owned(), render_v1_place(r, g, place));
    }
    for p in doc.get("pages").and_then(Json::as_array).into_iter().flatten() {
        let cards: Vec<Json> = match p.get("cards").and_then(Json::as_array) {
            Some(c) => c.clone(),
            None => p
                .get("tiles")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    let (d, part) = refs(t)?;
                    let mut c = json!({ "type": "device", "device": d });
                    if let Some(part) = part {
                        c["part"] = json!(part);
                    }
                    Some(c)
                })
                .collect(),
        };
        v.pages.push(Page {
            id: p.get("id").and_then(Json::as_str).unwrap_or_default().to_owned(),
            name: p
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            icon: p
                .get("icon")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            hidden: false,
            cards: cards
                .into_iter()
                .filter(|c| {
                    c.get("device")
                        .and_then(Json::as_str)
                        .is_none_or(|d| g.devices.contains(d))
                })
                .map(|c| Item {
                    card: Some(c),
                    named: true,
                    ..Item::of_id("")
                })
                .collect(),
        });
    }
    v
}

/// A place's cards as format 1 shows them: the cards in order, a device's
/// own card in its device's place, then every device no card names, in the
/// order `order` gives (named first, the rest by name).
fn render_v1_place(r: Option<&Json>, g: &Generated, place: &str) -> Vec<Item> {
    let tiles: &[Tile] = g
        .sections
        .get(place)
        .map(|s| s.tiles.as_slice())
        .unwrap_or_default();
    let same = |rf: &Json, t: &Tile| {
        rf.get("device").and_then(Json::as_str) == Some(t.device.as_str())
            && rf.get("part").and_then(Json::as_str).is_none_or(|p| p == t.part)
    };
    let order: Vec<&Json> = r
        .and_then(|r| r.get("order"))
        .and_then(Json::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let hidden_refs: Vec<&Json> = r
        .and_then(|r| r.get("hidden"))
        .and_then(Json::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let hidden = |t: &Tile| hidden_refs.iter().any(|h| same(h, t));
    let mut shown: Vec<(usize, usize, bool)> = tiles
        .iter()
        .enumerate()
        .map(|(i, t)| match order.iter().position(|o| same(o, t)) {
            Some(at) => (at, i, true),
            None => (order.len() + i, i, false),
        })
        .collect();
    shown.sort_by_key(|(k, _, _)| *k);
    let mut claimed: HashSet<usize> = HashSet::new();
    let mut out = Vec::new();
    let cards = r.and_then(|r| r.get("cards")).and_then(Json::as_array);
    for c in cards.into_iter().flatten() {
        let kind = c.get("type").and_then(Json::as_str).unwrap_or_default();
        let device = c.get("device").and_then(Json::as_str);
        if device.is_some() && OWN_TYPES.contains(&kind) {
            if let Some(ti) = (0..tiles.len()).find(|i| !claimed.contains(i) && same(c, &tiles[*i])) {
                claimed.insert(ti);
                let t = &tiles[ti];
                out.push(Item {
                    id: t.id(),
                    tile: Some((t.device.clone(), t.part.clone())),
                    card: Some(c.clone()),
                    hidden: hidden(t),
                    named: true,
                });
                continue;
            }
            // A device card of a device that left the place, or a second one.
            if kind == "device" {
                continue;
            }
        }
        // A card of a device that is gone shows only while editing, to be removed.
        if device.is_some_and(|d| !g.devices.contains(d)) {
            continue;
        }
        out.push(Item {
            card: Some(c.clone()),
            named: true,
            ..Item::of_id("")
        });
    }
    for (_, ti, named) in shown {
        if claimed.contains(&ti) {
            continue;
        }
        let t = &tiles[ti];
        out.push(Item {
            id: t.id(),
            tile: Some((t.device.clone(), t.part.clone())),
            card: None,
            hidden: hidden(t),
            named,
        });
    }
    out
}

// ------------------------------------------------------------ the difference

/// The fewest moves that make `target` of `base`: what is in the longest
/// run already in order stays put, every other one goes right after the
/// one before it in `target` (or first). Ids of `target` not in `base` are
/// left out; what `base` has and `target` does not stays where it is.
pub fn fewest_moves(base: &[String], target: &[String]) -> Vec<Json> {
    let pos: HashMap<&str, usize> = base.iter().enumerate().map(|(i, x)| (x.as_str(), i)).collect();
    let mut seen = HashSet::new();
    let seq: Vec<&str> = target
        .iter()
        .map(String::as_str)
        .filter(|x| pos.contains_key(x) && seen.insert(*x))
        .collect();
    // The longest increasing run of places (patience sorting).
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
    for (i, x) in seq.iter().enumerate() {
        let p = pos[x];
        let k = tails.partition_point(|&t| pos[seq[t]] < p);
        prev[i] = k.checked_sub(1).map(|k| tails[k]);
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut keep = HashSet::new();
    let mut at = tails.last().copied();
    while let Some(i) = at {
        keep.insert(i);
        at = prev[i];
    }
    seq.iter()
        .enumerate()
        .filter(|(i, _)| !keep.contains(i))
        .map(|(i, x)| match i.checked_sub(1) {
            Some(j) => json!({ "id": x, "after": seq[j] }),
            None => json!({ "id": x }),
        })
        .collect()
}

/// What the old document named, put first one after another: the last
/// first, so that they end in their order, before the rest.
fn named_first(target: &[Item]) -> Vec<Json> {
    target
        .iter()
        .filter(|x| x.named && !x.id.is_empty())
        .rev()
        .map(|x| json!({ "id": x.id }))
        .collect()
}

/// New ids for a document, never one the layers already use.
struct Ids(HashSet<String>);

impl Ids {
    fn new(layers: &[Json]) -> Ids {
        let mut used = HashSet::new();
        fn walk(v: &Json, used: &mut HashSet<String>) {
            match v {
                Json::Object(o) => {
                    if let Some(id) = o.get("id").and_then(Json::as_str)
                        && id.starts_with("c_")
                    {
                        used.insert(id.to_owned());
                    }
                    o.values().for_each(|x| walk(x, used));
                }
                Json::Array(a) => a.iter().for_each(|x| walk(x, used)),
                _ => {}
            }
        }
        layers.iter().for_each(|l| walk(l, &mut used));
        Ids(used)
    }
    fn next(&mut self) -> String {
        loop {
            let id = format!("c_{}", homesm_base::ids::random(10));
            if self.0.insert(id.clone()) {
                return id;
            }
        }
    }
}

fn put(o: &mut Map<String, Json>, k: &str, list: Vec<Json>) {
    if !list.is_empty() {
        o.insert(k.to_owned(), Json::Array(list));
    }
}

/// A layer's changes to a list of cards that make `target` of `base`.
fn diff_cards(
    base: &[Item],
    target: &mut [Item],
    fewest: bool,
    g: &Generated,
    place: &str,
    ids: &mut Ids,
) -> Map<String, Json> {
    // A card of the old document is the same card as one below when it is
    // alike; any other is added.
    let mut used: HashSet<usize> = HashSet::new();
    let mut added: Vec<usize> = Vec::new();
    for (ti, t) in target.iter_mut().enumerate() {
        if !t.id.is_empty() {
            continue;
        }
        match base
            .iter()
            .enumerate()
            .position(|(j, b)| !used.contains(&j) && b.tile.is_none() && b.card == t.card)
        {
            Some(j) => {
                used.insert(j);
                t.id = base[j].id.clone();
            }
            None => {
                t.id = ids.next();
                added.push(ti);
            }
        }
    }
    let mut out = Map::new();
    let add: Vec<Json> = added
        .iter()
        .filter_map(|&i| {
            let mut c = target[i].card.clone()?;
            let o = c.as_object_mut()?;
            o.shift_insert(0, "id".to_owned(), json!(target[i].id));
            Some(c)
        })
        .collect();
    put(&mut out, "add", add);
    let mut change = Map::new();
    for t in target.iter().filter(|t| t.tile.is_some()) {
        let Some(b) = base.iter().find(|b| b.id == t.id) else {
            continue;
        };
        if b.card == t.card {
            continue;
        }
        let tile = g.tile(place, &t.id);
        match &t.card {
            Some(c) => {
                if b.card.is_none() && tile.is_some_and(|x| x.auto_sure && x.auto == *c) {
                    continue;
                }
                change.insert(t.id.clone(), c.clone());
            }
            // The automatic card again, over a change below.
            None => {
                if let Some(x) = tile {
                    change.insert(t.id.clone(), x.auto.clone());
                }
            }
        }
    }
    if !change.is_empty() {
        out.insert("change".to_owned(), Json::Object(change));
    }
    let mut ids_base: Vec<String> = base.iter().map(|b| b.id.clone()).collect();
    ids_base.extend(added.iter().map(|&i| target[i].id.clone()));
    let ids_target: Vec<String> = target.iter().map(|t| t.id.clone()).collect();
    let moves = if fewest {
        fewest_moves(&ids_base, &ids_target)
    } else {
        named_first(target)
    };
    put(&mut out, "move", moves);
    let (hide, show) = hidden_diff(base, target, |b| b.tile.is_none());
    put(&mut out, "hide", hide);
    put(&mut out, "show", show);
    out
}

/// What to hide and show again: what changed, and what is below but no
/// longer there (`gone`, a card the old document did not keep).
fn hidden_diff(base: &[Item], target: &[Item], gone: impl Fn(&Item) -> bool) -> (Vec<Json>, Vec<Json>) {
    let mut hide = Vec::new();
    let mut show = Vec::new();
    for t in target {
        let was = base.iter().find(|b| b.id == t.id).is_some_and(|b| b.hidden);
        if t.hidden && !was {
            hide.push(json!(t.id));
        } else if !t.hidden && was {
            show.push(json!(t.id));
        }
    }
    for b in base {
        if !b.hidden && gone(b) && !target.iter().any(|t| t.id == b.id) {
            hide.push(json!(b.id));
        }
    }
    (hide, show)
}

/// Converts a document of format 1 to a layer of format 2 over `below`
/// (the layers it goes on, of format 2: none for the home's, the home's for
/// a person's). `sees_all`: whether its owner sees every device, so that
/// the fewest moves may be kept.
pub fn convert(doc: &Json, below: &[Json], g: &Generated, sees_all: bool) -> Json {
    let mut ids = Ids::new(below);
    let doc_places: Vec<&str> = doc
        .get("rooms")
        .and_then(Json::as_object)
        .map(|o| {
            o.keys()
                .map(String::as_str)
                .filter(|p| g.sections.contains_key(*p))
                .collect()
        })
        .unwrap_or_default();
    let places: Vec<&str> = named_places(below, &doc_places)
        .into_iter()
        .filter(|p| g.sections.contains_key(*p))
        .collect();
    let base = merge(below, g, &places);
    let mut target = render_v1(doc, g, &places);
    let mut out = Map::new();
    out.insert("format".to_owned(), json!(super::FORMAT));
    if target.favourites != base.favourites {
        out.insert("favourites".to_owned(), Json::Array(target.favourites.clone()));
    }
    if target.status_lines != base.status_lines {
        out.insert("status_lines".to_owned(), json!(target.status_lines));
    }
    if target.badges != base.badges {
        out.insert("badges".to_owned(), json!(target.badges));
    }
    // Rooms: per floor, and the rooms in no floor.
    let mut rooms = Map::new();
    let mut moves = Vec::new();
    let mut hide = Vec::new();
    let mut show = Vec::new();
    for (i, t) in target.groups.iter().enumerate() {
        let b = base.groups.get(i).map(Vec::as_slice).unwrap_or_default();
        let sure = g.groups.get(i).is_some_and(|x| x.1);
        let tid: Vec<String> = t.iter().map(|x| x.id.clone()).collect();
        let bid: Vec<String> = b.iter().map(|x| x.id.clone()).collect();
        moves.extend(if sure && sees_all {
            fewest_moves(&bid, &tid)
        } else {
            named_first(t)
        });
        let (h, s) = hidden_diff(b, t, |_| false);
        hide.extend(h);
        show.extend(s);
    }
    put(&mut rooms, "move", moves);
    put(&mut rooms, "hide", hide);
    put(&mut rooms, "show", show);
    if !rooms.is_empty() {
        out.insert("rooms".to_owned(), Json::Object(rooms));
    }
    let mut out_places = Map::new();
    for p in &places {
        let b = base.places.get(*p).map(Vec::as_slice).unwrap_or_default();
        let Some(t) = target.places.get_mut(*p) else {
            continue;
        };
        let sure = g.sections.get(*p).is_some_and(|s| s.sure);
        let ch = diff_cards(b, t, sure && sees_all, g, p, &mut ids);
        if !ch.is_empty() {
            out_places.insert((*p).to_owned(), Json::Object(ch));
        }
    }
    if !out_places.is_empty() {
        out.insert("places".to_owned(), Json::Object(out_places));
    }
    // Pages: changes to those below, new ones, and their order.
    let mut pages = Vec::new();
    let mut page_hide = Vec::new();
    let mut page_show = Vec::new();
    for tp in target.pages.iter_mut() {
        let mut entry = Map::new();
        entry.insert("id".to_owned(), json!(tp.id));
        match base.pages.iter().find(|b| b.id == tp.id) {
            Some(bp) => {
                if tp.name != bp.name {
                    entry.insert("name".to_owned(), json!(tp.name));
                }
                if tp.icon != bp.icon {
                    entry.insert("icon".to_owned(), json!(tp.icon));
                }
                if bp.hidden {
                    page_show.push(json!(tp.id));
                }
                entry.extend(diff_cards(&bp.cards, &mut tp.cards, true, g, "", &mut ids));
            }
            None => {
                entry.insert("name".to_owned(), json!(tp.name));
                if !tp.icon.is_empty() {
                    entry.insert("icon".to_owned(), json!(tp.icon));
                }
                let mut ch = diff_cards(&[], &mut tp.cards, true, g, "", &mut ids);
                // A new page's cards are in their order as added.
                ch.shift_remove("move");
                entry.extend(ch);
            }
        }
        if entry.len() > 1 || !base.pages.iter().any(|b| b.id == tp.id) {
            pages.push(Json::Object(entry));
        }
    }
    for bp in &base.pages {
        if !bp.hidden && !target.pages.iter().any(|t| t.id == bp.id) {
            page_hide.push(json!(bp.id));
        }
    }
    if !pages.is_empty() {
        out.insert("pages".to_owned(), Json::Array(pages));
    }
    let mut bid: Vec<String> = base.pages.iter().map(|p| p.id.clone()).collect();
    bid.extend(
        target
            .pages
            .iter()
            .filter(|t| !base.pages.iter().any(|b| b.id == t.id))
            .map(|t| t.id.clone()),
    );
    let tid: Vec<String> = target.pages.iter().map(|p| p.id.clone()).collect();
    let mut order = Map::new();
    put(&mut order, "move", fewest_moves(&bid, &tid));
    put(&mut order, "hide", page_hide);
    put(&mut order, "show", page_show);
    if !order.is_empty() {
        out.insert("page_order".to_owned(), Json::Object(order));
    }
    Json::Object(out)
}

// ------------------------------------------------------------ stored layers

/// A stored layer.
#[derive(Debug, Clone)]
pub struct Stored {
    pub home: String,
    pub owner: String,
    pub doc: Json,
}

fn format_of(doc: &Json) -> i64 {
    doc.get("format").and_then(Json::as_i64).unwrap_or(0)
}

/// Every stored layer of each home that has one of format 1, the home's
/// first.
pub fn stored_v1(conn: &Connection) -> Result<Vec<Stored>, String> {
    let mut st = conn
        .prepare("SELECT home, owner, document FROM screen ORDER BY home, owner = 'home' DESC, owner")
        .map_err(|e| e.to_string())?;
    let rows: Vec<Stored> = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|(home, owner, text)| Stored {
            home,
            owner,
            doc: serde_json::from_str(&text).unwrap_or(Json::Null),
        })
        .collect();
    let homes: HashSet<String> = rows
        .iter()
        .filter(|s| format_of(&s.doc) == 1)
        .map(|s| s.home.clone())
        .collect();
    Ok(rows.into_iter().filter(|s| homes.contains(&s.home)).collect())
}

/// Converts the layers of format 1 among `rows` (from [`stored_v1`]): the
/// home's over the generated screen, each person's over the home's. Answers
/// what to keep, by home and owner; a document that does not read as
/// format 1 is left as it is, with a warning.
pub fn upgrade(rows: &[Stored], m: &Model) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut homes: Vec<&str> = rows.iter().map(|s| s.home.as_str()).collect();
    homes.dedup();
    for home in homes {
        let g = Generated::of(m, home);
        let mine: Vec<&Stored> = rows.iter().filter(|s| s.home == home).collect();
        let mut home_layer = json!({ "format": super::FORMAT });
        for s in &mine {
            let below: Vec<Json> = if s.owner == "home" {
                Vec::new()
            } else {
                vec![home_layer.clone()]
            };
            let sees = match s.owner.strip_prefix("person:") {
                Some(p) => sees_all(m, p, home),
                None => true,
            };
            if format_of(&s.doc) != 1 {
                if s.owner == "home" {
                    home_layer = s.doc.clone();
                }
                continue;
            }
            match super::check_any(&s.doc, &below, &g, sees) {
                Ok((doc, text)) => {
                    if s.owner == "home" {
                        home_layer = doc;
                    }
                    out.push((s.home.clone(), s.owner.clone(), text));
                }
                Err(p) => tracing::warn!(
                    "the home screen of {} in {}: {} at {}, kept as it was",
                    s.owner,
                    s.home,
                    p.message,
                    p.at
                ),
            }
        }
    }
    out
}

/// Keeps converted layers in place of those of format 1, together.
pub fn write_upgraded(conn: &Connection, rows: &[(String, String, String)]) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (home, owner, text) in rows {
        tx.execute(
            "UPDATE screen SET document = ?3 WHERE home = ?1 AND owner = ?2",
            params![home, owner, text],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Converts every stored layer of format 1 (when the core starts). The
/// model is the started core's; answers how many were converted.
pub fn upgrade_stored(conn: &Connection, m: &Model) -> Result<usize, String> {
    let rows = stored_v1(conn)?;
    let done = upgrade(&rows, m);
    write_upgraded(conn, &done)?;
    Ok(done.len())
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
