//! The home screen's layers (`Screen` in the API, format 2). The screen a
//! person sees is the generated screen (the floors and rooms, each place's
//! devices with their automatic cards), then the home's layer, then the
//! layer of the one group whose screen they follow, then their own; a wall
//! panel's is the generated screen, the home's layer and the panel's. The
//! browser merges them: each layer holds only what it changes over the ones
//! before (favourites, cards added, changed, moved, hidden and shown again,
//! rooms and floors moved and hidden, pages), and may hold a layout of its
//! own for a kind of screen (phone, wide, panel), which that kind uses in
//! its place. A layer is checked here when it is saved and kept as it was
//! sent; the core never merges layers for a view. Checking it keeps every
//! stored layer within the limits written in the contract, so a screen
//! never has to cope with one that is not. Whose a layer is ([`Owner`])
//! changes nothing in it.
//!
//! Format 1 (one whole arrangement per person or for the home) is read and
//! converted to format 2 (`convert.rs`): when the core starts, and when one
//! is sent or brought in with a home.
//!
//! The limits are the contract's (`docs/contracts/api.md`, "The home
//! screen").

mod convert;
#[cfg(test)]
mod tests;
mod v1;

use std::collections::HashSet;

use serde_json::{Map, Value as Json};

pub use convert::{
    Generated, Stored, convert, fewest_moves, sees_all, stored_v1, upgrade, upgrade_stored, write_upgraded,
};

/// The format of a layer this core writes.
pub const FORMAT: i64 = 2;
/// The largest layer, as JSON.
pub const MAX_BYTES: usize = 64 * 1024;
/// Favourites, shown first.
pub const MAX_FAVOURITES: usize = 50;
/// Places in `places`; rooms and floors moved, hidden and shown in
/// `rooms`, pages in `page_order` (each list).
pub const MAX_ROOMS: usize = 200;
/// Per place: cards added, changed, moved, hidden and shown (each).
pub const MAX_ROOM_CARDS: usize = 500;
/// Pages of one's own in a layer.
pub const MAX_PAGES: usize = 20;
/// Per page: cards added, changed, moved, hidden and shown (each).
pub const MAX_PAGE_CARDS: usize = 100;
/// Values one device card shows.
pub const MAX_SHOWN: usize = 4;
/// A card's or a page's name, in characters.
pub const MAX_NAME: usize = 60;
/// A note, in characters.
pub const MAX_TEXT: usize = 500;
/// An id of a device, part, place, capability or value.
pub const MAX_ID: usize = 64;
/// A card's id: a device and one of its parts at the longest.
pub const MAX_CARD_ID: usize = 129;
/// How many hours or days a forecast card shows at most.
pub const MAX_FORECAST: u64 = 12;
/// How many items a list card shows at most.
pub const MAX_LIST_ITEMS: u64 = 20;
/// Tests in one condition, in all its levels.
pub const MAX_TESTS: usize = 5;
/// Conditions in one `all` or `any`.
pub const MAX_JOINED: usize = 5;
/// Values a graph shows besides its first.
pub const MAX_MORE_VALUES: usize = 3;
/// How many entries an activity card shows at most.
pub const MAX_ACTIVITY_ITEMS: u64 = 20;
/// The places a clock card shows at most.
pub const MAX_CLOCK_ZONES: usize = 8;
/// The letters of a clock's label for a place, at most ("LDN:", "London").
pub const MAX_CLOCK_LABEL: usize = 24;
/// The letters of a card's own id after `c_`, at most.
const MAX_OWN_ID: usize = 30;
/// The days an agenda card shows: today, or today and tomorrow.
pub const MAX_AGENDA_DAYS: u64 = 2;
/// The calendars an agenda card names at most.
pub const MAX_AGENDA_CALENDARS: usize = 20;
/// The events an agenda card shows at most.
pub const MAX_AGENDA_ITEMS: u64 = 20;
/// A calendar's id on an agenda card, at most: a device (`d_…`) or a
/// holiday layer (`holidays:<area>`), as `GET /calendars` names it.
const MAX_CALENDAR_ID: usize = 80;
/// A set of calendars' id (`/calendar/view`), at most.
const MAX_SET_ID: usize = 32;

/// The themes there are (`Screen.look`); the browser makes their colours.
const THEMES: [&str; 7] = ["homesm", "ocean", "violet", "rose", "sunset", "graphite", "night"];
/// Light or dark, as `Screen.look` says it.
const LOOK_MODES: [&str; 3] = ["auto", "light", "dark"];
/// How strongly the page covers its background picture at most, in percent.
const MAX_DIM: u64 = 90;
/// A web card's address, at most.
pub const MAX_WEB_URL: usize = 1024;
/// What is placed on one picture card at most.
pub const MAX_PICTURE_ITEMS: usize = 40;
/// The kinds of device a marketplace card is given at most, the devices of
/// each, and the settings a person chooses of it.
pub const MAX_SLOTS: usize = 8;
pub const MAX_SLOT_PARTS: usize = 20;
pub const MAX_CARD_SETTINGS: usize = 12;
/// A marketplace card's setting that is a text, in characters.
pub const MAX_SETTING_TEXT: usize = 200;

