//! Pages of the home screen made by others (docs/contracts/pages.md): a
//! page is one JSON document, its cards with a named blank wherever a card
//! names a thing of a home. The core checks such a document, for the person
//! who shares one and before one is installed, keeps those installed from
//! the marketplace (`home.db`, `shared_page`) and hands them to the browser,
//! which fills the blanks with what the person chose and adds the page to
//! their screen as one of their own (ui/src/home/edit/shared.ts).
//!
//! The cards are checked as a layer's are: with something in the place of
//! each blank, they are a page of the home screen
//! ([`crate::screen::check_layout`]).
//! What is here is what a shared page may not hold beside it.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::now_ms;
use rusqlite::{Connection, params};
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Limit, R, ok};
use crate::cards::{MAX_NAME, MAX_SUMMARY, OWN, named, one_line};
use crate::core::Core;

/// The largest shared page, in bytes: what the marketplace's form takes.
pub const MAX_BYTES: usize = 60 * 1024;
/// The shared pages an installation keeps.
pub const MAX_PAGES: i64 = 100;
/// The blanks of a page: as many as it has cards.
pub const MAX_BLANKS: usize = crate::screen::MAX_PAGE_CARDS;
/// The longest name of an icon.
const MAX_ICON: usize = 40;

type St = State<Arc<Core>>;
/// What is wrong, as `<JSON pointer>: <words>`.
type Check<T = ()> = Result<T, String>;

/// A shared page, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub id: String,
    pub name: String,
    /// The texts of it a person reads beside a label or a choice, with
    /// their places as JSON pointers: its name and summary, the blanks' and
    /// the cards' names.
    pub texts: Vec<(String, String)>,
    /// The whole document.
    pub json: Json,
}

/// What may stand in a blank's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Thing {
    Device,
    Place,
    Routine,
    Scene,
}

const THINGS: [(&str, Thing); 4] = [
    ("device", Thing::Device),
    ("place", Thing::Place),
    ("routine", Thing::Routine),
    ("scene", Thing::Scene),
];

/// The types of card that name a device or a place; the others name neither.
const NAMES: [(&str, &[&str]); 14] = [
    ("device", &["device"]),
    ("room", &["place"]),
    ("group", &["place"]),
    ("graph", &["device"]),
    ("gauge", &["device"]),
    ("forecast", &["device"]),
    ("media", &["device"]),
    ("thermostat", &["device"]),
    ("list", &["device"]),
    ("energy", &["device"]),
    ("activity", &["place"]),
    ("filter", &["place"]),
    ("chores", &["device"]),
    ("camera", &["device"]),
];

fn object<'a>(v: &'a Json, at: &str) -> Check<&'a Map<String, Json>> {
    v.as_object().ok_or_else(|| format!("{at}: an object"))
}

/// Only these members.
fn only(o: &Map<String, Json>, at: &str, known: &[&str]) -> Check {
    match o.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("{at}/{}: not part of it", escaped(k))),
        None => Ok(()),
    }
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn words<'a>(o: &'a Map<String, Json>, k: &str, at: &str, most: usize) -> Check<&'a str> {
    let at = format!("{at}/{k}");
    let s = o
        .get(k)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{at}: a text"))?;
    one_line(&at, s, most)?;
    Ok(s)
}

/// Every whole number written as one: `1.0` is the number 1 to the schema.
fn whole(v: &mut Json) {
    match v {
        Json::Number(n) => {
            if let Some(f) = n
                .as_f64()
                .filter(|f| n.is_f64() && f.fract() == 0.0 && f.abs() < 1e15)
            {
                // In range and without a fraction, as just asked.
                #[allow(clippy::cast_possible_truncation)]
                let i = f as i64;
                *v = json!(i);
            }
        }
        Json::Array(list) => list.iter_mut().for_each(whole),
        Json::Object(o) => o.values_mut().for_each(whole),
        _ => {}
    }
}

/// The blanks of a page while its cards are walked: which there are, and
/// which are used.
struct Blanks {
    there: BTreeMap<String, (Thing, bool)>,
}

