//! What a drafted page must be (docs/contracts/mcp.md, "Drafts of pages"):
//! each card is checked as a layer's is ([`crate::screen::check_card`]), and
//! then against the home, which a saved layer is not: what it names is there
//! and the person's to see, and fits the card. Every card says its problems,
//! each with its place, so that an assistant can correct them all at once.

use std::collections::HashMap;

use homesm_base::catalogue::{Catalogue, ValueDef, ValueType, is_live};
use serde_json::{Map, Value as Json, json};

use crate::cards::{named, one_line};
use crate::mcp::Caller;
use crate::mcp::tools::{energy_off, sees};
use crate::model::{DeviceRec, Model, Right};
use crate::screen::{MAX_NAME, MAX_PAGE_CARDS, check_card};

/// What of a home a page may name that the model does not hold.
#[derive(Debug, Default)]
pub struct Here {
    /// The routines and the scenes, by id and name; no drafts among them.
    pub routines: Vec<(String, String)>,
    pub scenes: Vec<(String, String)>,
    /// The floors, or the home, whose plan is drawn.
    pub plans: Vec<String>,
    /// The holiday layers the person sees, as calendars name them.
    pub holidays: Vec<String>,
}

/// The cards a person adds themselves, and what each is.
const BY_HAND: [(&str, &str); 4] = [
    ("web", "a web page"),
    ("picture", "a picture with things placed on it"),
    ("chat", "a conversation of chat"),
    ("marketplace", "a card from the marketplace"),
];
/// What a page holds.
const PAGE: [&str; 6] = ["format", "type", "id", "name", "icon", "cards"];
/// An icon's name, in letters.
const MAX_ICON: usize = 40;
/// The names listed in one message.
const MAX_LISTED: usize = 12;

// The codes of a problem, of the API's `Problems`.
const SHAPE: &str = "shape";
const UNKNOWN: &str = "unknown_id";
const WRONG_TYPE: &str = "wrong_type";
const WRONG_UNIT: &str = "wrong_unit";
const MISSING: &str = "missing_argument";
const LIMIT: &str = "limit";

type Object = Map<String, Json>;

fn text<'j>(o: &'j Object, key: &str) -> Option<&'j str> {
    o.get(key).and_then(Json::as_str)
}

/// "main, left", the first few of a list, or "none".
fn listed<'s>(names: impl IntoIterator<Item = &'s str>) -> String {
    let all: Vec<&str> = names.into_iter().collect();
    match all.len() {
        0 => "none".into(),
        n if n > MAX_LISTED => format!("{} and {} more", all[..MAX_LISTED].join(", "), n - MAX_LISTED),
        _ => all.join(", "),
    }
}

/// The parts of a device that have a card each, as the web UI draws them
/// (`tilesOf` in ui/src/home/model.ts): its switches, when it has several.
fn switches(d: &DeviceRec) -> Vec<&str> {
    let has = |part: &str, c: &str| d.part_capability(part, c).is_some();
    let parts = || d.info.parts.iter().map(|p| p.part.as_str());
    // A remote that was learned, and a forecast, are one card.
    if parts().all(|p| has(p, "infrared")) || parts().any(|p| has(p, "weather") || has(p, "solar_forecast")) {
        return Vec::new();
    }
    let out: Vec<&str> = parts()
        .filter(|p| has(p, "onoff") && !has(p, "thermostat"))
        .collect();
    if out.len() > 1 { out } else { Vec::new() }
}

fn is_number(v: &ValueDef) -> bool {
    matches!(v.kind, ValueType::Number | ValueType::Integer)
}

struct Page<'a> {
    m: &'a Model,
    c: &'a Caller,
    here: &'a Here,
    problems: Vec<Json>,
    /// Where the card of each device and part is.
    cards: HashMap<(String, String), String>,
}

/// Checks a page an assistant drafts. Answers it as it is kept, or every
/// problem as the API's `Problems` lists them.
pub fn check(m: &Model, c: &Caller, here: &Here, doc: &Json) -> Result<Json, Vec<Json>> {
    let mut p = Page {
        m,
        c,
        here,
        problems: Vec::new(),
        cards: HashMap::new(),
    };
    let kept = p.page(doc);
    match kept {
        Some(page) if p.problems.is_empty() => Ok(page),
        _ => Err(p.problems),
    }
}