/// The card types. One someone made has the type marketplace, and its
/// options name the item (docs/contracts/cards.md).
pub const CARD_TYPES: [&str; 26] = [
    "device",
    "room",
    "group",
    "graph",
    "gauge",
    "forecast",
    "button",
    "media",
    "thermostat",
    "list",
    "text",
    // At a glance: the power and energy, the time, what happened.
    "energy",
    "clock",
    "activity",
    // A filter: the tiles of the devices of a kind, in a place, in a state.
    "filter",
    // Lists: what is due today across them; a list of chores by person.
    "today",
    "chores",
    // The rain radar around the home (docs/maps.md, "Rain radar").
    "radar",
    // Where the household and their things are now (zones.rs).
    "map",
    // One conversation of chat, placed by a member of it alone
    // ([`placed_chats`]; docs/contracts/api.md, "The Chat card").
    "chat",
    // Next up in the calendars, today and tomorrow (docs/contracts/api.md,
    // "Calendars").
    "agenda",
    // A camera's latest still (stills.rs).
    "camera",
    // A floor's plan as it is now.
    "plan",
    // A web page, framed by the browser.
    "web",
    // A picture with devices and buttons placed on it (screen_pictures.rs).
    "picture",
    // A card installed from the marketplace, run by the browser in a frame.
    "marketplace",
];
/// What a card of a type may not name: an energy card shows a device or
/// the home, a clock, a Today card, a rain radar, a map, a Chat card and an
/// agenda nothing (a Chat card names its conversation, an agenda its calendars, in
/// their options, as a web page its address, a picture what is placed on it
/// and a marketplace card its item and devices), an activity card a place or
/// the home, a camera card its camera, a floor plan its floor.
const NAMES_NOTHING: [(&str, &[&str]); 13] = [
    ("energy", &["place"]),
    ("clock", &["device", "part", "place"]),
    ("activity", &["device", "part"]),
    ("today", &["device", "part", "place"]),
    ("radar", &["device", "part", "place"]),
    ("map", &["device", "part", "place"]),
    ("chat", &["device", "part", "place"]),
    ("agenda", &["device", "part", "place"]),
    ("camera", &["place"]),
    ("plan", &["device", "part"]),
    ("web", &["device", "part", "place"]),
    ("picture", &["device", "part", "place"]),
    ("marketplace", &["device", "part", "place"]),
];
/// The types that are a device's own card in its place.
pub const OWN_TYPES: [&str; 6] = ["device", "forecast", "media", "thermostat", "list", "camera"];
const SIZES: [&str; 4] = ["small", "wide", "large", "full"];
const PERIODS: [&str; 5] = ["PT6H", "PT12H", "P1D", "P3D", "P7D"];
const ROOM_SHOWS: [&str; 4] = ["temperature", "humidity", "lights", "open"];
/// What a device card can show of a total in place of its reading.
const TOTALS: [&str; 1] = ["today"];
/// The badges at the top of the home screen, in their order when no layer
/// chooses.
pub const BADGES: [&str; 6] = ["mode", "people", "alarm", "weather", "energy", "alerts"];
/// Who is home, for a card's condition.
const PEOPLE: [&str; 5] = [
    "someone_home",
    "nobody_home",
    "everyone_asleep",
    "visitors_home",
    "on_holiday",
];
/// The sun, for a card's condition.
const SUN: [&str; 2] = ["down", "up"];
/// The home's modes, for a card's condition.
const MODES: [&str; 4] = ["home", "away", "night", "holiday"];
/// The kinds of screen, for a card's condition.
const SCREENS: [&str; 3] = ["phone", "wide", "panel"];
/// The days of the week, for a card's condition.
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/// What a filter card shows of its parts.
const FILTER_STATES: [&str; 5] = ["on", "open", "offline", "battery", "any"];
/// What a tap or a hold on a card does.
const ACTIONS: [&str; 4] = ["switch", "open", "page", "run"];
/// The items of a place's status line, in their order when no layer
/// chooses.
pub const STATUS_ITEMS: [&str; 8] = [
    "water",
    "smoke",
    "temperature",
    "lights",
    "open",
    "unlocked",
    "playing",
    "humidity",
];
/// Card types whose tap is their own, or that have none (a clock; what
/// happened, whose entries each open their device; a rain radar, which opens
/// the radar's page; a map, which opens the page Map; a Chat card, whose messages and field are its own; a
/// floor plan, whose lamps are switched on it; a web page, a picture and a
/// marketplace card, whose own parts are touched), so they take no `tap` or
/// `hold`.
const OWN_TAP: [&str; 12] = [
    "group",
    "button",
    "text",
    "clock",
    "activity",
    "radar",
    "map",
    "chat",
    "plan",
    "web",
    "picture",
    "marketplace",
];

/// Whose a layer is, as the core keeps it (`screen.owner`): the home's
/// (`home`), a person's (`person:<id>`), a group's (`group:<id>`) or a wall
/// panel's (`panel:<id>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    Home,
    Person(String),
    Group(String),
    Panel(String),
}

impl Owner {
    /// An owner as it is kept; `None` for anything else.
    pub fn parse(s: &str) -> Option<Owner> {
        if s == "home" {
            return Some(Owner::Home);
        }
        let (kind, id) = s.split_once(':')?;
        let ok =
            |prefix: &str| id.len() <= MAX_ID && id.strip_prefix(prefix).is_some_and(|r| plain(r, 1, MAX_ID));
        match kind {
            "person" if ok("u_") => Some(Owner::Person(id.to_owned())),
            "group" if ok("g_") => Some(Owner::Group(id.to_owned())),
            "panel" if ok("pn_") => Some(Owner::Panel(id.to_owned())),
            _ => None,
        }
    }

    /// As it is kept.
    pub fn key(&self) -> String {
        match self {
            Owner::Home => "home".into(),
            Owner::Person(id) => format!("person:{id}"),
            Owner::Group(id) => format!("group:{id}"),
            Owner::Panel(id) => format!("panel:{id}"),
        }
    }
}

/// What is wrong, and where: a JSON Pointer into the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub at: String,
    pub message: String,
}

type Check<T = ()> = Result<T, Problem>;

fn bad<T>(at: &str, message: impl Into<String>) -> Check<T> {
    Err(Problem {
        at: at.to_owned(),
        message: message.into(),
    })
}

/// A JSON Pointer's step for a key (RFC 6901).
fn step(at: &str, key: &str) -> String {
    format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn object<'a>(v: &'a Json, at: &str) -> Check<&'a Map<String, Json>> {
    match v.as_object() {
        Some(o) => Ok(o),
        None => bad(at, "an object"),
    }
}

fn array<'a>(v: &'a Json, at: &str, max: usize) -> Check<&'a Vec<Json>> {
    match v.as_array() {
        Some(a) if a.len() <= max => Ok(a),
        Some(_) => bad(at, format!("at most {max}")),
        None => bad(at, "a list"),
    }
}

/// Only these keys.
fn keys(o: &Map<String, Json>, at: &str, known: &[&str], what: &str) -> Check {
    match o.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => bad(&step(at, k), format!("not part of {what}")),
        None => Ok(()),
    }
}

/// A string of `min` to `max` characters.
fn text<'a>(v: &'a Json, at: &str, min: usize, max: usize) -> Check<&'a str> {
    let Some(s) = v.as_str() else {
        return bad(at, "a text");
    };
    let n = s.chars().count();
    if n < min || n > max {
        return bad(
            at,
            if min > 0 {
                format!("{min} to {max} characters")
            } else {
                format!("at most {max} characters")
            },
        );
    }
    Ok(s)
}

fn id(v: &Json, at: &str) -> Check<String> {
    text(v, at, 1, MAX_ID).map(str::to_owned)
}

fn one_of(v: &Json, at: &str, allowed: &[&str]) -> Check<String> {
    match v.as_str() {
        Some(s) if allowed.contains(&s) => Ok(s.to_owned()),
        _ => bad(at, format!("one of {}", allowed.join(", "))),
    }
}

fn boolean(v: &Json, at: &str) -> Check {
    if v.is_boolean() {
        Ok(())
    } else {
        bad(at, "true or false")
    }
}

fn whole(v: &Json, at: &str, min: u64, max: u64) -> Check<u64> {
    match v.as_u64() {
        Some(n) if (min..=max).contains(&n) => Ok(n),
        _ => bad(at, format!("a whole number from {min} to {max}")),
    }
}

fn number(v: &Json, at: &str) -> Check<f64> {
    match v.as_f64() {
        Some(n) if n.is_finite() => Ok(n),
        _ => bad(at, "a number"),
    }
}

/// `^[a-z][a-z0-9_]{0,max-1}$`: a kind, a routine's or a scene's id.
fn name_id(v: &Json, at: &str, max: usize) -> Check {
    let ok = v.as_str().is_some_and(|s| {
        let mut c = s.chars();
        s.len() <= max
            && c.next().is_some_and(|f| f.is_ascii_lowercase())
            && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
    });
    if ok { Ok(()) } else { bad(at, "an id") }
}

/// Small letters, digits and `_`, `min` to `max` of them.
fn plain(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A card's id, split: a card a layer added (`c_…`), or a device's card in
/// its place (`d_…`, or `d_…/<part>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardRef<'a> {
    Own,
    Device(&'a str, Option<&'a str>),
}

