//! A message's body (docs/contracts/api.md, "Chat kept in HomeSM", "A
//! message"): a list of typed parts, checked
//! at the door before anything is stored. Sizes are checked before a request
//! is parsed ([`Door`]); a person writes only the kinds `text`, `person`,
//! `group`, `everyone`, `home`, `link` and `ref`; a mention names an id that
//! exists and that the writer may name, and who it alerts is worked out
//! once, when the message is stored ([`alerted`]); a `ref` names a thing of
//! the home its writer sees ([`super::things`]). The words a part shows
//! where it cannot be drawn (`alt`) are worked out for each reader
//! ([`for_reader`]), never stored as a client wrote them.

use std::collections::BTreeSet;

use axum::extract::{FromRequest, Request};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json, json};

use crate::api::ApiError;
use crate::model::Model;

use super::may::{self, Act, Asker, View};
use super::roster::Roster;
use super::store::{self, Loaded};
use super::things::{self, Thing};

/// The characters of a message's words.
pub const MAX_CHARS: usize = 4_000;
/// The parts of a message.
pub const MAX_PARTS: usize = 50;
/// A message's parts as stored, in bytes.
pub const MAX_STORED: usize = 16 * 1024;
/// The mentions of a message.
pub const MAX_MENTIONS: usize = 20;
/// Above this many people, only who runs a conversation (and the home)
/// mentions `everyone`.
pub const EVERYONE_UP_TO: usize = 20;
/// The first line of a message as a reply, a pin and the overview show it.
pub const LINE: usize = 100;
/// A request of a message, in bytes, read before it is parsed: a body of
/// 16 KiB as stored, written with every character escaped, fits.
pub const MAX_REQUEST: usize = 64 * 1024;
/// An address of a link.
pub const MAX_URL: usize = 4_000;

/// A JSON body read whole only up to [`MAX_REQUEST`]: a larger one is a
/// message beyond its sizes, refused before it is parsed. One that stopped
/// arriving ([`crate::serving::BODY_IDLE`] without a part, as the core's
/// listeners and the relay give it up) is `408 body_stopped`, as every body
/// of the API is ([`ApiError::body`]). One that is not JSON (another
/// `Content-Type`, or text that is not JSON) is `400 bad_request`, and JSON
/// of another shape `422 invalid`, as the API's `Body` refuses them.
pub struct Door<T>(pub T);

/// Whether a request says its body is JSON as the API's `Body` takes it:
/// `application/json`, or a type of `application` whose suffix is `+json`,
/// with or without parameters.
fn json_type(h: &axum::http::HeaderMap) -> bool {
    h.get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let t = v
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            t == "application/json" || (t.starts_with("application/") && t.ends_with("+json"))
        })
}

impl<T, S> FromRequest<S> for Door<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;
    async fn from_request(req: Request, _: &S) -> Result<Self, Self::Rejection> {
        if !json_type(req.headers()) {
            return Err(ApiError::bad_request("a JSON body, of the type application/json"));
        }
        let bytes = axum::body::to_bytes(req.into_body(), MAX_REQUEST)
            .await
            .map_err(|e| match crate::serving::stopped(&e) {
                Some(_) => ApiError::body(&e, ""),
                None => ApiError::invalid("/parts", "a message of at most 16 KiB as stored"),
            })?;
        serde_json::from_slice(&bytes)
            .map(Door)
            .map_err(|e| match e.classify() {
                serde_json::error::Category::Data => ApiError::invalid("", e.to_string()),
                _ => ApiError::bad_request(format!("not JSON: {e}")),
            })
    }
}

/// A part as a client sends it; its `alt` is never taken.
#[derive(Debug, Deserialize)]
pub struct PartIn {
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    person: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    part: Option<String>,
    #[serde(default)]
    calendar: Option<String>,
    #[serde(default)]
    occurrence: Option<String>,
}

/// What a message's mentions name, before who they alert is worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mentions {
    pub people: BTreeSet<String>,
    pub groups: BTreeSet<String>,
    pub everyone: bool,
    pub home: bool,
}

impl Mentions {
    fn count(&self) -> usize {
        self.people.len() + self.groups.len() + usize::from(self.everyone) + usize::from(self.home)
    }
}

