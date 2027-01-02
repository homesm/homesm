//! Cards people make (docs/contracts/cards.md): a card is one HTML file that
//! says what it is in a JSON document inside it, and draws what HomeSM gives
//! it. The core keeps the file (`home.db`, `card`), checks that document,
//! and serves the file, with the script it is spoken to by ([`HELPER`]) in
//! front, under a policy that lets it reach nothing ([`POLICY`]): no network,
//! no storage, no cookie, none of the page around it. What a card shows and
//! may switch are the devices a person chose for it on the screen; the page
//! around it hands them over and carries out its commands with the rights of
//! whoever looks (ui/src/home/cards/marketplace.tsx). The core never runs
//! anything of a card.
//!
//! A card comes from the marketplace (marketplace.rs), named as its item, or
//! is the home's own: a file an administrator adds, to use it or to try it
//! before it is shared, named `my_home.<id>`, which no item of the
//! marketplace can be (a publisher's id there is a GitHub login, and none
//! holds a `_`).

use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::body::Body as HttpBody;
use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::Response;
use axum::routing::{delete, get};
use homesm_base::catalogue::Catalogue;
use homesm_base::time::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Limit, R, Raw, at_most, no_content, ok};
use crate::core::Core;
use crate::marketplace::package::{hex, sha256};
use crate::model::Right;

/// The largest card, in bytes: what the marketplace's form takes.
pub const MAX_BYTES: usize = 60 * 1024;
/// The cards an installation keeps, its own and those installed.
pub const MAX_CARDS: i64 = 100;
/// The version of the card interface this core speaks.
pub const INTERFACE: u32 = 1;
/// The publisher's half of the id of a card that is the home's own.
pub const OWN: &str = "my_home";
/// What stands before and after a card's document in its file, written
/// exactly so.
const OPENS: &str = "<script type=\"application/json\" id=\"card\">";
const CLOSES: &str = "</script>";

/// The script and the styles every card starts with.
const HELPER: &str = include_str!("cards/card.js");
const STYLES: &str = include_str!("cards/card.css");

/// What a card may do in the browser: draw itself with its own script and
/// styles and the pictures it holds. It is sandboxed whoever frames it or
/// opens its address, so that its origin is no one's: it reads no cookie and
/// no storage of HomeSM's. Nothing is loaded and nothing sent, and the page
/// that frames it lets it go to no other site (`frame-src`, ui/scripts/csp.ts).
/// A call from browser to browser, which browsers do not hold to a policy, is
/// taken from it by the script in front of it (cards/card.js), with the
/// browser's Trusted Types, so that it makes itself no page that has it.
pub const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; webrtc 'block'; require-trusted-types-for 'script'; trusted-types default; sandbox allow-scripts";

type St = State<Arc<Core>>;

/// Small letters, digits and `_`, a letter first: a card's id, and what its
/// document names its devices and settings.
pub fn is_name(s: &str) -> bool {
    named(s, 32)
}

pub fn named(s: &str, most: usize) -> bool {
    s.len() <= most
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `s` is an item's id, `<publisher>.<name>`, as a manifest has it.
pub fn is_item(s: &str) -> bool {
    s.split_once('.').is_some_and(|(publisher, name)| {
        (1..=39).contains(&publisher.len())
            && !publisher.starts_with(['-', '_'])
            && publisher
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
            && named(name, 64)
    })
}

// ------------------------------------------------------- a card's document

/// What a card says it is (`contracts/schemas/card.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    #[serde(deserialize_with = "whole")]
    pub format: u32,
    /// The version of the card interface it is written for.
    #[serde(deserialize_with = "whole")]
    pub interface: u32,
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The sizes it is drawn at, its own first.
    pub sizes: Vec<Size>,
    /// The kinds of device it is given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<Slot>,
    /// Whether it sends commands to them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub controls: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<Setting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Small,
    Wide,
    Large,
    Full,
}

/// A kind of device a card is given, which a person chooses on the screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub id: String,
    pub name: String,
    /// What a device needs to be chosen.
    pub capability: String,
    /// Whether several are chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub many: bool,
    /// Whether the card works without one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// What a person chooses of a card besides its devices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: SettingKind,
    pub default: Json,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<Choice>>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

/// A whole number, `1.0` too: the schema and the marketplace's check take it
/// for the number 1.
fn whole<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let n = serde_json::Number::deserialize(d)?;
    if n.as_f64() == Some(1.0) {
        return Ok(1);
    }
    n.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| D::Error::custom("a whole number"))
}

/// What may be left out, and is no `null` where it is written.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Text,
    Number,
    Switch,
    Choice,
    Colour,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

pub const MAX_NAME: usize = 60;
pub const MAX_SUMMARY: usize = 200;
const MAX_CHOICES: usize = 20;