impl Blanks {
    fn read(list: Option<&Json>, texts: &mut Vec<(String, String)>) -> Check<Blanks> {
        let mut there = BTreeMap::new();
        let Some(list) = list else {
            return Ok(Blanks { there });
        };
        let list = list
            .as_array()
            .filter(|l| l.len() <= MAX_BLANKS)
            .ok_or_else(|| format!("/blanks: a list of at most {MAX_BLANKS}"))?;
        for (i, b) in list.iter().enumerate() {
            let at = format!("/blanks/{i}");
            let b = object(b, &at)?;
            let id = b.get("id").and_then(Json::as_str).unwrap_or_default();
            if !named(id, 32) {
                return Err(format!(
                    "{at}/id: at most 32 small letters, digits and _, a letter first"
                ));
            }
            let kind = b.get("type").and_then(Json::as_str).unwrap_or_default();
            let Some((_, thing)) = THINGS.iter().find(|(name, _)| *name == kind) else {
                return Err(format!("{at}/type: device, place, routine or scene"));
            };
            let known: &[&str] = match thing {
                Thing::Device => &["id", "type", "name", "kind"],
                _ => &["id", "type", "name"],
            };
            only(b, &at, known)?;
            texts.push((format!("{at}/name"), words(b, "name", &at, MAX_NAME)?.to_owned()));
            if let Some(k) = b.get("kind") {
                known_kind(k, &format!("{at}/kind"))?;
            }
            if there.insert(id.to_owned(), (*thing, false)).is_some() {
                return Err(format!("{at}/id: another one is named so"));
            }
        }
        Ok(Blanks { there })
    }

    /// The blank a member holds, which must be one of `thing`.
    fn take(&mut self, v: &Json, at: &str, thing: Thing) -> Check<String> {
        let o = object(v, at).map_err(|_| format!("{at}: a blank, {{ \"blank\": \"<id>\" }}"))?;
        only(o, at, &["blank"])?;
        let id = o.get("blank").and_then(Json::as_str).unwrap_or_default();
        let at = format!("{at}/blank");
        match self.there.get_mut(id) {
            None => Err(format!("{at}: no blank of the page is named so")),
            Some((t, _)) if *t != thing => Err(format!("{at}: that blank is for something else")),
            Some((_, used)) => {
                *used = true;
                Ok(id.to_owned())
            }
        }
    }

    /// Puts a device and its part in the place of `o`'s blank.
    fn device(&mut self, o: &mut Map<String, Json>, at: &str) -> Check {
        if o.contains_key("part") {
            return Err(format!("{at}/part: a blank stands for a device and its part"));
        }
        if let Some(v) = o.get("device") {
            let id = self.take(v, &format!("{at}/device"), Thing::Device)?;
            o.insert("device".into(), json!(format!("d_{id}")));
            o.insert("part".into(), json!("main"));
        }
        Ok(())
    }

    /// Puts a routine or a scene in the place of `o`'s blank.
    fn run(&mut self, o: &mut Map<String, Json>, at: &str) -> Check {
        for (k, thing) in [("routine", Thing::Routine), ("scene", Thing::Scene)] {
            if let Some(v) = o.get(k) {
                let id = self.take(v, &format!("{at}/{k}"), thing)?;
                o.insert(k.into(), json!(id));
            }
        }
        Ok(())
    }

    /// The values a condition compares, in each of its levels.
    fn condition(&mut self, v: &mut Json, at: &str) -> Check {
        let Some(o) = v.as_object_mut() else {
            return Ok(());
        };
        for k in ["person", "group"] {
            if o.contains_key(k) {
                return Err(format!("{at}/{k}: names someone of a home"));
            }
        }
        if let Some(t) = o.get_mut("value").and_then(Json::as_object_mut) {
            let at = format!("{at}/value");
            self.device(t, &at)?;
            known_value(t, &at)?;
        }
        for k in ["all", "any"] {
            for (i, c) in o
                .get_mut(k)
                .and_then(Json::as_array_mut)
                .into_iter()
                .flatten()
                .enumerate()
            {
                self.condition(c, &format!("{at}/{k}/{i}"))?;
            }
        }
        Ok(())
    }