/// What a card's id is, when it is one.
pub fn card_ref(s: &str) -> Option<CardRef<'_>> {
    if let Some(rest) = s.strip_prefix("c_") {
        return (!rest.is_empty()
            && rest.len() <= MAX_OWN_ID
            && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
        .then_some(CardRef::Own);
    }
    let (device, part) = match s.split_once('/') {
        Some((d, p)) => (d, Some(p)),
        None => (s, None),
    };
    let ok =
        device.strip_prefix("d_").is_some_and(|d| plain(d, 1, 62)) && part.is_none_or(|p| plain(p, 1, 64));
    ok.then_some(CardRef::Device(device, part))
}

fn card_id(v: &Json, at: &str) -> Check<String> {
    match v.as_str() {
        Some(s) if card_ref(s).is_some() => Ok(s.to_owned()),
        _ => bad(at, "a card's id"),
    }
}

fn page_id(v: &Json, at: &str) -> Check<String> {
    match v.as_str() {
        Some(s) if plain(s, 1, 32) => Ok(s.to_owned()),
        _ => bad(at, "1 to 32 small letters, digits or _"),
    }
}

/// A clock's place: `home` (the home's own time zone, as it is now) or a
/// time zone's IANA name, `Europe/London`. Only its shape is checked: the
/// browser shows the time, and the core keeps no zone it does not use.
fn clock_zone(v: &Json, at: &str) -> Check {
    let ok = |s: &str| {
        s == "home"
            || (s.len() <= 64
                && s.starts_with(|c: char| c.is_ascii_alphabetic())
                && s.split('/').count() <= 3
                && s.split('/').all(|p| {
                    !p.is_empty()
                        && p.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
                }))
    };
    match v.as_str() {
        Some(s) if ok(s) => Ok(()),
        _ => bad(at, "home, or a time zone's name such as Europe/London"),
    }
}

/// The badges, in order, each once.
fn badges(v: &Json, at: &str) -> Check {
    let mut seen = HashSet::new();
    for (i, x) in array(v, at, BADGES.len())?.iter().enumerate() {
        let b = one_of(x, &format!("{at}/{i}"), &BADGES)?;
        if !seen.insert(b) {
            return bad(&format!("{at}/{i}"), "named twice");
        }
    }
    Ok(())
}

