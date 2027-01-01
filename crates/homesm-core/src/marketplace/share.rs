//! Sharing from the app (docs/contracts/marketplace.md, "Sharing from the
//! app"): `POST /marketplace/share` checks a description under "Yours", a
//! recipe of the home's own, a card of the installation's own or a page the
//! browser made of one on the home screen as the marketplace's check takes
//! it, answers the
//! one file a person shares, and with nothing refused the address of the
//! marketplace's form on GitHub, filled in with that file.
//!
//! A description is read and checked by the module for described devices
//! (its `share` answer at the list of the `describe` conversation); a recipe
//! by the rules' portable check and refusals ([`homesm_rules::share`]); a
//! card by the document in its file ([`crate::cards::Document`]) and the
//! texts it shows, and so is a page ([`crate::shared_pages::Document`]). The
//! home keeps nothing of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use homesm_lists::share::{self as rules, Lines, Place, code};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{
    MARKETPLACE_REPOSITORY, Runs, St, administers, described_runs, in_demo, look_over, package, records,
    step, stored_recipe, to_the_end, unavailable,
};
use crate::api::{ApiError, Auth, Body, R, ok};
use crate::core::{Core, lock};

/// The longest id of a description or a recipe that is shared, in characters.
pub const ID_MAX_CHARS: usize = 100;
/// The longest address of the marketplace's form that carries the file's
/// text.
pub const ADDRESS_MAX_CHARS: usize = 6000;
/// How deep a recipe's JSON may nest when its file is written: the depth
/// `serde_json` reads.
const DEPTH_MAX: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    DeviceDescription,
    Recipe,
    Card,
    Page,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareBody {
    kind: Kind,
    /// Of what the home stores.
    #[serde(default)]
    id: String,
    /// A page, as JSON text.
    #[serde(default)]
    document: String,
}

// ------------------------------------------------------------- a JSON file

/// A JSON value with the bytes it stands at: a scalar's own text, and an
/// object's members with their keys as written.
enum J<'a> {
    Object(Vec<(&'a str, usize, J<'a>)>),
    Array(Vec<J<'a>>, usize),
    Scalar(&'a str, usize),
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn space(&mut self) {
        let bytes = self.text.as_bytes();
        while self.at < bytes.len() && matches!(bytes[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    fn string(&mut self) -> Result<&'a str, String> {
        let bytes = self.text.as_bytes();
        let start = self.at;
        self.at += 1;
        while self.at < bytes.len() {
            match bytes[self.at] {
                b'\\' => self.at += 2,
                b'"' => {
                    self.at += 1;
                    return Ok(&self.text[start..self.at]);
                }
                _ => self.at += 1,
            }
        }
        Err("a text does not end".into())
    }

    fn value(&mut self, depth: usize) -> Result<J<'a>, String> {
        if depth > DEPTH_MAX {
            return Err(format!("deeper than {DEPTH_MAX}"));
        }
        self.space();
        let bytes = self.text.as_bytes();
        let start = self.at;
        match bytes.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                self.space();
                if bytes.get(self.at) == Some(&b'}') {
                    self.at += 1;
                    return Ok(J::Object(members));
                }
                loop {
                    self.space();
                    if bytes.get(self.at) != Some(&b'"') {
                        return Err("a key is no text".into());
                    }
                    let key_at = self.at;
                    let key = self.string()?;
                    self.space();
                    if bytes.get(self.at) != Some(&b':') {
                        return Err("a key has no value".into());
                    }
                    self.at += 1;
                    let value = self.value(depth + 1)?;
                    members.push((key, key_at, value));
                    self.space();
                    match bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(J::Object(members));
                        }
                        _ => return Err("an object does not end".into()),
                    }
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if bytes.get(self.at) == Some(&b']') {
                    self.at += 1;
                    return Ok(J::Array(items, start));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    match bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(J::Array(items, start));
                        }
                        _ => return Err("a list does not end".into()),
                    }
                }
            }
            Some(b'"') => Ok(J::Scalar(self.string()?, start)),
            Some(_) => {
                while self.at < bytes.len()
                    && (bytes[self.at].is_ascii_alphanumeric() || b"+-.".contains(&bytes[self.at]))
                {
                    self.at += 1;
                }
                if self.at == start {
                    return Err("not a value".into());
                }
                Ok(J::Scalar(&self.text[start..self.at], start))
            }
            None => Err("the text ends early".into()),
        }
    }
}