/// A body checked at the door: its parts as stored, and what they mention.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// The parts as stored: each its kind and what it holds, no `alt`.
    pub parts: Json,
    pub mentions: Mentions,
    /// The things of the home it links.
    pub things: BTreeSet<Thing>,
    /// Whether it says something (more than spaces, a link of either kind
    /// or a mention): a body that does not needs a picture.
    pub words: bool,
}

fn person_id_ok(s: &str) -> bool {
    id_ok(s, "u_", 62)
}

fn group_id_ok(s: &str) -> bool {
    id_ok(s, "g_", 62)
}

fn id_ok(s: &str, prefix: &str, max: usize) -> bool {
    s.strip_prefix(prefix).is_some_and(|r| {
        (1..=max).contains(&r.len())
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// An address a link may hold: `http` or `https`, nothing that is not
/// printed.
fn url_ok(u: &str) -> bool {
    u.strip_prefix("http://")
        .or_else(|| u.strip_prefix("https://"))
        .is_some_and(|rest| !rest.is_empty())
        && u.chars().count() <= MAX_URL
        && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Checks a body as a person sends it: 1 to 4,000 characters of words (a
/// mention counts as words), or none with a picture or a thing of the
/// home's linked; at most 50 parts, 16 KiB as stored, 20 mentions and
/// [`things::MAX`] such links; only the kinds a person writes.
pub fn check(parts: &[PartIn], picture: bool) -> Result<Checked, ApiError> {
    if parts.len() > MAX_PARTS {
        return Err(ApiError::invalid("/parts", format!("at most {MAX_PARTS} parts")));
    }
    let mut out = Vec::with_capacity(parts.len());
    let mut m = Mentions::default();
    let mut linked = BTreeSet::new();
    let mut links = 0usize;
    let mut chars = 0usize;
    let mut words = false;
    for (i, p) in parts.iter().enumerate() {
        let at = |f: &str| format!("/parts/{i}{f}");
        let v = match p.kind.as_str() {
            "text" => {
                let t = p
                    .text
                    .as_deref()
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| ApiError::invalid(at("/text"), "words"))?;
                chars += t.chars().count();
                words |= !t.trim().is_empty();
                json!({ "kind": "text", "text": t })
            }
            "link" => {
                let u = p
                    .url
                    .as_deref()
                    .filter(|u| url_ok(u))
                    .ok_or_else(|| ApiError::invalid(at("/url"), "an http or https address"))?;
                chars += u.chars().count();
                words = true;
                json!({ "kind": "link", "url": u })
            }
            "person" => {
                let id = p
                    .person
                    .as_deref()
                    .filter(|x| person_id_ok(x))
                    .ok_or_else(|| ApiError::invalid(at("/person"), "a person's id"))?;
                m.people.insert(id.to_owned());
                words = true;
                json!({ "kind": "person", "person": id })
            }
            "group" => {
                let id = p
                    .group
                    .as_deref()
                    .filter(|x| group_id_ok(x))
                    .ok_or_else(|| ApiError::invalid(at("/group"), "a group's id"))?;
                m.groups.insert(id.to_owned());
                words = true;
                json!({ "kind": "group", "group": id })
            }
            "everyone" => {
                m.everyone = true;
                words = true;
                json!({ "kind": "everyone" })
            }
            "home" => {
                m.home = true;
                words = true;
                json!({ "kind": "home" })
            }
            things::REF => {
                let t = Thing::read(things::Ids {
                    to: p.to.as_deref(),
                    id: p.id.as_deref(),
                    part: p.part.as_deref(),
                    calendar: p.calendar.as_deref(),
                    occurrence: p.occurrence.as_deref(),
                })
                .map_err(|(field, what)| ApiError::invalid(at(field), what))?;
                links += 1;
                words = true;
                let v = t.part();
                linked.insert(t);
                v
            }
            _ => {
                return Err(ApiError::invalid(
                    at("/kind"),
                    "a person writes text, person, group, everyone, home, link and ref",
                ));
            }
        };
        out.push(v);
    }
    if chars > MAX_CHARS {
        return Err(ApiError::invalid(
            "/parts",
            format!("at most {MAX_CHARS} characters"),
        ));
    }
    if !words && !picture {
        return Err(ApiError::invalid("/parts", "1 to 4,000 characters, or a picture"));
    }
    if m.count() > MAX_MENTIONS {
        return Err(ApiError::invalid(
            "/parts",
            format!("at most {MAX_MENTIONS} mentions"),
        ));
    }
    if links > things::MAX {
        return Err(ApiError::invalid(
            "/parts",
            format!("at most {} links to the home's own things", things::MAX),
        ));
    }
    let parts = Json::Array(out);
    if parts.to_string().len() > MAX_STORED {
        return Err(ApiError::invalid("/parts", "at most 16 KiB as stored"));
    }
    Ok(Checked {
        parts,
        mentions: m,
        things: linked,
        words,
    })
}

/// Who a message's mentions alert, worked out once against the
/// conversation: a person who is in it, a group's people who are in it,
/// everyone in it; never the writer, nor at a wall panel the person chosen
/// under "Who is writing?" (`via.as`), whom the message shows as its writer.
/// A mention names only ids the writer may name: someone in it
/// or someone they may talk with, a group they may see, the home where it
/// is a member. `everyone` above [`EVERYONE_UP_TO`] people only by who runs
/// it (the one function).
pub fn alerted(
    a: &Asker,
    v: &View,
    l: &Loaded,
    r: &Roster,
    m: &Mentions,
    via: Option<&Json>,
) -> Result<BTreeSet<String>, ApiError> {
    let mut out = BTreeSet::new();
    for p in &m.people {
        if !l.is_in(p) && !(r.has(p) && r.may_talk(&a.person, p)) {
            return Err(ApiError::invalid(
                "/parts",
                format!("{p} is not someone you may name here"),
            ));
        }
        if l.is_in(p) {
            out.insert(p.clone());
        }
    }
    for g in &m.groups {
        let Some(people) = r.groups.get(g).filter(|_| may::sees(r, &a.person, g)) else {
            return Err(ApiError::invalid(
                "/parts",
                format!("{g} is not a group you may name"),
            ));
        };
        out.extend(people.iter().filter(|p| l.is_in(p)).cloned());
    }
    if m.home && !l.has(store::HOME, store::HOME) {
        return Err(ApiError::invalid(
            "/parts",
            "the home is not in this conversation",
        ));
    }
    if m.everyone {
        let people = l.people().count();
        may::may(a, &Act::Everyone { people }, Some(v))?;
        out.extend(l.people().map(|x| x.id.clone()));
    }
    out.remove(&a.person);
    if let Some(chosen) = via.and_then(|x| x.get("as")).and_then(Json::as_str) {
        out.remove(chosen);
    }
    Ok(out)
}

/// A group's name as a reader who may see it reads it: a ready-made group
/// nobody renamed by its preset in their language ([`super::words`]).
fn group_name(m: &Model, reader: &str, g: &str) -> String {
    super::words::group_name(m, reader, g).unwrap_or_else(|| g.to_owned())
}

/// One part's `alt` for a reader in a home, in their language
/// ([`super::words`]), and whether the reader may see its group or the thing
/// it links.
fn alt(m: &Model, r: &Roster, home: &str, reader: &str, p: &Json) -> (String, bool) {
    let s = |k: &str| p.get(k).and_then(Json::as_str).unwrap_or_default();
    let w = || super::words::of(m, reader);
    match s("kind") {
        "text" => (s("text").to_owned(), true),
        "link" => (s("url").to_owned(), true),
        "person" => (
            format!(
                "@{}",
                m.people
                    .get(s("person"))
                    .map_or_else(|| w().someone.to_owned(), |x| x.name.clone())
            ),
            true,
        ),
        "group" => {
            let g = s("group");
            if may::sees(r, reader, g) {
                (format!("@{}", group_name(m, reader, g)), true)
            } else {
                (w().a_group.to_owned(), false)
            }
        }
        "everyone" => (format!("@{}", w().everyone), true),
        "home" => (format!("@{}", w().home), true),
        "value" => (
            p.get("value")
                .map(|v| super::words::value(&m.locale_of(reader), v, m.tz_of(home)))
                .unwrap_or_default(),
            true,
        ),
        things::REF => match Thing::of(p).and_then(|t| things::seen(m, home, reader, &t)) {
            Some(n) if !n.name.is_empty() => (n.name, true),
            n => (things::unnamed(&w(), p).to_owned(), n.is_some()),
        },
        // A kind this version does not write: the words the core made.
        _ => (s("alt").to_owned(), true),
    }
}

/// What of the stored parts' `alt`s ([`alt`]) depends on their reader: into
/// `words`, whether any is said the reader's way: one of chat's own words
/// (everyone, the home, a group, someone unknown, a thing they do not see),
/// or a value; into `sees`, for each group and each thing of the home they
/// name, in order, whether the reader sees it.
pub fn lens(
    m: &Model,
    r: &Roster,
    home: &str,
    reader: &str,
    parts: &Json,
    words: &mut bool,
    sees: &mut Vec<bool>,
) {
    for p in parts.as_array().map(Vec::as_slice).unwrap_or_default() {
        let s = |k: &str| p.get(k).and_then(Json::as_str).unwrap_or_default();
        match s("kind") {
            "person" => *words |= !m.people.contains_key(s("person")),
            "group" => {
                *words = true;
                sees.push(may::sees(r, reader, s("group")));
            }
            things::REF => {
                let seen = Thing::of(p).and_then(|t| things::seen(m, home, reader, &t));
                *words |= seen.as_ref().is_none_or(|n| n.name.is_empty());
                sees.push(seen.is_some());
            }
            "everyone" | "home" | "value" => *words = true,
            // Text, a link, the core's words of a kind this version does
            // not write.
            _ => {}
        }
    }
}

/// The stored parts as a reader in a home gets them (`ChatPart`): each with
/// its `alt` for them; a group they may not see as "a group", and a thing
/// of the home they may not see as "a list", each without its id; an event
/// they see with its times.
pub fn for_reader(m: &Model, r: &Roster, home: &str, reader: &str, parts: &Json) -> Json {
    let list = parts.as_array().map(Vec::as_slice).unwrap_or_default();
    Json::Array(
        list.iter()
            .map(|p| {
                let mut o: Map<String, Json> = p.as_object().cloned().unwrap_or_default();
                if let Some(n) = Thing::of(p).and_then(|t| things::seen(m, home, reader, &t)) {
                    o.extend(n.more.into_iter().map(|(k, v)| (k.to_owned(), v)));
                }
                let (a, sees) = alt(m, r, home, reader, p);
                if !sees {
                    o.remove("group");
                    for k in things::IDS {
                        o.remove(k);
                    }
                }
                o.insert("alt".to_owned(), json!(a));
                Json::Object(o)
            })
            .collect(),
    )
}

/// A message's words for a reader: its parts' `alt`s, one after another,
/// and below them each thing of the home it links on a line of its own, as
/// the page draws it.
pub fn words(m: &Model, r: &Roster, home: &str, reader: &str, parts: &Json) -> String {
    let list = parts.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut out: String = list
        .iter()
        .filter(|p| !things::is_ref(p))
        .map(|p| alt(m, r, home, reader, p).0)
        .collect();
    for p in list.iter().filter(|p| things::is_ref(p)) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&alt(m, r, home, reader, p).0);
    }
    out
}

/// The first line of a message for a reader, cut to [`LINE`] characters.
pub fn first_line(m: &Model, r: &Roster, home: &str, reader: &str, parts: &Json) -> String {
    let w = words(m, r, home, reader, parts);
    w.trim_start()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(LINE)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(v: Json) -> Vec<PartIn> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_kinds_a_person_writes_and_nothing_else() {
        let c = check(
            &parts(json!([
                { "kind": "home", "alt": "@Something else" },
                { "kind": "text", "text": " good night", "alt": "<b>no</b>" },
                { "kind": "person", "person": "u_bob" },
                { "kind": "group", "group": "g_guests" },
                { "kind": "everyone" },
                { "kind": "link", "url": "https://example.org/a?b=c" },
            ])),
            false,
        )
        .unwrap();
        assert_eq!(
            c.parts,
            json!([
                { "kind": "home" },
                { "kind": "text", "text": " good night" },
                { "kind": "person", "person": "u_bob" },
                { "kind": "group", "group": "g_guests" },
                { "kind": "everyone" },
                { "kind": "link", "url": "https://example.org/a?b=c" },
            ]),
            "no alt a client wrote is kept"
        );
        assert!(c.mentions.home && c.mentions.everyone);
        for (bad, field) in [
            (
                json!([{ "kind": "value", "value": { "number": 3 } }]),
                "/parts/0/kind",
            ),
            (json!([{ "kind": "ref" }]), "/parts/0/to"),
            (
                json!([{ "kind": "ref", "to": "secret", "id": "d_x" }]),
                "/parts/0/to",
            ),
            (json!([{ "kind": "ref", "to": "list" }]), "/parts/0/id"),
            (
                json!([{ "kind": "ref", "to": "list", "id": "p_hall" }]),
                "/parts/0/id",
            ),
            (json!([{ "kind": "bold", "text": "x" }]), "/parts/0/kind"),
            (json!([{ "kind": "text", "text": "" }]), "/parts/0/text"),
            (json!([{ "kind": "text" }]), "/parts/0/text"),
            (
                json!([{ "kind": "link", "url": "javascript:alert(1)" }]),
                "/parts/0/url",
            ),
            (json!([{ "kind": "link", "url": "https://a b" }]), "/parts/0/url"),
            (json!([{ "kind": "person", "person": "Bob" }]), "/parts/0/person"),
            (json!([{ "kind": "group", "group": "u_bob" }]), "/parts/0/group"),
            (json!([]), "/parts"),
            (json!([{ "kind": "text", "text": "   \n " }]), "/parts"),
        ] {
            let e = check(&parts(bad.clone()), false).unwrap_err();
            assert_eq!((e.code, e.field.as_deref()), ("invalid", Some(field)), "{bad}");
        }
        // A picture needs no words.
        assert_eq!(check(&[], true).unwrap().parts, json!([]));
    }

    #[test]
    fn a_link_to_a_thing_of_the_home_keeps_what_it_is_and_its_id_and_needs_no_words() {
        let link = |id: &str| json!({ "kind": "ref", "to": "list", "id": id, "alt": "Shopping", "name": "Shopping" });
        let c = check(&parts(json!([link("d_shopping")])), false).unwrap();
        assert_eq!(
            c.parts,
            json!([{ "kind": "ref", "to": "list", "id": "d_shopping" }]),
            "no name is kept"
        );
        assert_eq!(c.things, things::all_of(&c.parts));
        assert_eq!(c.things.len(), 1);
        let many = |n: usize| Json::Array((0..n).map(|i| link(&format!("d_l{i}"))).collect());
        assert!(check(&parts(many(things::MAX)), false).is_ok());
        let e = check(&parts(many(things::MAX + 1)), false).unwrap_err();
        assert_eq!((e.code, e.field.as_deref()), ("invalid", Some("/parts")));
    }

    #[test]
    fn the_sizes_of_a_message() {
        let text = |n: usize, c: char| json!([{ "kind": "text", "text": c.to_string().repeat(n) }]);
        assert!(check(&parts(text(MAX_CHARS, 'a')), false).is_ok());
        let e = check(&parts(text(MAX_CHARS + 1, 'a')), false).unwrap_err();
        assert_eq!(e.field.as_deref(), Some("/parts"));
        // 4,000 characters of four bytes each are within 16 KiB as stored...
        assert!(check(&parts(text(MAX_CHARS, '😀')), false).is_ok());
        // ...but not with what escaping adds.
        let e = check(&parts(text(MAX_CHARS, '\u{1}')), false).unwrap_err();
        assert_eq!((e.code, e.field.as_deref()), ("invalid", Some("/parts")));
        let many: Vec<Json> = (0..=MAX_PARTS)
            .map(|_| json!({ "kind": "text", "text": "a" }))
            .collect();
        assert_eq!(
            check(&parts(Json::Array(many)), false)
                .unwrap_err()
                .field
                .as_deref(),
            Some("/parts")
        );
        let mentions: Vec<Json> = (0..=MAX_MENTIONS)
            .map(|i| json!({ "kind": "person", "person": format!("u_p{i}") }))
            .collect();
        assert_eq!(
            check(&parts(Json::Array(mentions.clone())), false)
                .unwrap_err()
                .field
                .as_deref(),
            Some("/parts")
        );
        assert!(check(&parts(Json::Array(mentions[..MAX_MENTIONS].to_vec())), false).is_ok());
    }
}