/// Words a person reads on one line, as the schemas of a card and a shared
/// page have them: 1 to `most` characters, no space at their ends.
pub fn one_line(at: &str, s: &str, most: usize) -> Result<(), String> {
    let n = s.chars().count();
    // A byte order mark is a space, and the two separators end a line, to
    // the schema.
    let space = |c: char| c.is_whitespace() || c == '\u{feff}';
    let ends = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if n == 0 || n > most || s.trim_matches(space) != s || s.chars().any(ends) {
        return Err(format!("{at}: 1 to {most} characters on one line"));
    }
    Ok(())
}

fn is_colour(s: &str) -> bool {
    s.strip_prefix('#').is_some_and(|h| {
        h.len() == 6
            && h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Document {
    /// The document of a card's file, checked. The error says what is wrong
    /// and where, for whoever wrote it.
    pub fn of(html: &str) -> Result<Document, String> {
        let (_, text) = Document::text(html)?;
        if html.to_ascii_lowercase().contains("srcdoc") {
            return Err("srcdoc: a card holds no other page".into());
        }
        let doc: Document =
            serde_json::from_str(text).map_err(|e| format!("the document that says what it is: {e}"))?;
        doc.check()?;
        Ok(doc)
    }

    /// Where the document's JSON begins in a card's file, and its text.
    pub fn text(html: &str) -> Result<(usize, &str), String> {
        let start = html
            .find(OPENS)
            .ok_or_else(|| format!("it does not say what it is: write {OPENS} and its JSON document"))?
            + OPENS.len();
        let rest = html.get(start..).unwrap_or_default();
        let end = rest
            .find(CLOSES)
            .ok_or_else(|| format!("the document that says what it is has no {CLOSES}"))?;
        if rest.contains(OPENS) {
            return Err("it says twice what it is".into());
        }
        Ok((start, rest.get(..end).unwrap_or_default()))
    }

    /// Every text a person reads of it, with its place as a JSON pointer.
    pub fn texts(&self) -> Vec<(String, &str)> {
        let mut out = vec![("/name".to_owned(), self.name.as_str())];
        out.extend(self.summary.as_deref().map(|s| ("/summary".to_owned(), s)));
        for (i, d) in self.devices.iter().enumerate() {
            out.push((format!("/devices/{i}/name"), d.name.as_str()));
        }
        for (i, s) in self.settings.iter().enumerate() {
            out.push((format!("/settings/{i}/name"), s.name.as_str()));
            for (j, c) in s.choices.iter().flatten().enumerate() {
                out.push((format!("/settings/{i}/choices/{j}/name"), c.name.as_str()));
            }
        }
        out
    }

    fn check(&self) -> Result<(), String> {
        let words = one_line;
        let id = |at: &str, s: &str, most: usize| -> Result<(), String> {
            if named(s, most) {
                Ok(())
            } else {
                Err(format!(
                    "{at}: at most {most} small letters, digits and _, a letter first"
                ))
            }
        };
        if self.format != 1 {
            return Err("/format: 1".into());
        }
        if self.interface != INTERFACE {
            return Err(format!(
                "/interface: this version of HomeSM speaks {INTERFACE}, and the card is written for {}",
                self.interface
            ));
        }
        id("/id", &self.id, 64)?;
        words("/name", &self.name, MAX_NAME)?;
        if let Some(s) = &self.summary {
            words("/summary", s, MAX_SUMMARY)?;
        }
        if self.sizes.is_empty() {
            return Err("/sizes: at least one".into());
        }
        if (1..self.sizes.len()).any(|i| self.sizes[..i].contains(&self.sizes[i])) {
            return Err("/sizes: each once".into());
        }
        if self.devices.len() > crate::screen::MAX_SLOTS {
            return Err(format!("/devices: at most {}", crate::screen::MAX_SLOTS));
        }
        let known = Catalogue::get();
        for (i, d) in self.devices.iter().enumerate() {
            let at = format!("/devices/{i}");
            id(&format!("{at}/id"), &d.id, 32)?;
            words(&format!("{at}/name"), &d.name, MAX_NAME)?;
            if known.capability(&d.capability).is_none() {
                return Err(format!(
                    "{at}/capability: {:?} is no capability of the catalogue",
                    d.capability
                ));
            }
            if self.devices[..i].iter().any(|x| x.id == d.id) {
                return Err(format!("{at}/id: another one is named so"));
            }
        }
        if self.settings.len() > crate::screen::MAX_CARD_SETTINGS {
            return Err(format!("/settings: at most {}", crate::screen::MAX_CARD_SETTINGS));
        }
        for (i, s) in self.settings.iter().enumerate() {
            let at = format!("/settings/{i}");
            id(&format!("{at}/id"), &s.id, 32)?;
            words(&format!("{at}/name"), &s.name, MAX_NAME)?;
            if self.settings[..i].iter().any(|x| x.id == s.id) {
                return Err(format!("{at}/id: another one is named so"));
            }
            s.check(&at)?;
        }
        Ok(())
    }
}

impl Setting {
    fn check(&self, at: &str) -> Result<(), String> {
        let wrong = |what: &str| Err(format!("{at}/default: {what}"));
        if self.choices.is_some() != (self.kind == SettingKind::Choice) {
            return Err(format!("{at}/choices: with the type choice, and with no other"));
        }
        let choices = self.choices.as_deref().unwrap_or_default();
        if (self.min.is_some() || self.max.is_some()) && self.kind != SettingKind::Number {
            return Err(format!("{at}: min and max only with the type number"));
        }
        match self.kind {
            SettingKind::Text => match self.default.as_str() {
                Some(s) if s.chars().count() <= crate::screen::MAX_SETTING_TEXT => {}
                _ => return wrong("a text"),
            },
            SettingKind::Switch if !self.default.is_boolean() => return wrong("true or false"),
            SettingKind::Switch => {}
            SettingKind::Colour if !self.default.as_str().is_some_and(is_colour) => {
                return wrong("a colour, # and six small hexadecimal digits");
            }
            SettingKind::Colour => {}
            SettingKind::Number => {
                if let (Some(lo), Some(hi)) = (self.min, self.max)
                    && lo >= hi
                {
                    return Err(format!("{at}/max: above min"));
                }
                match self.default.as_f64() {
                    Some(n) if self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n <= m) => {}
                    _ => return wrong("a number from min to max"),
                }
            }
            SettingKind::Choice => {
                if choices.is_empty() || choices.len() > MAX_CHOICES {
                    return Err(format!("{at}/choices: 1 to {MAX_CHOICES}"));
                }
                for (i, c) in choices.iter().enumerate() {
                    if !named(&c.id, 32) || choices[..i].iter().any(|x| x.id == c.id) {
                        return Err(format!(
                            "{at}/choices/{i}/id: small letters, digits and _, a letter first, each once"
                        ));
                    }
                    let n = c.name.chars().count();
                    if n == 0 || n > MAX_NAME {
                        return Err(format!("{at}/choices/{i}/name: 1 to {MAX_NAME} characters"));
                    }
                }
                if !self
                    .default
                    .as_str()
                    .is_some_and(|s| choices.iter().any(|c| c.id == s))
                {
                    return wrong("the id of one of its choices");
                }
            }
        }
        Ok(())
    }
}

// ----------------------------------------------------------- what is served

/// A card's file with the script and styles it starts with, which stand
/// right after its doctype so that they come before anything of its own.
fn page(html: &str) -> String {
    const DOCTYPE: &str = "<!doctype html>";
    let html = html.trim_start_matches('\u{feff}').trim_start();
    let own = match html.get(..DOCTYPE.len()) {
        Some(d) if d.eq_ignore_ascii_case(DOCTYPE) => html.get(DOCTYPE.len()..).unwrap_or_default(),
        _ => html,
    };
    format!(
        "{DOCTYPE}<meta charset=\"utf-8\"><style>{}</style><script>{HELPER}</script>{own}",
        STYLES.trim()
    )
}

/// The part of a card's address that changes with the script and styles
/// every card starts with.
fn helper_version() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        let mut all = HELPER.as_bytes().to_vec();
        all.extend_from_slice(STYLES.as_bytes());
        hex(&sha256(&all)).chars().take(8).collect()
    })
}