impl<'a> Page<'a> {
    fn wrong(&mut self, at: impl Into<String>, code: &str, message: impl Into<String>) {
        self.problems
            .push(json!({ "at": at.into(), "code": code, "message": message.into() }));
    }

    fn page(&mut self, doc: &Json) -> Option<Json> {
        let Some(o) = doc.as_object() else {
            self.wrong("", SHAPE, "a page is a JSON object");
            return None;
        };
        for k in o.keys().filter(|k| !PAGE.contains(&k.as_str())) {
            let at = format!("/{}", k.replace('~', "~0").replace('/', "~1"));
            self.wrong(
                at,
                SHAPE,
                format!("not part of a page, which has {}", PAGE.join(", ")),
            );
        }
        if o.get("format").and_then(Json::as_i64) != Some(1) {
            self.wrong("/format", SHAPE, "1");
        }
        if text(o, "type") != Some("page") {
            self.wrong("/type", SHAPE, "\"page\"");
        }
        if !text(o, "id").is_some_and(|s| named(s, 32)) {
            self.wrong(
                "/id",
                SHAPE,
                "at most 32 lower case letters, digits and _, a letter first",
            );
        }
        if !text(o, "name").is_some_and(|s| one_line("", s, MAX_NAME).is_ok()) {
            self.wrong("/name", SHAPE, format!("1 to {MAX_NAME} characters on one line"));
        }
        let icon = |v: &Json| {
            v.as_str().is_some_and(|s| {
                (1..=MAX_ICON).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            })
        };
        if o.get("icon").is_some_and(|v| !icon(v)) {
            self.wrong("/icon", SHAPE, "the name of an icon");
        }
        let cards = match o.get("cards").and_then(Json::as_array) {
            Some(l) if (1..=MAX_PAGE_CARDS).contains(&l.len()) => l,
            _ => {
                self.wrong("/cards", SHAPE, format!("a list of 1 to {MAX_PAGE_CARDS} cards"));
                return None;
            }
        };
        let kept: Vec<Json> = cards
            .iter()
            .enumerate()
            .filter_map(|(i, card)| self.card(card, &format!("/cards/{i}")))
            .collect();
        let mut page = o.clone();
        page.insert("cards".into(), json!(kept));
        Some(Json::Object(page))
    }

    fn card(&mut self, v: &Json, at: &str) -> Option<Json> {
        let kind = v["type"].as_str().unwrap_or_default();
        if let Some((_, what)) = BY_HAND.iter().find(|(t, _)| *t == kind) {
            let message =
                format!("{what} is not drafted: the person adds it with Edit, once the page is theirs");
            self.wrong(format!("{at}/type"), SHAPE, message);
            return None;
        }
        if let Err(e) = check_card(v) {
            self.wrong(format!("{at}{}", e.at), SHAPE, e.message);
            return None;
        }
        let mut card = v.as_object()?.clone();
        if text(&card, "name").is_some_and(|s| one_line("", s, MAX_NAME).is_err()) {
            self.wrong(
                format!("{at}/name"),
                SHAPE,
                "one line, without a space at its ends",
            );
        }
        if let Some(w) = card.get("when") {
            self.condition(w, &format!("{at}/when"));
        }
        for k in ["tap", "hold"] {
            if let Some(a) = card.get(k).and_then(Json::as_object) {
                self.action(a, &format!("{at}/{k}"));
            }
        }
        self.fits(kind, &mut card, at);
        Some(Json::Object(card))
    }

    // -------------------------------------------------- what a card names