    /// A card with something in the place of each of its blanks.
    fn fill(&mut self, card: &mut Map<String, Json>, at: &str) -> Check {
        let kind = card
            .get("type")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        match kind.as_str() {
            "chat" | "picture" => return Err(format!("{at}/type: a {kind} card stays in its home")),
            "room" | "group" if !card.contains_key("place") => {
                return Err(format!("{at}/place: required on a page"));
            }
            _ => {}
        }
        let names = NAMES
            .iter()
            .find(|(t, _)| *t == kind)
            .map_or(&[][..], |(_, k)| *k);
        if let Some(k) = ["device", "place"]
            .iter()
            .find(|k| card.contains_key(**k) && !names.contains(k))
        {
            return Err(format!("{at}/{k}: not part of this card"));
        }
        if card.contains_key("id") {
            return Err(format!("{at}/id: a card gets its id where the page is added"));
        }
        self.device(card, at)?;
        if let Some(v) = card.get("place") {
            let id = self.take(v, &format!("{at}/place"), Thing::Place)?;
            card.insert("place".into(), json!(format!("p_{id}")));
        }
        if let Some(w) = card.get_mut("when") {
            self.condition(w, &format!("{at}/when"))?;
        }
        for k in ["tap", "hold"] {
            if let Some(o) = card.get_mut(k).and_then(Json::as_object_mut) {
                let at = format!("{at}/{k}");
                if o.get("action").and_then(Json::as_str) == Some("page") {
                    return Err(format!("{at}/action: another page is not shared with this one"));
                }
                self.run(o, &at)?;
            }
        }
        let Some(o) = card.get_mut("options").and_then(Json::as_object_mut) else {
            return Ok(());
        };
        let at = format!("{at}/options");
        match kind.as_str() {
            "button" => self.run(o, &at)?,
            "device" => {
                for (i, v) in each(o, "show") {
                    let at = format!("{at}/show/{i}");
                    if v.contains_key("part") {
                        return Err(format!("{at}/part: of the card's own part only"));
                    }
                    known_value(v, &at)?;
                }
            }
            "graph" | "gauge" => {
                known_value(o, &at)?;
                for (i, v) in each(o, "more") {
                    let at = format!("{at}/more/{i}");
                    self.device(v, &at)?;
                    known_value(v, &at)?;
                }
            }
            "group" | "filter" => {
                if let Some(k) = o.get("kind") {
                    known_kind(k, &format!("{at}/kind"))?;
                }
            }
            "agenda" => only(o, &at, &["days", "items"])?,
            "web" => {
                let secure = o
                    .get("url")
                    .and_then(Json::as_str)
                    .is_some_and(|u| u.starts_with("https://"));
                if !secure {
                    return Err(format!("{at}/url: an address that begins with https://"));
                }
            }
            "marketplace" => {
                let own = o
                    .get("item")
                    .and_then(Json::as_str)
                    .is_some_and(|i| i.split('.').next() == Some(OWN));
                if own {
                    return Err(format!(
                        "{at}/item: a card of the home's own, which others do not have"
                    ));
                }
                for (slot, list) in o
                    .get_mut("devices")
                    .and_then(Json::as_object_mut)
                    .into_iter()
                    .flatten()
                {
                    for (i, v) in list.as_array_mut().into_iter().flatten().enumerate() {
                        let at = format!("{at}/devices/{}/{i}", escaped(slot));
                        // The blank itself stands where a screen has a device and its part.
                        let id = self.take(v, &at, Thing::Device)?;
                        *v = json!({ "device": format!("d_{id}"), "part": "main" });
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// The objects of a list, with their places in it.
fn each<'a>(
    o: &'a mut Map<String, Json>,
    k: &str,
) -> impl Iterator<Item = (usize, &'a mut Map<String, Json>)> {
    o.get_mut(k)
        .and_then(Json::as_array_mut)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, v)| v.as_object_mut().map(|o| (i, o)))
}

/// A kind of device the catalogue has.
fn known_kind(v: &Json, at: &str) -> Check {
    match v.as_str().and_then(|k| Catalogue::get().kind(k)) {
        Some(_) => Ok(()),
        None => Err(format!("{at}: no kind of the catalogue")),
    }
}

/// A capability and a value of it that the catalogue has, or a maker's own
/// capability, which it does not hold.
fn known_value(o: &Map<String, Json>, at: &str) -> Check {
    let get = |k: &str| o.get(k).and_then(Json::as_str).unwrap_or_default();
    let (capability, value) = (get("capability"), get("value"));
    if let Some(rest) = capability.strip_prefix("vendor.") {
        let fits = rest.split_once('.').is_some_and(|(maker, name)| {
            !maker.is_empty()
                && maker
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && named(name, usize::MAX)
        });
        return if fits {
            Ok(())
        } else {
            Err(format!("{at}/capability: no maker's capability is written so"))
        };
    }
    match Catalogue::get().capability(capability) {
        None => Err(format!("{at}/capability: no capability of the catalogue")),
        Some(c) if c.value(value).is_none() => Err(format!("{at}/value: {capability} has no such value")),
        Some(_) => Ok(()),
    }
}

impl Document {
    /// A shared page's file, checked. The error says what is wrong and
    /// begins with its place, a JSON pointer, where it has one.
    pub fn of(text: &str) -> Check<Document> {
        if text.len() > MAX_BYTES {
            return Err(format!(
                "larger than the {} KiB of a shared page",
                MAX_BYTES / 1024
            ));
        }
        let mut json: Json = serde_json::from_str(text).map_err(|e| e.to_string())?;
        whole(&mut json);
        let o = object(&json, "")?;
        only(
            o,
            "",
            &[
                "format", "type", "id", "name", "summary", "icon", "blanks", "cards",
            ],
        )?;
        if o.get("format").and_then(Json::as_i64) != Some(1) {
            return Err("/format: 1".into());
        }
        if o.get("type").and_then(Json::as_str) != Some("page") {
            return Err("/type: page".into());
        }
        let id = o.get("id").and_then(Json::as_str).unwrap_or_default().to_owned();
        if !named(&id, 64) {
            return Err("/id: at most 64 small letters, digits and _, a letter first".into());
        }
        let name = words(o, "name", "", MAX_NAME)?.to_owned();
        let mut texts = vec![("/name".to_owned(), name.clone())];
        if o.contains_key("summary") {
            let summary = words(o, "summary", "", MAX_SUMMARY)?;
            texts.push(("/summary".to_owned(), summary.to_owned()));
        }
        if let Some(icon) = o.get("icon") {
            let fits = icon.as_str().is_some_and(|s| {
                (1..=MAX_ICON).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            });
            if !fits {
                return Err("/icon: the name of an icon".into());
            }
        }
        let mut blanks = Blanks::read(o.get("blanks"), &mut texts)?;
        let most = crate::screen::MAX_PAGE_CARDS;
        let mut cards = o
            .get("cards")
            .and_then(Json::as_array)
            .filter(|l| (1..=most).contains(&l.len()))
            .cloned()
            .ok_or_else(|| format!("/cards: 1 to {most} cards"))?;
        for (i, card) in cards.iter_mut().enumerate() {
            let at = format!("/cards/{i}");
            let card = card.as_object_mut().ok_or_else(|| format!("{at}: an object"))?;
            if card.contains_key("name") {
                texts.push((
                    format!("{at}/name"),
                    words(card, "name", &at, MAX_NAME)?.to_owned(),
                ));
            }
            blanks.fill(card, &at)?;
            card.insert("id".into(), json!(format!("c_{i}")));
        }
        if let Some((id, _)) = blanks.there.iter().find(|(_, (_, used))| !used) {
            return Err(format!("/blanks: no card uses the blank {id}"));
        }
        // With something in the place of each blank, it is a page of a screen.
        let page = json!({ "pages": [{ "id": "page", "name": name, "add": cards }] });
        crate::screen::check_layout(&page).map_err(|p| {
            let at =
                p.at.strip_prefix("/pages/0/add")
                    .map_or("/cards".to_owned(), |rest| format!("/cards{rest}"));
            format!("{at}: {}", p.message)
        })?;
        Ok(Document {
            id,
            name,
            texts,
            json,
        })
    }
}

// ---------------------------------------------------------------- the store

/// Keeps a page under its item's id, in place of the one that is there;
/// whether there was room.
pub fn put(conn: &Connection, item: &str, doc: &Document) -> Result<bool, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let others: i64 = conn
        .query_row("SELECT count(*) FROM shared_page WHERE item <> ?1", [item], |r| {
            r.get(0)
        })
        .map_err(e)?;
    if others >= MAX_PAGES {
        return Ok(false);
    }
    conn.execute(
        "INSERT OR REPLACE INTO shared_page (item, document, at) VALUES (?1, ?2, ?3)",
        params![item, doc.json.to_string(), now_ms()],
    )
    .map_err(e)?;
    Ok(true)
}

/// Removes a page. The screens it was added to keep theirs.
pub fn take(conn: &Connection, item: &str) -> Result<(), String> {
    conn.execute("DELETE FROM shared_page WHERE item = ?1", [item])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The refusal of one page more than an installation keeps.
pub fn too_many() -> ApiError {
    ApiError::limit_reached(
        Limit::SharedPages,
        format!("at most {MAX_PAGES} pages made by others are kept"),
    )
}

/// Tells every home's open pages that the shared pages changed (the topic
/// `screens`, with the owner `pages`): they read the list again.
pub fn changed(core: &Core) {
    crate::screens::changed_everywhere(core, "pages");
}

// ------------------------------------------------------------------ the API

async fn list(State(core): St, Auth(_): Auth) -> R {
    let rows: Vec<(String, String)> = core
        .db
        .call(|dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .prepare_cached("SELECT item, document FROM shared_page ORDER BY item")
                .map_err(e)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(e)?
                .collect::<Result<_, _>>()
                .map_err(e)
        })
        .await?;
    let pages: Vec<Json> = rows
        .iter()
        .filter_map(|(item, text)| {
            let doc: Json = serde_json::from_str(text).ok()?;
            Some(json!({ "item": item, "document": doc }))
        })
        .collect();
    ok(json!(pages))
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/pages", get(list))
}

#[cfg(test)]
mod tests;