fn read_json(text: &str) -> Result<J<'_>, String> {
    let mut r = Reader { text, at: 0 };
    let root = r.value(0)?;
    r.space();
    if r.at != text.len() {
        return Err("more follows the document".into());
    }
    Ok(root)
}

fn print(j: &J<'_>, indent: usize, out: &mut String) {
    match j {
        J::Scalar(raw, _) => out.push_str(raw),
        J::Object(members) if members.is_empty() => out.push_str("{}"),
        J::Array(items, _) if items.is_empty() => out.push_str("[]"),
        J::Object(members) => {
            out.push_str("{\n");
            for (i, (key, _, value)) in members.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(key);
                out.push_str(": ");
                print(value, indent + 2, out);
                out.push_str(if i + 1 < members.len() { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
        J::Array(items, _) => {
            out.push_str("[\n");
            for (i, value) in items.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                print(value, indent + 2, out);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
    }
}

/// The file of a recipe or a page: its document as JSON indented with two
/// spaces, its keys in the order they are in, with line feeds and a last
/// line end.
pub fn json_file(stored: &str) -> Result<String, String> {
    let mut out = String::with_capacity(stored.len() * 2);
    print(&read_json(stored)?, 0, &mut out);
    out.push('\n');
    Ok(out)
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Where each JSON pointer of a file stands: a scalar's own bytes (a text's
/// without the quotes around it, so that a place covers the id it names),
/// and the key of anything else.
fn locate(j: &J<'_>, at: String, key: Option<(usize, usize)>, out: &mut BTreeMap<String, (usize, usize)>) {
    match j {
        J::Scalar(raw, start) => {
            let quoted = raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"');
            let place = if quoted {
                (start + 1, raw.len() - 2)
            } else {
                (*start, raw.len())
            };
            out.insert(at, place);
        }
        J::Object(members) => {
            out.insert(at.clone(), key.unwrap_or((0, 0)));
            for (raw, key_at, value) in members {
                let name: String = serde_json::from_str(raw).unwrap_or_default();
                locate(
                    value,
                    format!("{at}/{}", escaped(&name)),
                    Some((*key_at, raw.len())),
                    out,
                );
            }
        }
        J::Array(items, start) => {
            out.insert(at.clone(), key.unwrap_or((*start, 1)));
            for (i, value) in items.iter().enumerate() {
                locate(value, format!("{at}/{i}"), None, out);
            }
        }
    }
}

fn place_of(at: &BTreeMap<String, (usize, usize)>, lines: &Lines<'_>, code: &str, pointer: &str) -> Place {
    let mut probe = pointer;
    loop {
        if let Some((start, len)) = at.get(probe) {
            return lines.place(code, *start, *len, Some(pointer.to_owned()));
        }
        match probe.rfind('/') {
            Some(i) => probe = &probe[..i],
            None => return Place::unknown(code, Some(pointer.to_owned())),
        }
    }
}

/// Checks a recipe's file for sharing: the rules' portable check, what names
/// a thing of a home, and the texts a community item shows. Answers each
/// refusal with its place, in the order of the file.
pub fn check_recipe_file(text: &str) -> Vec<Place> {
    let lines = Lines::new(text);
    if text.len() > rules::FILE_MAX_BYTES {
        return vec![Place::unknown(code::TOO_LARGE, None)];
    }
    let (tree, doc) = match (read_json(text), serde_json::from_str::<Json>(text)) {
        (Ok(tree), Ok(doc)) => (tree, doc),
        _ => return vec![Place::unknown(code::SCHEMA, None)],
    };
    let mut at = BTreeMap::new();
    locate(&tree, String::new(), None, &mut at);
    let place = |code: &str, pointer: &str| place_of(&at, &lines, code, pointer);
    let mut out: Vec<Place> = homesm_rules::share::portable(&doc)
        .iter()
        .map(|p| place(code::SCHEMA, &p.at))
        .collect();
    out.extend(
        homesm_rules::share::refusals(&doc)
            .iter()
            .map(|(c, p)| place(c, p)),
    );
    for field in ["name", "description"] {
        if let Some(text) = doc[field].as_str() {
            let pointer = format!("/{field}");
            if rules::reserved_word(text) {
                out.push(place(code::RESERVED_WORD, &pointer));
            }
            if rules::lookalike(text) {
                out.push(place(code::LOOKALIKE, &pointer));
            }
        }
    }
    if doc["name"]
        .as_str()
        .is_some_and(|n| n.chars().count() > rules::NAME_MAX_CHARS)
    {
        out.push(place(code::NAME_TOO_LONG, "/name"));
    }
    if doc["id"]
        .as_str()
        .is_some_and(|id| rules::item_name(id).is_none())
    {
        out.push(place(code::ID_SHAPE, "/id"));
    }
    out.sort();
    out.dedup();
    out
}

/// What is refused of a document that was read: the words of its name and
/// summary, and the letters of every text in `texts`, each with its place.
fn refused_texts<'a>(
    texts: impl Iterator<Item = (&'a str, &'a str)>,
    place: impl Fn(&str, &str) -> Place,
) -> Vec<Place> {
    let mut out = Vec::new();
    for (pointer, words) in texts {
        if matches!(pointer, "/name" | "/summary") && rules::reserved_word(words) {
            out.push(place(code::RESERVED_WORD, pointer));
        }
        if rules::lookalike(words) {
            out.push(place(code::LOOKALIKE, pointer));
        }
    }
    out.sort();
    out
}

/// The place a sentence of a document's check begins with, when it does.
fn pointer_of(sentence: &str) -> &str {
    sentence
        .split(':')
        .next()
        .filter(|p| p.starts_with('/'))
        .unwrap_or("")
}

/// Checks a shared page's file: what a home would not install either, and
/// the texts a community item shows. Answers each refusal with its place, in
/// the order of the file.
pub fn check_page_file(text: &str) -> Vec<Place> {
    if text.len() > rules::FILE_MAX_BYTES {
        return vec![Place::unknown(code::TOO_LARGE, None)];
    }
    let lines = Lines::new(text);
    let mut at = BTreeMap::new();
    match read_json(text) {
        Ok(tree) => locate(&tree, String::new(), None, &mut at),
        Err(_) => return vec![Place::unknown(code::SCHEMA, None)],
    }
    let place = |code: &str, pointer: &str| place_of(&at, &lines, code, pointer);
    match crate::shared_pages::Document::of(text) {
        Ok(doc) => refused_texts(doc.texts.iter().map(|(p, w)| (p.as_str(), w.as_str())), place),
        Err(e) => vec![place(code::SCHEMA, pointer_of(&e))],
    }
}

/// Checks a card's file for sharing: the document that says what it is, and
/// the texts a community item shows. Answers each refusal with its place, in
/// the order of the file.
pub fn check_card_file(text: &str) -> Vec<Place> {
    if text.len() > rules::FILE_MAX_BYTES {
        return vec![Place::unknown(code::TOO_LARGE, None)];
    }
    let lines = Lines::new(text);
    let Ok((start, json)) = crate::cards::Document::text(text) else {
        return vec![Place::unknown(code::SCHEMA, None)];
    };
    let mut at = BTreeMap::new();
    match read_json(json) {
        Ok(tree) => locate(&tree, String::new(), None, &mut at),
        Err(_) => return vec![lines.place(code::SCHEMA, start, 0, None)],
    }
    for place in at.values_mut() {
        place.0 += start;
    }
    let place = |code: &str, pointer: &str| place_of(&at, &lines, code, pointer);
    match crate::cards::Document::of(text) {
        Ok(doc) => refused_texts(doc.texts().iter().map(|(p, w)| (p.as_str(), *w)), place),
        Err(e) => vec![place(code::SCHEMA, pointer_of(&e))],
    }
}

// ------------------------------------------------------------- the address

/// Every byte but the unreserved ones of an address, percent-encoded.
fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The address of the marketplace's form for an item on GitHub, filled in
/// with the item's name, its file's name and the file's text, and whether it
/// carries that text: without it when the whole address would be longer than
/// [`ADDRESS_MAX_CHARS`].
pub fn form_address(title: &str, file: &str, text: &str) -> (String, bool) {
    let base = format!(
        "{MARKETPLACE_REPOSITORY}/issues/new?template=share.yml&title={}&file={}",
        encoded(title),
        encoded(file)
    );
    let whole = format!("{base}&text={}", encoded(text));
    if whole.len() <= ADDRESS_MAX_CHARS {
        (whole, true)
    } else {
        (base, false)
    }
}

// ------------------------------------------------------------- the route

fn not_yours(what: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "not_yours",
        format!("{what} is built in or came from the marketplace: only what is the home's own is shared"),
    )
}

/// The module's answer to `share` at its list: the stored text and the rows
/// of what is refused, or the code of why there is nothing to check.
fn shared_of(answer: &Json) -> Result<(String, Vec<Place>), Option<String>> {
    let rows: Vec<&Json> = answer["table"]["rows"].as_array().into_iter().flatten().collect();
    let cell = |row: &Json, column: &str| row[column]["text"].as_str().unwrap_or_default().to_owned();
    if answer["kind"] != "form" {
        return Err(rows.first().map(|row| cell(row, "code")));
    }
    let Some(text) = answer["form"]["properties"]["document"]["default"].as_str() else {
        return Err(None);
    };
    let number = |row: &Json, column: &str| cell(row, column).parse::<u32>().unwrap_or(0);
    let places = rows
        .iter()
        .map(|row| Place {
            line: number(row, "line").max(1),
            column: number(row, "column").max(1),
            code: cell(row, "code"),
            length: number(row, "length"),
            at: Some(cell(row, "at")).filter(|a| !a.is_empty()),
            sentence: Some(cell(row, "sentence"))
                .filter(|s| matches!(s.as_str(), "quotes" | "digits" | "property" | "text")),
        })
        .collect();
    Ok((text.to_owned(), places))
}

/// A stored description of the person's own and what the module refuses in
/// it, in the conversation kept for sharing, or a new one when that is gone.
async fn described(core: &Arc<Core>, id: &str) -> Result<(String, Vec<Place>), ApiError> {
    let mut kept = lock(&core.market.sharer).take();
    loop {
        let reused = kept.is_some();
        let flow = match kept.take() {
            Some(flow) => flow,
            None => step(core, None, Json::Null).await?.0,
        };
        let answer = match step(core, Some(&flow), json!({ "share": id })).await {
            Ok((_, answer)) => answer,
            // The conversation that was kept is gone: once more in a new one.
            Err(_) if reused => continue,
            Err(e) => return Err(e),
        };
        match shared_of(&answer) {
            Ok(shared) => {
                *lock(&core.market.sharer) = Some(flow);
                return Ok(shared);
            }
            Err(Some(why)) if why == "not_found" || why == "not_yours" => {
                *lock(&core.market.sharer) = Some(flow);
                return Err(if why == "not_found" {
                    ApiError::not_found("device description")
                } else {
                    not_yours(&format!("the description {id}"))
                });
            }
            // Not at its list any more: once more in a new one.
            Err(_) if reused => {}
            Err(_) => return Err(unavailable(super::words(&answer))),
        }
    }
}

/// The place of a description's `id:` line, for a refusal the core makes.
fn id_place(text: &str, lines: &Lines<'_>, code: &str) -> Place {
    let found = text
        .match_indices("id:")
        .find(|(i, _)| *i == 0 || text.as_bytes()[i - 1] == b'\n');
    match found {
        Some((i, _)) => {
            let rest = &text[i + 3..];
            let value = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let len = rest[value..]
                .find(['\n', '\r', ' ', '#'])
                .unwrap_or(rest.len() - value);
            lines.place(code, i + 3 + value, len, Some("/id".into()))
        }
        None => Place::unknown(code, Some("/id".into())),
    }
}

pub(super) async fn share_api(State(core): St, Auth(p): Auth, Body(b): Body<ShareBody>) -> R {
    administers(&p)?;
    in_demo(&core)?;
    if b.kind == Kind::Page {
        if b.document.is_empty() {
            return Err(ApiError::invalid("/document", "the page, as JSON text"));
        }
    } else if b.id.is_empty() || b.id.chars().count() > ID_MAX_CHARS {
        return Err(ApiError::invalid(
            "/id",
            format!("a description's, a recipe's or a card's id: 1 to {ID_MAX_CHARS} characters"),
        ));
    }
    let (name, text, mut refused) = match b.kind {
        Kind::DeviceDescription => {
            // One at a time, beside no look, install or removal, which
            // start and stop the module and use its conversations; and to
            // its end, so that a look that started the module stops it
            // again whatever becomes of the request.
            let (looker, who, id) = (core.clone(), p.clone(), b.id.clone());
            let (text, mut refused) = to_the_end(async move {
                let _busy = looker.market.busy.lock().await;
                let for_this_look = described_runs(&looker, &who, Runs::ForALook).await?;
                let shared = described(&looker, &id).await;
                if for_this_look {
                    look_over(&looker).await;
                }
                shared
            })
            .await?;
            // The id of a description an installed item put in the home.
            let installed = records(&core)
                .await
                .map_err(ApiError::internal)?
                .iter()
                .any(|r| r.kind == "device_descriptions" && r.files.iter().any(|f| f.became == b.id));
            if installed {
                refused.push(id_place(&text, &Lines::new(&text), code::INSTALLED_ITEM_ID));
            }
            (format!("{}.device.yaml", b.id), text, refused)
        }
        Kind::Recipe => {
            if !(p.is_admin() || p.rights.home >= crate::model::Right::Configure) {
                return Err(ApiError::forbidden("you may not change automations"));
            }
            let stored = stored_recipe(&core, &p.home, &b.id)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(|| ApiError::not_found("recipe"))?;
            // One an installed item put in the home, while nobody changed it.
            let from_item = records(&core).await.map_err(ApiError::internal)?.iter().any(|r| {
                r.kind == "recipe"
                    && r.home == p.home
                    && r.files
                        .iter()
                        .any(|f| f.became == b.id && f.kept == super::recipe_digest(&stored))
            });
            if from_item {
                return Err(not_yours(&format!("the recipe {}", b.id)));
            }
            let text = json_file(&stored).map_err(ApiError::internal)?;
            let refused = check_recipe_file(&text);
            (format!("{}.json", b.id), text, refused)
        }
        Kind::Card => {
            let id = b.id.clone();
            let text = core
                .db
                .call(move |dbs| crate::cards::own_file(&dbs.home, &id))
                .await?
                .ok_or_else(|| ApiError::not_found("card of one's own"))?;
            let refused = check_card_file(&text);
            let name = b.id.split_once('.').map_or(b.id.as_str(), |(_, n)| n);
            (format!("{name}.card.html"), text, refused)
        }
        Kind::Page => {
            let text = json_file(&b.document)
                .map_err(|e| ApiError::invalid("/document", format!("no JSON: {e}")))?;
            let refused = check_page_file(&text);
            (format!("{}.page.json", named_in(&text, "id")), text, refused)
        }
    };
    refused.sort();
    refused.dedup();
    refused.truncate(rules::FOUND_MAX);
    let mut marked = rules::marks(&text);
    let more = marked.len() > rules::FOUND_MAX;
    marked.truncate(rules::FOUND_MAX);
    let item_name = match b.kind {
        Kind::DeviceDescription => homesm_described_name(&text),
        Kind::Recipe | Kind::Page => named_in(&text, "name"),
        Kind::Card => crate::cards::Document::of(&text)
            .map(|d| d.name)
            .unwrap_or_default(),
    };
    let open = refused.is_empty().then(|| {
        let (address, carries_text) = form_address(&item_name, &name, &text);
        json!({ "address": address, "carries_text": carries_text })
    });
    let mut answer = json!({
        "item": { "name": item_name },
        "file": {
            "name": name,
            "sha256": package::hex(&package::sha256(text.as_bytes())),
            "bytes": text.len(),
            "text": text,
        },
        "refused": refused,
        "marked": marked,
        "more": more,
    });
    if let Some(open) = open {
        answer["open"] = open;
    }
    ok(answer)
}

/// A text a JSON document holds under `key`; empty when it has none.
fn named_in(text: &str, key: &str) -> String {
    serde_json::from_str::<Json>(text)
        .ok()
        .and_then(|d| d[key].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// A description's item name: its title, else its maker and model.
fn homesm_described_name(text: &str) -> String {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        maker: String,
        #[serde(default)]
        model: String,
    }
    serde_saphyr::from_str::<Head>(text)
        .map(|h| h.title.unwrap_or_else(|| format!("{} {}", h.maker, h.model)))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recipe_s_file_keeps_its_order_and_its_texts() {
        let stored = r#"{"format":1,"type":"recipe","id":"z","name":"Ä \"x\"","blanks":[],"rule":{"when":[{"id":"a","kind":"sun","event":"sunset"}],"then":[],"n":1.50}}"#;
        let file = json_file(stored).unwrap();
        assert_eq!(
            file,
            "{\n  \"format\": 1,\n  \"type\": \"recipe\",\n  \"id\": \"z\",\n  \"name\": \"Ä \\\"x\\\"\",\n  \"blanks\": [],\n  \"rule\": {\n    \"when\": [\n      {\n        \"id\": \"a\",\n        \"kind\": \"sun\",\n        \"event\": \"sunset\"\n      }\n    ],\n    \"then\": [],\n    \"n\": 1.50\n  }\n}\n" // text-spaces: meant
        );
        // Written once more, it is the same.
        assert_eq!(json_file(&file).unwrap(), file);
    }

    #[test]
    fn every_shared_recipe_card_and_page_case_has_its_verdict() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/share-cases");
        let list: Json =
            serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
        let mut ran = 0;
        let cases = list["cases"].as_array().unwrap();
        let named = |ending: &str| {
            cases
                .iter()
                .filter(|c| c["file"].as_str().unwrap().ends_with(ending))
                .count()
        };
        let (descriptions, cards, pages) = (named(".device.yaml"), named(".card.html"), named(".page.json"));
        let recipes = named(".json") - pages;
        // Every case is a recipe, a card, a page or a description; the descriptions are the module's to run.
        assert_eq!(
            recipes + cards + pages + descriptions,
            cases.len(),
            "a case of no kind"
        );
        for case in cases {
            let file = case["file"].as_str().unwrap();
            if file.ends_with(".device.yaml") {
                continue;
            }
            let text = std::fs::read_to_string(dir.join(file)).unwrap();
            let found = if file.ends_with(".card.html") {
                check_card_file(&text)
            } else if file.ends_with(".page.json") {
                check_page_file(&text)
            } else {
                // The cases are files as Share writes them.
                assert_eq!(json_file(&text).unwrap(), text, "{file}");
                check_recipe_file(&text)
            };
            let mut got: Vec<&str> = found.iter().map(|p| p.code.as_str()).collect();
            got.sort_unstable();
            got.dedup();
            let want: Vec<&str> = case["codes"]
                .as_array()
                .map(|a| a.iter().filter_map(Json::as_str).collect())
                .unwrap_or_default();
            let problems: Vec<String> = serde_json::from_str::<Json>(&text)
                .map(|d| {
                    homesm_rules::share::portable(&d)
                        .iter()
                        .map(|p| format!("{} {}", p.at, p.message))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(got, want, "{file}: {found:?} {problems:?}");
            ran += 1;
        }
        assert_eq!(ran, recipes + cards + pages, "every one of cases.json ran");
        assert!(
            recipes >= 8 && cards >= 8 && pages >= 20,
            "{recipes} recipes, {cards} cards, {pages} pages"
        );
    }

    #[test]
    fn a_refusal_of_a_card_stands_on_its_line() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/share-cases");
        let text = std::fs::read_to_string(dir.join("card-reserved.card.html")).unwrap();
        let found = check_card_file(&text);
        let line = text.lines().nth(found[0].line as usize - 1).unwrap();
        assert!(line.contains("\"name\""), "{line}: {found:?}");
        assert_eq!(found[0].at.as_deref(), Some("/name"));
        // The card the app hands out to begin with could be shared as it is.
        let starter = include_str!("../../../../ui/src/pages/settings/starter.card.html");
        assert_eq!(check_card_file(starter), []);
        assert_eq!(rules::marks(starter), []);
        // What a picture inside the file is written as is no token.
        let picture = "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB\">";
        assert!(rules::marks(picture).is_empty(), "{:?}", rules::marks(picture));
        assert!(!rules::marks("iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB").is_empty());
    }

    #[test]
    fn a_refusal_of_a_recipe_stands_on_its_line() {
        let file = json_file(r#"{"format":1,"type":"recipe","id":"r","name":"R","blanks":[{"id":"l","title":"L","type":"part","capability":"onoff"}],"rule":{"format":1,"type":"rule","id":"r","name":"R","labels":["x"],"when":[{"id":"d","kind":"sun","event":"sunset"}],"then":[{"id":"on","do":"command","target":{"blank":"l"},"capability":"onoff","command":"turn_on"}]}}"#).unwrap();
        let found = check_recipe_file(&file);
        let labels = found.iter().find(|p| p.code == "labels").unwrap();
        let line = file.lines().nth(labels.line as usize - 1).unwrap();
        assert!(line.trim_start().starts_with("\"labels\""), "{line}");
        assert_eq!((labels.column, labels.length), (5, 8));
        // A refusal of an id covers the id, not the quotes around it.
        let file = json_file(r#"{"format":1,"type":"recipe","id":"r","name":"R","blanks":[],"rule":{"format":1,"type":"rule","id":"r","name":"R","when":[{"id":"d","kind":"sun","event":"sunset"}],"then":[{"id":"on","do":"command","target":{"device":"d_kitchen1"},"part":"main","capability":"onoff","command":"turn_on"}]}}"#).unwrap();
        let found = check_recipe_file(&file);
        let device = found.iter().find(|p| p.code == "names_device").unwrap();
        let line = file.lines().nth(device.line as usize - 1).unwrap();
        let start = line.chars().take(device.column as usize - 1).count();
        let covered: String = line.chars().skip(start).take(device.length as usize).collect();
        assert_eq!(covered, "d_kitchen1", "{line}");
    }

    #[test]
    fn the_form_s_address_is_encoded_and_cut_to_its_limit() {
        let (address, carries) = form_address("Porch light", "porch.json", "{\n  \"a\": 1\n}\n"); // text-spaces: meant
        assert!(carries);
        assert_eq!(
            address,
            "https://github.com/homesm/homesm-marketplace/issues/new?template=share.yml&title=Porch%20light&file=porch.json&text=%7B%0A%20%20%22a%22%3A%201%0A%7D%0A"
        );
        let (address, carries) = form_address("Porch light", "porch.json", &"x".repeat(6000));
        assert!(!carries);
        assert!(!address.contains("text="));
    }

    /// Percent-decoded, as a browser reads a part of the query.
    fn decoded(part: &str) -> String {
        let bytes = part.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                out.push(u8::from_str_radix(&part[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_hostile_name_or_text_stays_inside_its_part_of_the_address() {
        let title = "Lamp&template=other.yml#top ü";
        let file = "../ ?#%&=\r\n.json";
        let text = "a&text=b#c\n%2F ü\u{0}";
        let (address, carries) = form_address(title, file, text);
        assert!(carries);
        let start = format!("{MARKETPLACE_REPOSITORY}/issues/new?");
        assert!(address.starts_with(&start), "{address}");
        let query = &address[start.len()..];
        // The host and the path stay; the query has exactly its four parts.
        assert!(!query.contains(['?', '#', '/', ' ', '\n', '\r']), "{query}");
        let parts: Vec<(&str, String)> = query
            .split('&')
            .map(|p| p.split_once('=').unwrap())
            .map(|(k, v)| (k, decoded(v)))
            .collect();
        assert_eq!(
            parts,
            [
                ("template", "share.yml".to_owned()),
                ("title", title.to_owned()),
                ("file", file.to_owned()),
                ("text", text.to_owned()),
            ]
        );
    }

    #[test]
    fn the_address_carries_the_text_up_to_its_limit_and_not_past_it() {
        let (base, _) = form_address("Porch", "porch.json", &"x".repeat(ADDRESS_MAX_CHARS));
        // What the text may take: the limit less the address without it and "&text=".
        let room = ADDRESS_MAX_CHARS - base.len() - "&text=".len();
        let (at_limit, carries) = form_address("Porch", "porch.json", &"x".repeat(room));
        assert_eq!((at_limit.len(), carries), (ADDRESS_MAX_CHARS, true));
        let (over, carries) = form_address("Porch", "porch.json", &"x".repeat(room + 1));
        assert!(!carries);
        assert_eq!(over, base);
        // A character that is encoded counts as the three it is written as.
        let (_, carries) = form_address("Porch", "porch.json", &" ".repeat(room / 3 + 1));
        assert!(!carries);
    }

    #[test]
    fn the_id_line_of_a_description_is_found() {
        let text = "format: 1\nid: acme.plug  # mine\nmaker: Acme\n";
        let p = id_place(text, &Lines::new(text), "installed_item_id");
        assert_eq!((p.line, p.column, p.length), (2, 5, 9));
    }
}