    fn device(&mut self, id: &str, at: &str) -> Option<&'a DeviceRec> {
        let (m, c) = (self.m, self.c);
        let found = m.devices.get(id).filter(|d| sees(m, c, id) && !energy_off(m, d));
        if found.is_none() {
            self.wrong(
                format!("{at}/device"),
                UNKNOWN,
                format!("there is no device {id} here: list_devices gives the ids"),
            );
        }
        found
    }

    fn part(&mut self, d: &DeviceRec, part: &str, at: &str) -> bool {
        let there = d.part(part).is_some();
        if !there {
            let parts = listed(d.info.parts.iter().map(|p| p.part.as_str()));
            self.wrong(
                format!("{at}/part"),
                UNKNOWN,
                format!("“{}” has no part {part}; its parts: {parts}", d.name),
            );
        }
        there
    }

    /// A value a card shows or compares, `capability` and `value` in `o`, of
    /// a part that is there.
    fn value(&mut self, d: &DeviceRec, part: &str, o: &Object, at: &str) -> Option<&'static ValueDef> {
        let (capability, value) = (
            text(o, "capability").unwrap_or_default(),
            text(o, "value").unwrap_or_default(),
        );
        let Some(pc) = d.part_capability(part, capability) else {
            let has = d
                .part(part)
                .map(|p| listed(p.capabilities.iter().map(|c| c.capability.as_str())));
            self.wrong(
                format!("{at}/capability"),
                UNKNOWN,
                format!(
                    "part {part} of “{}” has no {capability}; it has: {}",
                    d.name,
                    has.unwrap_or_default()
                ),
            );
            return None;
        };
        let values = d.values_of(pc);
        if !values.iter().any(|v| v == value) {
            let has = listed(values.iter().map(String::as_str));
            self.wrong(
                format!("{at}/value"),
                UNKNOWN,
                format!("{capability} of “{}” has no value {value}; it has: {has}", d.name),
            );
            return None;
        }
        Catalogue::get().capability(capability)?.value(value)
    }

    /// The device of `o`, with the part it names, which both must be there.
    fn device_part(&mut self, o: &Object, at: &str) -> Option<(&'a DeviceRec, String)> {
        let d = self.device(text(o, "device")?, at)?;
        let part = text(o, "part")?.to_owned();
        self.part(d, &part, at).then_some((d, part))
    }

    /// A device whose part, the one named or any, has one of these
    /// capabilities.
    fn device_with(&mut self, card: &Object, at: &str, any: &[&str], what: &str) -> Option<&'a DeviceRec> {
        let d = self.device(text(card, "device")?, at)?;
        let has = |p: &str| any.iter().any(|c| d.part_capability(p, c).is_some());
        let fits = match text(card, "part") {
            Some(p) => {
                if !self.part(d, p, at) {
                    return None;
                }
                has(p)
            }
            None => d.info.parts.iter().any(|p| has(&p.part)),
        };
        if !fits {
            self.wrong(
                format!("{at}/device"),
                WRONG_TYPE,
                format!("“{}” is not {what} ({})", d.name, any.join(" or ")),
            );
            return None;
        }
        Some(d)
    }

    /// A place of this home.
    fn place(&mut self, id: &str, at: &str) -> bool {
        let there = self.m.place_home(id) == Some(self.c.home.as_str());
        if !there {
            self.wrong(
                format!("{at}/place"),
                UNKNOWN,
                format!("there is no place {id} here: list_places gives the ids"),
            );
        }
        there
    }

    fn place_needed(&mut self, card: &Object, at: &str) -> bool {
        match text(card, "place") {
            Some(id) => self.place(id, at),
            None => {
                self.wrong(
                    format!("{at}/place"),
                    MISSING,
                    "required: on a page no place is meant by itself",
                );
                false
            }
        }
    }

    /// The routine or the scene `o` runs.
    fn run(&mut self, o: &Object, at: &str) {
        for (key, list) in [("routine", &self.here.routines), ("scene", &self.here.scenes)] {
            let Some(id) = text(o, key) else { continue };
            if list.iter().any(|(x, _)| x == id) {
                continue;
            }
            let has = listed(list.iter().map(|(x, _)| x.as_str()));
            return self.wrong(
                format!("{at}/{key}"),
                UNKNOWN,
                format!("there is no {key} {id} a person has approved; there are: {has}"),
            );
        }
    }

    fn action(&mut self, a: &Object, at: &str) {
        if text(a, "action") == Some("page") {
            return self.wrong(
                format!("{at}/action"),
                SHAPE,
                "a tap that opens another page is not drafted: switch, open or run",
            );
        }
        self.run(a, at);
    }

    fn condition(&mut self, v: &Json, at: &str) {
        let Some(o) = v.as_object() else { return };
        for k in ["person", "group"] {
            if o.contains_key(k) {
                self.wrong(
                    format!("{at}/{k}"),
                    SHAPE,
                    "the page is for one person: no condition on who is looking",
                );
            }
        }
        for k in ["all", "any"] {
            for (i, c) in o
                .get(k)
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                self.condition(c, &format!("{at}/{k}/{i}"));
            }
        }
        let Some(t) = o.get("value").and_then(Json::as_object) else {
            return;
        };
        let at = format!("{at}/value");
        let Some((d, part)) = self.device_part(t, &at) else {
            return;
        };
        let Some(def) = self.value(d, &part, t, &at) else {
            return;
        };
        for k in ["above", "below"] {
            if t.contains_key(k) && !is_number(def) {
                self.wrong(
                    format!("{at}/{k}"),
                    WRONG_TYPE,
                    format!("{} is not a number: compare it with equals", def.id),
                );
            }
        }
        match (t.get("equals"), def.kind) {
            (None, _) | (Some(Json::Bool(_)), ValueType::Boolean) => {}
            (Some(Json::String(s)), ValueType::Enum) => {
                if !def.options.is_empty() && !def.options.contains(s) {
                    let has = listed(def.options.iter().map(String::as_str));
                    self.wrong(
                        format!("{at}/equals"),
                        WRONG_TYPE,
                        format!("{} is one of {has}", def.id),
                    );
                }
            }
            (Some(Json::String(_)), ValueType::Text) => {}
            _ => self.wrong(
                format!("{at}/equals"),
                WRONG_TYPE,
                format!("it does not fit {}, see its type", def.id),
            ),
        }
    }

    // -------------------------------------------------- a card of each type

    fn fits(&mut self, kind: &str, card: &mut Object, at: &str) {
        let options = card
            .get("options")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        let in_options = format!("{at}/options");
        match kind {
            "device" => self.device_card(card, at),
            "room" => {
                self.place_needed(card, at);
            }
            "group" => {
                if self.place_needed(card, at) {
                    self.group(card, &options, at);
                }
            }
            "graph" => self.graph(card, &options, at),
            "gauge" => {
                if let Some((d, part)) = self.device_part(card, at)
                    && let Some(def) = self.value(d, &part, &options, &in_options)
                    && !is_number(def)
                {
                    self.wrong(
                        format!("{in_options}/value"),
                        WRONG_TYPE,
                        format!("{} is not a number", def.id),
                    );
                }
            }
            "forecast" => {
                self.device_with(card, at, &["weather", "solar_forecast"], "a forecast");
            }
            "media" => {
                self.device_with(card, at, &["media_playback"], "a player");
            }
            "thermostat" => {
                self.device_with(card, at, &["thermostat"], "a thermostat");
            }
            "list" | "chores" => {
                self.device_with(card, at, &["list"], "a list");
            }
            "camera" => self.camera(card, at),
            "energy" => self.energy(card, at),
            "button" => self.run(&options, &in_options),
            "filter" | "activity" => {
                if let Some(id) = text(card, "place") {
                    self.place(id, at);
                }
                if let Some(k) = text(&options, "kind")
                    && Catalogue::get().kind(k).is_none()
                {
                    self.wrong(
                        format!("{in_options}/kind"),
                        UNKNOWN,
                        format!("there is no kind {k}: the devices here are listed with theirs"),
                    );
                }
            }
            "plan" => self.plan(card, at),
            "radar" => {
                if self.m.location_of(&self.c.home).is_none() {
                    self.wrong(
                        format!("{at}/type"),
                        UNKNOWN,
                        "the home's location is not set, so there is no radar",
                    );
                }
            }
            "agenda" => self.agenda(&options, &in_options),
            _ => {}
        }
    }

    fn device_card(&mut self, card: &mut Object, at: &str) {
        let Some(d) = text(card, "device")
            .map(str::to_owned)
            .and_then(|id| self.device(&id, at))
        else {
            return;
        };
        let several = switches(d);
        let named = text(card, "part").map(str::to_owned);
        match &named {
            Some(p) => {
                if !self.part(d, p, at) {
                    return;
                }
                if several.is_empty() {
                    // Its one card shows the whole device.
                    card.remove("part");
                } else if !several.contains(&p.as_str()) {
                    let each = listed(several.iter().copied());
                    return self.wrong(
                        format!("{at}/part"),
                        UNKNOWN,
                        format!(
                            "“{}” has a card for each of its switches: {each}; values of other parts go into options.show",
                            d.name
                        ),
                    );
                }
            }
            None if !several.is_empty() => {
                let each = listed(several.iter().copied());
                return self.wrong(
                    format!("{at}/part"),
                    MISSING,
                    format!(
                        "“{}” has several switches, name the one of this card: {each}",
                        d.name
                    ),
                );
            }
            None => {}
        }
        let key = (d.id.clone(), text(card, "part").unwrap_or_default().to_owned());
        if let Some(other) = self.cards.insert(key, at.to_owned()) {
            self.wrong(
                at,
                LIMIT,
                format!("this device's card is on the page already, at {other}"),
            );
        }
        let Some(show) = card
            .get_mut("options")
            .and_then(|o| o.get_mut("show"))
            .and_then(Json::as_array_mut)
        else {
            return;
        };
        for (i, v) in show.iter_mut().enumerate() {
            let at = format!("{at}/options/show/{i}");
            if let Some(o) = v.as_object_mut() {
                self.shown(d, named.as_deref(), o, &at);
            }
        }
    }

    /// A value on a device's card: of the part it names, else of the card's,
    /// else of the first part that has it, which is then written down.
    fn shown(&mut self, d: &DeviceRec, card_part: Option<&str>, o: &mut Object, at: &str) {
        let of = |p: &str| {
            d.part_capability(p, text(o, "capability").unwrap_or_default())
                .is_some_and(|pc| {
                    d.values_of(pc)
                        .iter()
                        .any(|v| Some(v.as_str()) == text(o, "value"))
                })
        };
        let part = match text(o, "part").or(card_part) {
            Some(p) => p.to_owned(),
            None => d
                .info
                .parts
                .iter()
                .map(|p| p.part.as_str())
                .find(|p| of(p))
                .or(d.info.parts.first().map(|p| p.part.as_str()))
                .unwrap_or_default()
                .to_owned(),
        };
        if !self.part(d, &part, at) {
            return;
        }
        let Some(def) = self.value(d, &part, o, at) else {
            return;
        };
        if def.kind == ValueType::Color {
            self.wrong(
                format!("{at}/value"),
                WRONG_TYPE,
                "a colour is not shown as a value",
            );
        }
        if o.contains_key("total") && def.statistics.as_deref() != Some("total") {
            self.wrong(
                format!("{at}/total"),
                WRONG_TYPE,
                format!("{} is not a total that is counted", def.id),
            );
        }
        if d.info.parts.len() > 1 {
            o.insert("part".into(), json!(part));
        }
    }

    fn group(&mut self, card: &Object, options: &Object, at: &str) {
        let (place, kind) = (
            text(card, "place").unwrap_or_default(),
            text(options, "kind").unwrap_or_default(),
        );
        let (m, c) = (self.m, self.c);
        let there = |d: &DeviceRec| {
            d.place.as_deref().is_some_and(|p| m.place_contains(place, p)) && sees(m, c, &d.id)
        };
        let mut kinds: Vec<String> = m
            .devices
            .values()
            .filter(|d| there(d))
            .flat_map(|d| {
                d.info
                    .parts
                    .iter()
                    .filter(|p| d.part_capability(&p.part, "onoff").is_some())
                    .map(|p| d.part_kind(&p.part))
            })
            .collect();
        kinds.sort();
        kinds.dedup();
        if !kinds.iter().any(|k| k == kind) {
            let has = listed(kinds.iter().map(String::as_str));
            self.wrong(
                format!("{at}/options/kind"),
                UNKNOWN,
                format!("nothing of the kind {kind} can be switched there; what can: {has}"),
            );
        }
    }

    /// A value with a history: measured, counted or switched, and kept.
    fn drawn(&mut self, o: &Object, values: &Object, at: &str, in_values: &str) -> Option<&'static ValueDef> {
        let (d, part) = self.device_part(o, at)?;
        let def = self.value(d, &part, values, in_values)?;
        let capability = text(values, "capability").unwrap_or_default();
        let kept = (is_number(def) || def.kind == ValueType::Boolean)
            && !matches!(capability, "weather" | "solar_forecast")
            && !is_live(capability, &def.id);
        if !kept {
            self.wrong(
                format!("{in_values}/value"),
                WRONG_TYPE,
                format!("{capability} {} has no history to draw", def.id),
            );
            return None;
        }
        Some(def)
    }

    fn graph(&mut self, card: &Object, options: &Object, at: &str) {
        let in_options = format!("{at}/options");
        let first = self.drawn(card, options, at, &in_options);
        for (i, v) in options
            .get("more")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let at = format!("{in_options}/more/{i}");
            let Some(o) = v.as_object() else { continue };
            let (Some(more), Some(first)) = (self.drawn(o, o, &at, &at), first) else {
                continue;
            };
            let one_scale = is_number(first)
                && is_number(more)
                && match (&first.unit, &more.unit) {
                    (Some(a), Some(b)) => Catalogue::get().units.same_quantity(a, b),
                    (a, b) => a == b,
                };
            if !one_scale {
                self.wrong(
                    format!("{at}/value"),
                    WRONG_UNIT,
                    "another number of the same quantity as the first: one graph has one scale",
                );
            }
        }
    }

    fn camera(&mut self, card: &Object, at: &str) {
        let Some(d) = self.device_with(card, at, &["camera"], "a camera") else {
            return;
        };
        let stills = |p: &str| {
            d.part_capability(p, "camera")
                .is_some_and(|c| c.features.iter().any(|f| f == "snapshot"))
        };
        let takes = match text(card, "part") {
            Some(p) => stills(p),
            None => d.info.parts.iter().any(|p| stills(&p.part)),
        };
        // A camera of another home keeps its pictures there.
        if !takes || d.module == crate::homes::MODULE {
            self.wrong(
                format!("{at}/device"),
                WRONG_TYPE,
                format!("“{}” gives no still pictures: use a device card", d.name),
            );
        } else if self.c.device_right(self.m, &d.id) < Right::Control {
            self.wrong(
                format!("{at}/device"),
                UNKNOWN,
                format!("the person may not look through “{}”", d.name),
            );
        }
    }

    fn energy(&mut self, card: &Object, at: &str) {
        if !self.m.energy.on(&self.c.home) {
            return self.wrong(
                format!("{at}/type"),
                UNKNOWN,
                "energy is off in this home, so there is nothing to show",
            );
        }
        if card.contains_key("device") {
            self.device_with(
                card,
                at,
                &["power_measurement", "energy_meter"],
                "a device that measures power or energy",
            );
        }
    }

    fn plan(&mut self, card: &Object, at: &str) {
        let drawn = listed(self.here.plans.iter().map(String::as_str));
        match text(card, "place") {
            Some(id) => {
                if self.place(id, at) && !self.here.plans.iter().any(|p| p == id) {
                    self.wrong(
                        format!("{at}/place"),
                        UNKNOWN,
                        format!("no plan is drawn of {id}; drawn are: {drawn}"),
                    );
                }
            }
            None if self.here.plans.is_empty() => {
                self.wrong(
                    format!("{at}/type"),
                    UNKNOWN,
                    "no floor plan is drawn in this home",
                );
            }
            None => {}
        }
    }

    fn agenda(&mut self, options: &Object, at: &str) {
        if options.contains_key("set") {
            self.wrong(
                format!("{at}/set"),
                SHAPE,
                "a set is the person's own: name the calendars, or none for all",
            );
        }
        for (i, v) in options
            .get("calendars")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let id = v.as_str().unwrap_or_default();
            let (m, c) = (self.m, self.c);
            let calendar = || {
                m.devices.get(id).is_some_and(|d| {
                    sees(m, c, id)
                        && d.info
                            .parts
                            .iter()
                            .any(|p| d.part_capability(&p.part, "calendar").is_some())
                })
            };
            if !self.here.holidays.iter().any(|h| h == id) && !calendar() {
                self.wrong(
                    format!("{at}/calendars/{i}"),
                    UNKNOWN,
                    format!("there is no calendar {id} here"),
                );
            }
        }
    }
}