/// The version in a card's address: a changed card, or another script of
/// HomeSM's in front of it, has another address, so that browsers keep what
/// they read.
fn address_version(sha: &str) -> String {
    format!("{}{}", sha.get(..8).unwrap_or(sha), helper_version())
}

// ---------------------------------------------------------------- the store

/// Keeps a card under `id`, in place of the one that is there.
pub fn put(conn: &Connection, id: &str, doc: &Document, html: &str, own: bool) -> Result<bool, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let there: bool = conn
        .query_row("SELECT count(*) FROM card WHERE id = ?1", [id], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(e)?
        > 0;
    let n: i64 = conn
        .query_row("SELECT count(*) FROM card", [], |r| r.get(0))
        .map_err(e)?;
    if !there && n >= MAX_CARDS {
        return Ok(false);
    }
    let text = serde_json::to_string(doc).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO card (id, document, html, sha256, own, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, text, html, hex(&sha256(html.as_bytes())), own, now_ms()],
    )
    .map_err(e)?;
    Ok(true)
}

/// Removes a card; whether there was one.
pub fn take(conn: &Connection, id: &str, own: bool) -> Result<bool, String> {
    conn.execute("DELETE FROM card WHERE id = ?1 AND own = ?2", params![id, own])
        .map(|n| n > 0)
        .map_err(|e| e.to_string())
}