/// How the app looks: a theme, an accent colour, light or dark.
fn look(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    keys(o, at, &["theme", "accent", "mode"], "a look")?;
    if let Some(x) = o.get("theme") {
        one_of(x, &step(at, "theme"), &THEMES)?;
    }
    if let Some(x) = o.get("mode") {
        one_of(x, &step(at, "mode"), &LOOK_MODES)?;
    }
    if let Some(x) = o.get("accent") {
        let ok = x.as_str().and_then(|s| s.strip_prefix('#')).is_some_and(|h| {
            h.len() == 6
                && h.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
        if !ok {
            return bad(
                &step(at, "accent"),
                "a colour, # and six small hexadecimal digits",
            );
        }
    }
    Ok(())
}

/// The id of a picture kept for the home's screens
/// ([`crate::screen_pictures`]).
fn picture_id(v: &Json, at: &str) -> Check {
    if v.as_str().is_some_and(crate::screen_pictures::is_id) {
        Ok(())
    } else {
        bad(at, "a picture's id, pic_ and its letters")
    }
}

/// The picture behind a page, or `null` for none.
fn background(v: &Json, at: &str) -> Check {
    if v.is_null() {
        return Ok(());
    }
    let o = object(v, at)?;
    keys(o, at, &["picture", "dim", "blur"], "a background")?;
    match o.get("picture") {
        Some(x) => picture_id(x, &step(at, "picture"))?,
        None => return bad(&step(at, "picture"), "required"),
    }
    if let Some(x) = o.get("dim") {
        whole(x, &step(at, "dim"), 0, MAX_DIM)?;
    }
    if let Some(x) = o.get("blur") {
        boolean(x, &step(at, "blur"))?;
    }
    Ok(())
}

/// A web card's address: http or https, no sign-in in it, and not the
/// reader's own machine, whose other programs a page must not reach with
/// this home's address (docs/contracts/api.md, "Web pages on a card").
fn web_url(v: &Json, at: &str) -> Check {
    let s = text(v, at, 1, MAX_WEB_URL)?;
    let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) else {
        return bad(at, "an address that begins with https:// or http://");
    };
    if s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return bad(at, "an address without spaces or backslashes");
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.contains('@') {
        return bad(at, "an address without a name or a password in it");
    }
    let name = match host.strip_prefix('[') {
        Some(six) => six.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    }
    .trim_end_matches('.')
    .to_ascii_lowercase();
    if name.is_empty() {
        return bad(at, "an address with a host");
    }
    let own = name == "localhost"
        || name.ends_with(".localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.to_canonical().is_loopback() || a.is_unspecified());
    if own {
        return bad(at, "not an address of the machine it is read on");
    }
    Ok(())
}

/// What is placed on a picture card: a device, one of its values, or a
/// button that opens a page or runs a routine or a scene.
fn picture_item(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    keys(
        o,
        at,
        &[
            "x",
            "y",
            "device",
            "part",
            "capability",
            "value",
            "icon",
            "name",
            "tap",
        ],
        "what is placed on a picture",
    )?;
    for k in ["x", "y"] {
        let a = step(at, k);
        match o.get(k) {
            Some(x) if (0.0..=100.0).contains(&number(x, &a)?) => {}
            Some(_) => return bad(&a, "a number from 0 to 100"),
            None => return bad(&a, "required"),
        }
    }
    for k in ["device", "part", "capability", "value"] {
        if let Some(x) = o.get(k) {
            id(x, &step(at, k))?;
        }
    }
    let needs: &[&str] = if o.contains_key("capability") || o.contains_key("value") {
        &["capability", "value", "part", "device"]
    } else if o.contains_key("part") {
        &["device"]
    } else {
        &[]
    };
    if let Some(k) = needs.iter().find(|k| !o.contains_key(**k)) {
        return bad(&step(at, k), "required with the rest of what it names");
    }
    if let Some(x) = o.get("icon") {
        text(x, &step(at, "icon"), 1, 40)?;
    }
    if let Some(x) = o.get("name") {
        text(x, &step(at, "name"), 1, MAX_NAME)?;
    }
    let ta = step(at, "tap");
    match o.get("tap") {
        Some(x) => {
            action(x, &ta)?;
            let does = x.get("action").and_then(Json::as_str).unwrap_or_default();
            if !o.contains_key("device") && !matches!(does, "page" | "run") {
                return bad(&step(&ta, "action"), "page or run, without a device");
            }
        }
        None if !o.contains_key("device") => return bad(at, "a device, or what a tap does"),
        None => {}
    }
    Ok(())
}

/// The options of a marketplace card: its item, the devices it is given and
/// what the person chose of its settings. The core knows their shape and
/// limits; which there are is the item's manifest's to say, which the
/// browser reads (docs/contracts/cards.md).
fn marketplace_options(o: &Map<String, Json>, at: &str) -> Check {
    keys(
        o,
        at,
        &["item", "devices", "settings"],
        "a marketplace card's options",
    )?;
    let a = step(at, "item");
    match o.get("item") {
        Some(x) if x.as_str().is_some_and(crate::cards::is_item) => {}
        Some(_) => return bad(&a, "an item's id, <publisher>.<name>"),
        None => return bad(&a, "required"),
    }
    let named = |k: &str, a: &str, max: usize, n: usize| -> Check {
        if n > max {
            return bad(a, format!("at most {max}"));
        }
        if !crate::cards::is_name(k) {
            return bad(
                &step(a, k),
                "a name of small letters, digits and _, a letter first",
            );
        }
        Ok(())
    };
    if let Some(v) = o.get("devices") {
        let a = step(at, "devices");
        let slots = object(v, &a)?;
        for (k, list) in slots {
            named(k, &a, MAX_SLOTS, slots.len())?;
            let la = step(&a, k);
            let list = array(list, &la, MAX_SLOT_PARTS)?;
            if list.is_empty() {
                return bad(&la, "at least one device");
            }
            for (i, x) in list.iter().enumerate() {
                let xa = format!("{la}/{i}");
                let xo = object(x, &xa)?;
                keys(xo, &xa, &["device", "part"], "a device of a card")?;
                match xo.get("device") {
                    Some(d) => id(d, &step(&xa, "device"))?,
                    None => return bad(&step(&xa, "device"), "required"),
                };
                if let Some(p) = xo.get("part") {
                    id(p, &step(&xa, "part"))?;
                }
            }
        }
    }
    if let Some(v) = o.get("settings") {
        let a = step(at, "settings");
        let set = object(v, &a)?;
        for (k, x) in set {
            named(k, &a, MAX_CARD_SETTINGS, set.len())?;
            let xa = step(&a, k);
            match x {
                Json::String(_) => {
                    text(x, &xa, 0, MAX_SETTING_TEXT)?;
                }
                Json::Bool(_) => {}
                _ => {
                    number(x, &xa)?;
                }
            }
        }
    }
    Ok(())
}

/// The options of a card, by its type.
fn options(kind: &str, o: &Map<String, Json>, at: &str) -> Check {
    let get = |k: &str| o.get(k).map(|v| (v, step(at, k)));
    let need = |k: &str| match o.get(k) {
        Some(v) => Ok((v, step(at, k))),
        None => bad(&step(at, k), "required"),
    };
    match kind {
        "device" => {
            keys(o, at, &["show", "controls"], "a device card's options")?;
            if let Some((v, a)) = get("show") {
                let list = array(v, &a, MAX_SHOWN)?;
                if list.is_empty() {
                    return bad(&a, "at least one value");
                }
                for (i, x) in list.iter().enumerate() {
                    let xa = format!("{a}/{i}");
                    let xo = object(x, &xa)?;
                    keys(xo, &xa, &["part", "capability", "value", "total"], "a value")?;
                    for k in ["capability", "value"] {
                        match xo.get(k) {
                            Some(s) => id(s, &step(&xa, k))?,
                            None => return bad(&step(&xa, k), "required"),
                        };
                    }
                    if let Some(p) = xo.get("part") {
                        id(p, &step(&xa, "part"))?;
                    }
                    if let Some(t) = xo.get("total") {
                        one_of(t, &step(&xa, "total"), &TOTALS)?;
                    }
                }
            }
            if let Some((v, a)) = get("controls") {
                boolean(v, &a)?;
            }
        }
        "room" => {
            keys(o, at, &["show"], "a room card's options")?;
            if let Some((v, a)) = get("show") {
                let list = array(v, &a, ROOM_SHOWS.len())?;
                if list.is_empty() {
                    return bad(&a, "at least one");
                }
                let mut seen = HashSet::new();
                for (i, x) in list.iter().enumerate() {
                    let s = one_of(x, &format!("{a}/{i}"), &ROOM_SHOWS)?;
                    if !seen.insert(s) {
                        return bad(&format!("{a}/{i}"), "named twice");
                    }
                }
            }
        }
        "group" => {
            keys(o, at, &["kind"], "a group card's options")?;
            let (v, a) = need("kind")?;
            name_id(v, &a, 40)?;
        }
        "graph" | "gauge" => {
            let known: &[&str] = if kind == "graph" {
                &["capability", "value", "period", "more"]
            } else {
                &["capability", "value", "min", "max"]
            };
            keys(o, at, known, "the card's options")?;
            for k in ["capability", "value"] {
                let (v, a) = need(k)?;
                id(v, &a)?;
            }
            if let Some((v, a)) = get("period") {
                one_of(v, &a, &PERIODS)?;
            }
            if let Some((v, a)) = get("more") {
                let list = array(v, &a, MAX_MORE_VALUES)?;
                if list.is_empty() {
                    return bad(&a, "at least one value");
                }
                for (i, x) in list.iter().enumerate() {
                    let xa = format!("{a}/{i}");
                    let xo = object(x, &xa)?;
                    keys(xo, &xa, &["device", "part", "capability", "value"], "a value")?;
                    for k in ["device", "part", "capability", "value"] {
                        match xo.get(k) {
                            Some(s) => id(s, &step(&xa, k))?,
                            None => return bad(&step(&xa, k), "required"),
                        };
                    }
                }
            }
            let min = get("min").map(|(v, a)| number(v, &a)).transpose()?;
            let max = get("max").map(|(v, a)| number(v, &a)).transpose()?;
            if let (Some(lo), Some(hi)) = (min, max)
                && lo >= hi
            {
                return bad(&step(at, "max"), "above the lowest end");
            }
        }
        "forecast" => {
            keys(o, at, &["view", "count"], "a forecast card's options")?;
            if let Some((v, a)) = get("view") {
                one_of(v, &a, &["hours", "days"])?;
            }
            if let Some((v, a)) = get("count") {
                whole(v, &a, 1, MAX_FORECAST)?;
            }
        }
        "button" => {
            keys(o, at, &["routine", "scene"], "a button card's options")?;
            match (get("routine"), get("scene")) {
                (Some((v, a)), None) | (None, Some((v, a))) => name_id(v, &a, 64)?,
                (Some(_), Some(_)) => return bad(at, "a routine or a scene, not both"),
                (None, None) => return bad(at, "a routine or a scene"),
            }
        }
        "media" => {
            keys(o, at, &["volume"], "a media card's options")?;
            if let Some((v, a)) = get("volume") {
                boolean(v, &a)?;
            }
        }
        "thermostat" => {
            keys(o, at, &["modes"], "a thermostat card's options")?;
            if let Some((v, a)) = get("modes") {
                boolean(v, &a)?;
            }
        }
        "list" => {
            keys(o, at, &["items"], "a list card's options")?;
            if let Some((v, a)) = get("items") {
                whole(v, &a, 1, MAX_LIST_ITEMS)?;
            }
        }
        "text" => {
            keys(o, at, &["text", "style"], "a text card's options")?;
            let (v, a) = need("text")?;
            text(v, &a, 1, MAX_TEXT)?;
            if let Some((v, a)) = get("style") {
                one_of(v, &a, &["heading", "note"])?;
            }
        }
        "energy" | "radar" | "map" | "camera" | "plan" => keys(o, at, &[], "the card's options")?,
        "web" => {
            keys(o, at, &["url"], "a web card's options")?;
            let (v, a) = need("url")?;
            web_url(v, &a)?;
        }
        "picture" => {
            keys(o, at, &["picture", "items"], "a picture card's options")?;
            let (v, a) = need("picture")?;
            picture_id(v, &a)?;
            if let Some((v, a)) = get("items") {
                for (i, x) in array(v, &a, MAX_PICTURE_ITEMS)?.iter().enumerate() {
                    picture_item(x, &format!("{a}/{i}"))?;
                }
            }
        }
        "marketplace" => marketplace_options(o, at)?,
        "clock" => {
            keys(
                o,
                at,
                &["zones", "date", "seconds", "offsets"],
                "a clock card's options",
            )?;
            if let Some((v, a)) = get("zones") {
                let list = array(v, &a, MAX_CLOCK_ZONES)?;
                if list.is_empty() {
                    return bad(&a, "at least one place");
                }
                for (i, x) in list.iter().enumerate() {
                    let xa = format!("{a}/{i}");
                    let xo = object(x, &xa)?;
                    keys(xo, &xa, &["zone", "label"], "a place of a clock")?;
                    match xo.get("zone") {
                        Some(z) => clock_zone(z, &step(&xa, "zone"))?,
                        None => return bad(&step(&xa, "zone"), "required"),
                    }
                    if let Some(l) = xo.get("label") {
                        text(l, &step(&xa, "label"), 1, MAX_CLOCK_LABEL)?;
                    }
                }
            }
            for k in ["date", "seconds", "offsets"] {
                if let Some((v, a)) = get(k) {
                    boolean(v, &a)?;
                }
            }
        }
        "activity" => {
            keys(o, at, &["items"], "an activity card's options")?;
            if let Some((v, a)) = get("items") {
                whole(v, &a, 1, MAX_ACTIVITY_ITEMS)?;
            }
        }
        "today" => {
            keys(o, at, &["items"], "a Today card's options")?;
            if let Some((v, a)) = get("items") {
                whole(v, &a, 1, MAX_LIST_ITEMS)?;
            }
        }
        "chores" => keys(o, at, &[], "the card's options")?,
        "chat" => {
            keys(o, at, &["conversation"], "a Chat card's options")?;
            let (v, a) = need("conversation")?;
            if !v.as_str().is_some_and(conversation_id) {
                return bad(&a, "a conversation's id, cv_ and its letters");
            }
        }
        "agenda" => {
            keys(
                o,
                at,
                &["days", "calendars", "set", "items"],
                "an agenda card's options",
            )?;
            if let Some((v, a)) = get("days") {
                whole(v, &a, 1, MAX_AGENDA_DAYS)?;
            }
            if let Some((v, a)) = get("calendars") {
                let list = array(v, &a, MAX_AGENDA_CALENDARS)?;
                let mut seen = HashSet::new();
                for (i, x) in list.iter().enumerate() {
                    let id = text(x, &format!("{a}/{i}"), 1, MAX_CALENDAR_ID)?;
                    if !seen.insert(id) {
                        return bad(&format!("{a}/{i}"), "a calendar named once");
                    }
                }
            }
            if let Some((v, a)) = get("set")
                && !v.as_str().is_some_and(|s| plain(s, 1, MAX_SET_ID))
            {
                return bad(&a, "a set's id");
            }
            if let Some((v, a)) = get("items") {
                whole(v, &a, 1, MAX_AGENDA_ITEMS)?;
            }
        }
        "filter" => {
            keys(o, at, &["kind", "state", "below"], "a filter card's options")?;
            if let Some((v, a)) = get("kind") {
                name_id(v, &a, 40)?;
            }
            let state = get("state")
                .map(|(v, a)| one_of(v, &a, &FILTER_STATES))
                .transpose()?;
            if let Some((v, a)) = get("below") {
                if state.as_deref() != Some("battery") {
                    return bad(&a, "only with the state battery");
                }
                whole(v, &a, 1, 100)?;
            }
        }
        _ => return bad(at, "options of a card type this core does not know"),
    }
    Ok(())
}

/// When a card is shown: one test (who is home, the sun, a value compared,
/// the time and days, the home's mode, the person or a group viewing, the
/// kind of screen), or all of or any of several, one level inside another
/// at most and [`MAX_TESTS`] tests in all.
fn condition(v: &Json, at: &str) -> Check {
    let mut tests = 0;
    joined(v, at, 0, &mut tests)
}

/// A condition at a level (0 the top), counting its tests.
fn joined(v: &Json, at: &str, level: usize, tests: &mut usize) -> Check {
    let o = object(v, at)?;
    keys(
        o,
        at,
        &[
            "people", "sun", "value", "time", "mode", "person", "group", "screen", "all", "any",
        ],
        "a card's condition",
    )?;
    if o.len() != 1 {
        return bad(at, "one test, or all or any of several");
    }
    for k in ["all", "any"] {
        if let Some(x) = o.get(k) {
            let a = step(at, k);
            if level > 1 {
                return bad(&a, "one level inside another at most");
            }
            let list = array(x, &a, MAX_JOINED)?;
            if list.is_empty() {
                return bad(&a, "at least one condition");
            }
            for (i, c) in list.iter().enumerate() {
                joined(c, &format!("{a}/{i}"), level + 1, tests)?;
            }
            return Ok(());
        }
    }
    *tests += 1;
    if *tests > MAX_TESTS {
        return bad(at, format!("at most {MAX_TESTS} tests in one condition"));
    }
    if let Some(x) = o.get("people") {
        one_of(x, &step(at, "people"), &PEOPLE)?;
    }
    if let Some(x) = o.get("sun") {
        one_of(x, &step(at, "sun"), &SUN)?;
    }
    if let Some(x) = o.get("mode") {
        one_of(x, &step(at, "mode"), &MODES)?;
    }
    if let Some(x) = o.get("screen") {
        one_of(x, &step(at, "screen"), &SCREENS)?;
    }
    if let Some(x) = o.get("person") {
        id(x, &step(at, "person"))?;
    }
    if let Some(x) = o.get("group") {
        let ok = x
            .as_str()
            .and_then(|s| s.strip_prefix("g_"))
            .is_some_and(|g| plain(g, 1, 62));
        if !ok {
            return bad(&step(at, "group"), "a group's id");
        }
    }
    if let Some(x) = o.get("time") {
        time(x, &step(at, "time"))?;
    }
    if let Some(x) = o.get("value") {
        let va = step(at, "value");
        let t = object(x, &va)?;
        keys(
            t,
            &va,
            &[
                "device",
                "part",
                "capability",
                "value",
                "above",
                "below",
                "equals",
            ],
            "a value compared",
        )?;
        for k in ["device", "part", "capability", "value"] {
            match t.get(k) {
                Some(s) => id(s, &step(&va, k))?,
                None => return bad(&step(&va, k), "required"),
            };
        }
        let tests: Vec<&str> = ["above", "below", "equals"]
            .into_iter()
            .filter(|k| t.contains_key(*k))
            .collect();
        match tests[..] {
            ["equals"] => {
                let e = &t["equals"];
                if !e.is_boolean() {
                    text(e, &step(&va, "equals"), 0, MAX_ID)?;
                }
            }
            [k] => {
                number(&t[k], &step(&va, k))?;
            }
            _ => return bad(&va, "one of above, below or equals"),
        }
    }
    Ok(())
}

/// A time of day as `HH:MM`, answered in minutes after midnight.
fn clock(v: &Json, at: &str) -> Check<u32> {
    let parsed = v.as_str().and_then(|s| {
        let (h, m) = s.split_once(':')?;
        if h.len() != 2 || m.len() != 2 {
            return None;
        }
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    });
    match parsed {
        Some(n) => Ok(n),
        None => bad(at, "a time of day, HH:MM"),
    }
}

/// The time of day and the days of a condition: `from` and `to` together
/// and different, `days` each once; one of them at least.
fn time(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    keys(o, at, &["from", "to", "days"], "a time")?;
    match (o.get("from"), o.get("to")) {
        (Some(f), Some(t)) => {
            if clock(f, &step(at, "from"))? == clock(t, &step(at, "to"))? {
                return bad(&step(at, "to"), "another time than from");
            }
        }
        (Some(_), None) => return bad(&step(at, "to"), "required with from"),
        (None, Some(_)) => return bad(&step(at, "from"), "required with to"),
        (None, None) if !o.contains_key("days") => return bad(at, "from and to, or days"),
        (None, None) => {}
    }
    if let Some(d) = o.get("days") {
        let a = step(at, "days");
        let list = array(d, &a, DAYS.len())?;
        if list.is_empty() {
            return bad(&a, "at least one day");
        }
        let mut seen = HashSet::new();
        for (i, x) in list.iter().enumerate() {
            if !seen.insert(one_of(x, &format!("{a}/{i}"), &DAYS)?) {
                return bad(&format!("{a}/{i}"), "named twice");
            }
        }
    }
    Ok(())
}

/// What a tap or a hold does: the card's own, its device, a page, or a
/// routine or scene run.
fn action(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    keys(o, at, &["action", "page", "routine", "scene"], "what a tap does")?;
    let what = match o.get("action") {
        Some(x) => one_of(x, &step(at, "action"), &ACTIONS)?,
        None => return bad(&step(at, "action"), "required"),
    };
    let extra = |k: &str| o.contains_key(k).then(|| step(at, k));
    match what.as_str() {
        "page" => {
            match o.get("page") {
                Some(x) => page_id(x, &step(at, "page"))?,
                None => return bad(&step(at, "page"), "required with page"),
            };
            if let Some(a) = extra("routine").or_else(|| extra("scene")) {
                return bad(&a, "only with run");
            }
        }
        "run" => {
            if let Some(a) = extra("page") {
                return bad(&a, "only with page");
            }
            match (o.get("routine"), o.get("scene")) {
                (Some(x), None) => name_id(x, &step(at, "routine"), 64)?,
                (None, Some(x)) => name_id(x, &step(at, "scene"), 64)?,
                (Some(_), Some(_)) => return bad(at, "a routine or a scene, not both"),
                (None, None) => return bad(at, "a routine or a scene"),
            }
        }
        _ => {
            if let Some(a) = extra("page")
                .or_else(|| extra("routine"))
                .or_else(|| extra("scene"))
            {
                return bad(&a, format!("not with {what}"));
            }
        }
    }
    Ok(())
}

/// When a place's section or a page shows: a condition, or `null` for
/// always.
fn shows(v: &Json, at: &str) -> Check {
    if v.is_null() { Ok(()) } else { condition(v, at) }
}

/// A place's status line: its items in order, each once.
fn status(v: &Json, at: &str) -> Check {
    let mut seen = HashSet::new();
    for (i, x) in array(v, at, STATUS_ITEMS.len())?.iter().enumerate() {
        if !seen.insert(one_of(x, &format!("{at}/{i}"), &STATUS_ITEMS)?) {
            return bad(&format!("{at}/{i}"), "named twice");
        }
    }
    Ok(())
}

/// When each badge shows, by badge.
fn badges_when(v: &Json, at: &str) -> Check {
    for (b, c) in object(v, at)? {
        let ba = step(at, b);
        if !BADGES.contains(&b.as_str()) {
            return bad(&ba, format!("one of {}", BADGES.join(", ")));
        }
        condition(c, &ba)?;
    }
    Ok(())
}

/// What a card's `id` must be: none (format 1), its own (a card a layer
/// adds), or the id it is kept under when it has one (a card changed).
#[derive(Clone, Copy)]
enum IdRule<'a> {
    None,
    Own,
    Key(&'a str),
}

/// One card. Answers the device and part of a device card, which a list of
/// cards holds once each.
fn card(v: &Json, at: &str, rule: Option<IdRule>) -> Check<Option<(String, String)>> {
    let rule = rule.unwrap_or(IdRule::None);
    let o = object(v, at)?;
    let known: &[&str] = &[
        "id", "type", "size", "name", "device", "part", "place", "options", "when", "tap", "hold",
    ];
    keys(
        o,
        at,
        if matches!(rule, IdRule::None) {
            &known[1..]
        } else {
            known
        },
        "a card",
    )?;
    match (rule, o.get("id")) {
        (IdRule::Own, Some(x)) => {
            let s = card_id(x, &step(at, "id"))?;
            if card_ref(&s) != Some(CardRef::Own) {
                return bad(&step(at, "id"), "a card's own id, c_ and its letters");
            }
        }
        (IdRule::Own, None) => return bad(&step(at, "id"), "required"),
        (IdRule::Key(k), Some(x)) if x.as_str() != Some(k) => {
            return bad(&step(at, "id"), "the id it is kept under");
        }
        _ => {}
    }
    if let Some(w) = o.get("when") {
        condition(w, &step(at, "when"))?;
    }
    let kind = match o.get("type") {
        Some(t) => one_of(t, &step(at, "type"), &CARD_TYPES)?,
        None => return bad(&step(at, "type"), "required"),
    };
    for k in ["tap", "hold"] {
        if let Some(x) = o.get(k) {
            if OWN_TAP.contains(&kind.as_str()) {
                return bad(&step(at, k), "not on a card whose tap is its own");
            }
            action(x, &step(at, k))?;
        }
    }
    if let Some(s) = o.get("size") {
        let size = one_of(s, &step(at, "size"), &SIZES)?;
        if matches!(kind.as_str(), "radar" | "map") && size == "small" {
            return bad(&step(at, "size"), "wide, large or full: a map needs room");
        }
        if kind == "chat" && size == "small" {
            return bad(
                &step(at, "size"),
                "wide, large or full: a conversation needs room",
            );
        }
        if kind == "web" && size == "small" {
            return bad(&step(at, "size"), "wide, large or full: a page needs room");
        }
        if kind == "picture" && matches!(size.as_str(), "small" | "wide") {
            return bad(
                &step(at, "size"),
                "large or full: what is placed on it needs room to be touched",
            );
        }
        if kind == "plan" && matches!(size.as_str(), "small" | "wide") {
            return bad(
                &step(at, "size"),
                "large or full: a floor's lamps need room to be touched",
            );
        }
    }
    if let Some(n) = o.get("name") {
        text(n, &step(at, "name"), 1, MAX_NAME)?;
    }
    let mut refs = [None, None, None];
    for (i, k) in ["device", "part", "place"].into_iter().enumerate() {
        if let Some(x) = o.get(k) {
            refs[i] = Some(id(x, &step(at, k))?);
        }
    }
    if let Some((_, not)) = NAMES_NOTHING.iter().find(|(t, _)| *t == kind)
        && let Some(k) = not.iter().find(|k| o.contains_key(**k))
    {
        return bad(&step(at, k), "not part of this card");
    }
    if kind == "energy" && refs[1].is_some() && refs[0].is_none() {
        return bad(&step(at, "device"), "required with a part");
    }
    let [device, part, _] = refs;
    let needs_device = matches!(
        kind.as_str(),
        "device" | "graph" | "gauge" | "forecast" | "media" | "thermostat" | "list" | "chores" | "camera"
    );
    if needs_device && device.is_none() {
        return bad(&step(at, "device"), "required for this card");
    }
    if matches!(kind.as_str(), "graph" | "gauge") && part.is_none() {
        return bad(&step(at, "part"), "required for this card");
    }
    match o.get("options") {
        Some(x) => options(&kind, object(x, &step(at, "options"))?, &step(at, "options"))?,
        None if matches!(
            kind.as_str(),
            "group" | "graph" | "gauge" | "button" | "text" | "chat" | "web" | "picture" | "marketplace"
        ) =>
        {
            return bad(&step(at, "options"), "required for this card");
        }
        None => {}
    }
    Ok(match (kind.as_str(), device) {
        ("device", Some(d)) => Some((d, part.unwrap_or_default())),
        _ => None,
    })
}

/// A list of moves: each an id and, but for the first place, the one it
/// follows.
fn moves(v: &Json, at: &str, max: usize, each: fn(&Json, &str) -> Check<String>) -> Check {
    for (i, m) in array(v, at, max)?.iter().enumerate() {
        let ma = format!("{at}/{i}");
        let o = object(m, &ma)?;
        keys(o, &ma, &["id", "after"], "a move")?;
        let what = match o.get("id") {
            Some(x) => each(x, &step(&ma, "id"))?,
            None => return bad(&step(&ma, "id"), "required"),
        };
        if let Some(x) = o.get("after")
            && each(x, &step(&ma, "after"))? == what
        {
            return bad(&step(&ma, "after"), "another one than itself");
        }
    }
    Ok(())
}

/// A list of ids, each once.
fn id_list(v: &Json, at: &str, max: usize, each: fn(&Json, &str) -> Check<String>) -> Check {
    let mut seen = HashSet::new();
    for (i, x) in array(v, at, max)?.iter().enumerate() {
        if !seen.insert(each(x, &format!("{at}/{i}"))?) {
            return bad(&format!("{at}/{i}"), "named twice");
        }
    }
    Ok(())
}

/// What a layer moves, hides and shows again of a list: floors and rooms,
/// or pages.
fn order(v: &Json, at: &str, each: fn(&Json, &str) -> Check<String>) -> Check {
    let o = object(v, at)?;
    keys(o, at, &["move", "hide", "show"], "changes to an order")?;
    if let Some(x) = o.get("move") {
        moves(x, &step(at, "move"), MAX_ROOMS, each)?;
    }
    for k in ["hide", "show"] {
        if let Some(x) = o.get(k) {
            id_list(x, &step(at, k), MAX_ROOMS, each)?;
        }
    }
    Ok(())
}

/// A layer's changes to the cards of a place or a page (`ScreenCards`):
/// every card checked, its own ids unique in the document, a device card
/// once per device and part among those it adds.
fn card_changes(o: &Map<String, Json>, at: &str, max: usize, ids: &mut HashSet<String>) -> Check {
    if let Some(x) = o.get("add") {
        let a = step(at, "add");
        let mut seen = HashSet::new();
        for (i, c) in array(x, &a, max)?.iter().enumerate() {
            let ca = format!("{a}/{i}");
            if let Some(d) = card(c, &ca, Some(IdRule::Own))?
                && !seen.insert(d)
            {
                return bad(&ca, "a device card that is there already");
            }
            if let Some(cid) = c.get("id").and_then(Json::as_str)
                && !ids.insert(cid.to_owned())
            {
                return bad(&step(&ca, "id"), "the id of another card");
            }
        }
    }
    if let Some(x) = o.get("change") {
        let a = step(at, "change");
        let ch = object(x, &a)?;
        if ch.len() > max {
            return bad(&a, format!("at most {max}"));
        }
        for (k, c) in ch {
            let ca = step(&a, k);
            let Some(r) = card_ref(k) else {
                return bad(&ca, "a card's id");
            };
            card(c, &ca, Some(IdRule::Key(k)))?;
            if let CardRef::Device(d, p) = r {
                let kind = c.get("type").and_then(Json::as_str).unwrap_or_default();
                if !OWN_TYPES.contains(&kind) {
                    return bad(&step(&ca, "type"), "a type of a device's own card");
                }
                if c.get("device").and_then(Json::as_str) != Some(d)
                    || p.is_some_and(|p| c.get("part").and_then(Json::as_str) != Some(p))
                {
                    return bad(
                        &step(&ca, "device"),
                        "the device (and part) of the card it changes",
                    );
                }
            }
        }
    }
    if let Some(x) = o.get("move") {
        moves(x, &step(at, "move"), max, card_id)?;
    }
    for k in ["hide", "show"] {
        if let Some(x) = o.get(k) {
            id_list(x, &step(at, k), max, card_id)?;
        }
    }
    Ok(())
}

const CARD_CHANGES: [&str; 5] = ["add", "change", "move", "hide", "show"];

fn places(v: &Json, at: &str, ids: &mut HashSet<String>) -> Check {
    let o = object(v, at)?;
    if o.len() > MAX_ROOMS {
        return bad(at, format!("at most {MAX_ROOMS}"));
    }
    for (place, r) in o {
        let ra = step(at, place);
        if place.is_empty() || place.chars().count() > MAX_ID {
            return bad(&ra, "a place id");
        }
        let ro = object(r, &ra)?;
        let mut known = CARD_CHANGES.to_vec();
        known.extend(["when", "status"]);
        keys(ro, &ra, &known, "a place's changes")?;
        card_changes(ro, &ra, MAX_ROOM_CARDS, ids)?;
        if let Some(x) = ro.get("when") {
            shows(x, &step(&ra, "when"))?;
        }
        if let Some(x) = ro.get("status") {
            status(x, &step(&ra, "status"))?;
        }
    }
    Ok(())
}

fn pages(v: &Json, at: &str, ids: &mut HashSet<String>) -> Check {
    let mut seen = HashSet::new();
    for (i, p) in array(v, at, MAX_PAGES)?.iter().enumerate() {
        let pa = format!("{at}/{i}");
        let o = object(p, &pa)?;
        let mut known = vec!["id", "name", "icon", "when", "background"];
        known.extend(CARD_CHANGES);
        keys(o, &pa, &known, "a page")?;
        if let Some(x) = o.get("when") {
            shows(x, &step(&pa, "when"))?;
        }
        if let Some(x) = o.get("background") {
            background(x, &step(&pa, "background"))?;
        }
        let pid = match o.get("id") {
            Some(x) => page_id(x, &step(&pa, "id"))?,
            None => return bad(&step(&pa, "id"), "required"),
        };
        if !seen.insert(pid) {
            return bad(&step(&pa, "id"), "the id of another page");
        }
        if let Some(x) = o.get("name") {
            text(x, &step(&pa, "name"), 0, MAX_NAME)?;
        }
        if let Some(x) = o.get("icon") {
            text(x, &step(&pa, "icon"), 0, 40)?;
        }
        card_changes(o, &pa, MAX_PAGE_CARDS, ids)?;
    }
    Ok(())
}

fn place_id(v: &Json, at: &str) -> Check<String> {
    id(v, at)
}

/// A favourite: a device's card by its id, or a card of its own.
fn favourites(v: &Json, at: &str, ids: &mut HashSet<String>) -> Check {
    for (i, f) in array(v, at, MAX_FAVOURITES)?.iter().enumerate() {
        let fa = format!("{at}/{i}");
        if f.is_string() {
            let s = card_id(f, &fa)?;
            if !matches!(card_ref(&s), Some(CardRef::Device(..))) {
                return bad(&fa, "a device's card");
            }
            continue;
        }
        card(f, &fa, Some(IdRule::Own))?;
        if let Some(cid) = f.get("id").and_then(Json::as_str)
            && !ids.insert(cid.to_owned())
        {
            return bad(&step(&fa, "id"), "the id of another card");
        }
    }
    Ok(())
}

/// What a layout holds: a layer's changes, without its format and its
/// layouts per kind of screen.
const LAYOUT: [&str; 12] = [
    "favourites",
    "status_lines",
    "often_used",
    "room_cards",
    "badges",
    "badges_when",
    "look",
    "background",
    "rooms",
    "places",
    "pages",
    "page_order",
];

/// The changes of a layer, or of its layout for a kind of screen: each
/// with its ids unique in it.
fn layout(o: &Map<String, Json>, at: &str) -> Check {
    let mut ids = HashSet::new();
    let at_key = |k: &str| format!("{at}/{k}");
    for k in ["status_lines", "often_used", "room_cards"] {
        if let Some(v) = o.get(k) {
            boolean(v, &at_key(k))?;
        }
    }
    if let Some(v) = o.get("badges") {
        badges(v, &at_key("badges"))?;
    }
    if let Some(v) = o.get("badges_when") {
        badges_when(v, &at_key("badges_when"))?;
    }
    if let Some(v) = o.get("look") {
        look(v, &at_key("look"))?;
    }
    if let Some(v) = o.get("background") {
        background(v, &at_key("background"))?;
    }
    if let Some(v) = o.get("favourites") {
        favourites(v, &at_key("favourites"), &mut ids)?;
    }
    if let Some(v) = o.get("rooms") {
        order(v, &at_key("rooms"), place_id)?;
    }
    if let Some(v) = o.get("places") {
        places(v, &at_key("places"), &mut ids)?;
    }
    if let Some(v) = o.get("pages") {
        pages(v, &at_key("pages"), &mut ids)?;
    }
    if let Some(v) = o.get("page_order") {
        order(v, &at_key("page_order"), page_id)?;
    }
    Ok(())
}

/// Checks a layer of format 2 before it is saved; answers it as it is
/// stored. Its `screens` are layouts of its own for a kind of screen
/// (phone, wide, panel), each holding what a layer holds, which that kind
/// of screen uses in place of the rest of the layer.
pub fn check(doc: &Json) -> Result<String, Problem> {
    let o = object(doc, "")?;
    if o.get("format").and_then(Json::as_i64) != Some(FORMAT) {
        return bad("/format", "format 2");
    }
    let mut known = vec!["format", "screens"];
    known.extend(LAYOUT);
    keys(o, "", &known, "a layer of the home screen")?;
    layout(o, "")?;
    if let Some(v) = o.get("screens") {
        let so = object(v, "/screens")?;
        for (k, l) in so {
            let at = step("/screens", k);
            if !SCREENS.contains(&k.as_str()) {
                return bad(&at, format!("one of {}", SCREENS.join(", ")));
            }
            let lo = object(l, &at)?;
            keys(lo, &at, &LAYOUT, "a layout of the home screen")?;
            layout(lo, &at)?;
        }
    }
    let text = doc.to_string();
    if text.len() > MAX_BYTES {
        return bad("", "a layer is at most 64 KiB");
    }
    Ok(text)
}

/// Checks what a layer holds besides its format, whatever its size: a page
/// someone shares (shared_pages.rs).
pub fn check_layout(doc: &Json) -> Result<(), Problem> {
    let o = object(doc, "")?;
    keys(o, "", &LAYOUT, "a layout of the home screen")?;
    layout(o, "")
}

/// Checks one card that has no id yet, as a list of cards holds it: a page
/// an assistant drafts (page_drafts/check.rs). The places are within the card.
pub fn check_card(v: &Json) -> Result<(), Problem> {
    card(v, "", None).map(|_| ())
}

/// A conversation's id: `cv_` and 1 to 30 small letters and digits.
fn conversation_id(s: &str) -> bool {
    s.strip_prefix("cv_").is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A Chat card of a layer: where it stands in the document, and the
/// conversation it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedChat {
    /// The card's place in the document.
    pub at: String,
    pub conversation: String,
}

/// The Chat cards of a checked layer that are not in the layer it replaces
/// (`before`): those added, and those that name another conversation now.
/// A card is known by its layout (the layer's own, or a kind of screen's)
/// and its id, so that one moved to another place or page is kept as it was.
pub fn placed_chats(doc: &Json, before: Option<&Json>) -> Vec<PlacedChat> {
    let had: HashSet<(String, String, String)> = before
        .map(|b| {
            chat_cards(b)
                .into_iter()
                .map(|(layout, id, c)| (layout, id, c.conversation))
                .collect()
        })
        .unwrap_or_default();
    chat_cards(doc)
        .into_iter()
        .filter(|(layout, id, c)| !had.contains(&(layout.clone(), id.clone(), c.conversation.clone())))
        .map(|(_, _, c)| c)
        .collect()
}

/// Every Chat card of a layer: its layout, its id and what it shows.
fn chat_cards(doc: &Json) -> Vec<(String, String, PlacedChat)> {
    let mut out = Vec::new();
    chats_of(doc, "", &mut out);
    for (k, l) in doc.get("screens").and_then(Json::as_object).into_iter().flatten() {
        chats_of(l, &step("/screens", k), &mut out);
    }
    out
}

/// The Chat cards of one layout at `at`: among the favourites, and those a
/// place or a page adds or changes.
fn chats_of(o: &Json, at: &str, out: &mut Vec<(String, String, PlacedChat)>) {
    let mut card = |c: &Json, id: Option<&str>, place: String| {
        if c.get("type").and_then(Json::as_str) != Some("chat") {
            return;
        }
        let Some(cv) = c.pointer("/options/conversation").and_then(Json::as_str) else {
            return;
        };
        let id = id
            .or_else(|| c.get("id").and_then(Json::as_str))
            .unwrap_or_default();
        out.push((
            at.to_owned(),
            id.to_owned(),
            PlacedChat {
                at: place,
                conversation: cv.to_owned(),
            },
        ));
    };
    let list = |v: Option<&Json>| v.and_then(Json::as_array).cloned().unwrap_or_default();
    for (i, c) in list(o.get("favourites")).iter().enumerate() {
        card(c, None, format!("{at}/favourites/{i}"));
    }
    let places = o.get("places").and_then(Json::as_object).into_iter().flatten();
    let places = places.map(|(k, v)| (step(&format!("{at}/places"), k), v.clone()));
    let pages = list(o.get("pages"));
    let pages = pages
        .into_iter()
        .enumerate()
        .map(|(i, v)| (format!("{at}/pages/{i}"), v));
    for (pa, v) in places.chain(pages) {
        for (i, c) in list(v.get("add")).iter().enumerate() {
            card(c, None, format!("{pa}/add/{i}"));
        }
        for (k, c) in v.get("change").and_then(Json::as_object).into_iter().flatten() {
            card(c, Some(k), step(&format!("{pa}/change"), k));
        }
    }
}

/// Checks a layer sent or stored in either format: one of format 1 is
/// checked as such and converted over the layers below (`below`, the
/// home's first; none for the home's own). Answers the layer as it is kept.
pub fn check_any(
    doc: &Json,
    below: &[Json],
    generated: &Generated,
    sees_all: bool,
) -> Result<(Json, String), Problem> {
    let doc = if doc.get("format").and_then(Json::as_i64) == Some(1) {
        v1::check(doc)?;
        convert(doc, below, generated, sees_all)
    } else {
        doc.clone()
    };
    let text = check(&doc)?;
    Ok((doc, text))
}