/// The file of a card of the home's own, by its item's id.
pub fn own_file(conn: &Connection, id: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT html FROM card WHERE id = ?1 AND own", [id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())
}

/// The refusal of one card more than an installation keeps.
pub fn too_many() -> ApiError {
    ApiError::limit_reached(
        Limit::Cards,
        format!("at most {MAX_CARDS} cards people made are kept"),
    )
}

/// A card as the API says it (`MadeCard`).
fn card_json(id: &str, document: &str, sha: &str, own: bool) -> Option<Json> {
    let doc: Json = serde_json::from_str(document).ok()?;
    Some(json!({ "item": id, "own": own, "address": address_version(sha), "document": doc }))
}

// ------------------------------------------------------------------ the API

async fn list(State(core): St, Auth(_): Auth) -> R {
    let rows: Vec<(String, String, String, bool)> = core
        .db
        .call(|dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .prepare_cached("SELECT id, document, sha256, own FROM card ORDER BY id")
                .map_err(e)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(e)?
                .collect::<Result<_, _>>()
                .map_err(e)
        })
        .await?;
    let cards: Vec<Json> = rows
        .iter()
        .filter_map(|(id, doc, sha, own)| card_json(id, doc, sha, *own))
        .collect();
    ok(json!(cards))
}

async fn add(State(core): St, Auth(p): Auth, Raw(body): Raw) -> R {
    p.need_installation(Right::Administer)?;
    let html =
        std::str::from_utf8(&body).map_err(|_| ApiError::invalid("/", "the file is not UTF-8 text"))?;
    let doc = Document::of(html).map_err(|e| ApiError::invalid("/", e))?;
    let id = format!("{OWN}.{}", doc.id);
    let (id2, doc2, html2, by) = (id.clone(), doc.clone(), html.to_owned(), p.person.clone());
    let kept = core
        .db
        .call(move |dbs| {
            let before: Option<String> = dbs
                .home
                .query_row("SELECT document FROM card WHERE id = ?1", [&id2], |r| r.get(0))
                .optional()
                .map_err(|e| e.to_string())?;
            if !put(&dbs.home, &id2, &doc2, &html2, true)? {
                return Ok(false);
            }
            let was = before
                .and_then(|t| serde_json::from_str::<Document>(&t).ok())
                .map(|d| d.name);
            let what = if was.is_some() {
                "card.changed"
            } else {
                "card.added"
            };
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                what,
                Some(&id2),
                was.as_deref(),
                Some(&doc2.name),
            )?;
            Ok(true)
        })
        .await?;
    if !kept {
        return Err(too_many());
    }
    changed(&core);
    let text = serde_json::to_string(&doc).map_err(|e| ApiError::internal(e.to_string()))?;
    ok(card_json(&id, &text, &hex(&sha256(html.as_bytes())), true)
        .ok_or_else(|| ApiError::internal("the card was kept and does not read"))?)
}

async fn remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_installation(Right::Administer)?;
    let by = p.person.clone();
    let gone = core
        .db
        .call(move |dbs| {
            if !take(&dbs.home, &id, true)? {
                return Ok(false);
            }
            crate::db::record_change(&dbs.home, Some(&by), "card.removed", Some(&id), None, None)?;
            Ok(true)
        })
        .await?;
    if !gone {
        return Err(ApiError::not_found("card of the home's own"));
    }
    changed(&core);
    no_content()
}

/// Tells every home's open pages that the cards changed (the topic
/// `screens`, with the owner `cards`): they read the list again.
pub fn changed(core: &Core) {
    crate::screens::changed_everywhere(core, "cards");
}

/// The headers a card's page is served with, here and when it is passed on
/// from another home (homes/proxy.rs).
pub fn framed(r: &mut Response) {
    let h = r.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    h.insert(
        HeaderName::from_static("x-dns-prefetch-control"),
        HeaderValue::from_static("off"),
    );
}

async fn show(State(core): St, Auth(_): Auth, Path((id, version)): Path<(String, String)>) -> R {
    let row: Option<(String, String)> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row("SELECT html, sha256 FROM card WHERE id = ?1", [&id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()
                .map_err(|e| e.to_string())
        })
        .await?;
    let Some((html, sha)) = row else {
        return Err(ApiError::not_found("card"));
    };
    let mut r = Response::new(HttpBody::from(page(&html)));
    framed(&mut r);
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    // Only the address of this very card is kept: an older one has the
    // card as it is now, once.
    if version == address_version(&sha) {
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        );
    }
    Ok(r)
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/cards", at_most(MAX_BYTES, get(list).post(add)))
        .route("/cards/{item}", delete(remove))
        .route("/cards/{item}/{version}", get(show))
}

#[cfg(test)]
mod tests;
