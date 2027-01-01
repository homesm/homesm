//! A description checked for sharing (docs/contracts/marketplace.md, "Sharing
//! from the app"): what the marketplace's check would refuse in a
//! contributor's description, each as a code with its place in the file.
//!
//! It is the module's own check of a description, then its guard in the
//! strict mode ([`crate::guard::strict`]), then the rules for the texts a
//! community item shows. The core asks for it through the `describe`
//! conversation; it is a library function, so that another part of the
//! program can call it.

use std::collections::BTreeMap;

use homesm_lists::share::{self, Lines, Place, code};
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_saphyr::Spanned;

use crate::{desc, guard, written};

/// A YAML document with the place of every node: what a JSON pointer names
/// in the file.
#[derive(Debug)]
enum Node {
    Map(Vec<(Spanned<Key>, Spanned<Node>)>),
    Seq(Vec<Spanned<Node>>),
    Text(String),
    Null,
    Other,
}

/// A mapping's key, whatever scalar it is written as.
#[derive(Debug)]
struct Key(String);

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Key;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a key")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Key, E> {
                Ok(Key(v.to_owned()))
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Key, E> {
                Ok(Key(v.to_string()))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Key, E> {
                Ok(Key(v.to_string()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Key, E> {
                Ok(Key(v.to_string()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Key, E> {
                Ok(Key(v.to_string()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Key, E> {
                Ok(Key("null".into()))
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Node, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Node;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a YAML node")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<Spanned<Key>, Spanned<Node>>()? {
                    entries.push(entry);
                }
                Ok(Node::Map(entries))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<Spanned<Node>>()? {
                    items.push(item);
                }
                Ok(Node::Seq(items))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Node, E> {
                Ok(Node::Text(v.to_owned()))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Node, E> {
                Ok(Node::Other)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Node, E> {
                Ok(Node::Other)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Node, E> {
                Ok(Node::Other)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Node, E> {
                Ok(Node::Other)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Node, E> {
                Ok(Node::Null)
            }
            fn visit_none<E: de::Error>(self) -> Result<Node, E> {
                Ok(Node::Null)
            }
        }
        d.deserialize_any(V)
    }
}

/// Where each node of a description's file stands, by its JSON pointer: the
/// bytes of a text's value, or of the key that names anything else.
struct Located {
    at: BTreeMap<String, (usize, usize)>,
    /// Every text of the document with its pointer, in the order of the file.
    strings: Vec<(String, String)>,
}

fn bytes_of(location: &serde_saphyr::Location) -> Option<(usize, usize)> {
    let span = location.span();
    let start = usize::try_from(span.byte_offset()?).ok()?;
    let len = usize::try_from(span.byte_len()?).ok()?;
    (location.line() > 0).then_some((start, len))
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

impl Located {
    fn read(text: &str) -> Result<Located, Option<(usize, usize)>> {
        let root: Spanned<Node> =
            serde_saphyr::from_str(text).map_err(|e| e.location().and_then(|l| bytes_of(&l)))?;
        let mut located = Located {
            at: BTreeMap::new(),
            strings: Vec::new(),
        };
        located.walk(&root, String::new(), None);
        Ok(located)
    }

    fn walk(&mut self, node: &Spanned<Node>, at: String, key: Option<(usize, usize)>) {
        match &node.value {
            Node::Text(text) => {
                if let Some(place) = bytes_of(&node.referenced).or(key) {
                    self.at.insert(at.clone(), place);
                }
                self.strings.push((at, text.clone()));
            }
            Node::Map(entries) => {
                if let Some(place) = key.or_else(|| bytes_of(&node.referenced).map(|(s, _)| (s, 0))) {
                    self.at.insert(at.clone(), place);
                }
                for (k, v) in entries {
                    let child = format!("{at}/{}", escaped(&k.value.0));
                    self.walk(v, child, bytes_of(&k.referenced));
                }
            }
            Node::Seq(items) => {
                if let Some(place) = key.or_else(|| bytes_of(&node.referenced).map(|(s, _)| (s, 0))) {
                    self.at.insert(at.clone(), place);
                }
                for (i, v) in items.iter().enumerate() {
                    self.walk(v, format!("{at}/{i}"), None);
                }
            }
            Node::Null | Node::Other => {
                if let Some(place) = bytes_of(&node.referenced).or(key) {
                    self.at.insert(at, place);
                }
            }
        }
    }

    /// The place of a pointer, or of the nearest node above it that is in
    /// the file.
    fn place(&self, lines: &Lines<'_>, code: &str, at: &str) -> Place {
        let mut probe = at;
        loop {
            if let Some((start, len)) = self.at.get(probe) {
                return lines.place(code, *start, *len, Some(at.to_owned()));
            }
            match probe.rfind('/') {
                Some(i) if i > 0 => probe = &probe[..i],
                _ => return Place::unknown(code, Some(at.to_owned())),
            }
        }
    }
}

/// The module's YAML reader in its strict mode, as a second guard after the
/// rule of how a value is written ([`crate::written`]): a value the rule
/// took that the reader still does not read into a description is `schema`
/// at the place where the reader stopped.
pub(crate) fn strict_read(text: &str) -> Result<(), (String, Option<(usize, usize)>)> {
    let options = serde_saphyr::options! {
        no_schema: true,
        strict_booleans: true,
        reject_unsupported_tags: true,
    };
    serde_saphyr::from_str_with_options::<desc::Description>(text, options)
        .map(|_| ())
        .map_err(|e| (e.to_string(), e.location().and_then(|l| bytes_of(&l))))
}

/// A problem of the module's own check, `place: what`, as a JSON pointer.
fn pointer_of(problem: &str) -> Option<String> {
    let (at, _) = problem.split_once(": ")?;
    let ok = !at.is_empty()
        && at
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'.' | b'-'));
    ok.then(|| format!("/{at}"))
}

/// Checks a description's file for sharing. Answers what the marketplace's
/// check would refuse, each a code with its place, in the order of the file;
/// empty when nothing is refused.
pub fn check(text: &str) -> Vec<Place> {
    let lines = Lines::new(text);
    if text.len() > share::FILE_MAX_BYTES {
        return vec![Place::unknown(code::TOO_LARGE, None)];
    }
    // How each value is written, before the reader's own rules.
    let refused = written::refused(text);
    if !refused.is_empty() {
        return refused.into_iter().map(|r| r.place).collect();
    }
    let located = match Located::read(text) {
        Ok(located) => located,
        Err(place) => {
            return vec![match place {
                Some((start, _)) => lines.place(code::SCHEMA, start, 0, None),
                None => Place::unknown(code::SCHEMA, None),
            }];
        }
    };
    let place = |code: &str, at: &str| located.place(&lines, code, at);
    // A file that does not read as a description at all: at the place the
    // reader stopped.
    if let Err(e) = serde_saphyr::from_str::<desc::Description>(text) {
        return vec![match e.location().and_then(|l| bytes_of(&l)) {
            Some((start, _)) => lines.place(code::SCHEMA, start, 0, None),
            None => Place::unknown(code::SCHEMA, None),
        }];
    }
    if let Err((_, place)) = strict_read(text) {
        return vec![match place {
            Some((start, _)) => lines.place(code::SCHEMA, start, 0, None),
            None => Place::unknown(code::SCHEMA, None),
        }];
    }
    // The rule and the strict reader ran above, once: the module's reading
    // does not run them again.
    let model = match desc::parse_quotes_read(text, "sharing") {
        Ok(Some(model)) => model,
        Ok(None) => return vec![place(code::PROTOCOL_NOT_OPEN, "/protocol")],
        Err(problems) => {
            let mut out: Vec<Place> = problems
                .iter()
                .map(|p| {
                    // A topic with a wildcard has a code of its own, as in
                    // the marketplace's check.
                    let what = if p.ends_with("a topic without wildcards") {
                        code::TOPIC_WILDCARD
                    } else if p
                        .starts_with("connection/http/key: holds exactly one setting of the password type")
                    {
                        // A key that holds no such setting is written out.
                        code::SECRET_WRITTEN_OUT
                    } else {
                        code::SCHEMA
                    };
                    match pointer_of(p) {
                        Some(at)
                            if located.at.contains_key(
                                at.splitn(3, '/').take(2).collect::<Vec<_>>().join("/").as_str(),
                            ) =>
                        {
                            place(what, &at)
                        }
                        _ => Place::unknown(what, None),
                    }
                })
                .collect();
            out.sort();
            out.dedup();
            return out;
        }
    };
    let d = &model.desc;
    let mut out: Vec<Place> = guard::strict(d, &located.strings)
        .iter()
        .map(|(code, at)| place(code, at))
        .collect();

    // The texts a home shows of it with no label beside them.
    for (field, value) in [
        ("maker", Some(&d.maker)),
        ("model", Some(&d.model)),
        ("title", d.title.as_ref()),
    ] {
        let Some(value) = value else { continue };
        let at = format!("/{field}");
        if share::reserved_word(value) {
            out.push(place(code::RESERVED_WORD, &at));
        }
        if share::lookalike(value) {
            out.push(place(code::LOOKALIKE, &at));
        }
    }
    if d.notes.as_deref().is_some_and(share::lookalike) {
        out.push(place(code::LOOKALIKE, "/notes"));
    }
    for (name, setting) in &d.settings {
        let chars = |s: &str| s.chars().count();
        let title = format!("/settings/{name}/title");
        if chars(&setting.title) > share::SETTING_TITLE_MAX_CHARS {
            out.push(place(code::SETTING_TITLE_TOO_LONG, &title));
        }
        if share::lookalike(&setting.title) {
            out.push(place(code::LOOKALIKE, &title));
        }
        if let Some(explanation) = &setting.description {
            let at = format!("/settings/{name}/description");
            if chars(explanation) > share::SETTING_EXPLANATION_MAX_CHARS {
                out.push(place(code::SETTING_EXPLANATION_TOO_LONG, &at));
            }
            if share::lookalike(explanation) {
                out.push(place(code::LOOKALIKE, &at));
            }
        }
    }
    if desc::built_in_text(&d.id).is_some() {
        out.push(place(code::BUILT_IN_ID, "/id"));
    }
    if share::item_name(&d.id).is_none() {
        out.push(place(code::ID_SHAPE, "/id"));
    }
    let (name, at) = match &d.title {
        Some(title) => (title.clone(), "/title"),
        None => (format!("{} {}", d.maker, d.model), "/maker"),
    };
    if name.chars().count() > share::NAME_MAX_CHARS {
        out.push(place(code::NAME_TOO_LONG, at));
    }
    out.sort();
    out.dedup();
    out
}

/// The item's name made from a description's file: its title, else its
/// maker and model.
pub fn item_name(text: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        maker: String,
        #[serde(default)]
        model: String,
    }
    let head: Head = serde_saphyr::from_str(text).ok()?;
    Some(
        head.title
            .unwrap_or_else(|| format!("{} {}", head.maker, head.model)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every form of the rule at the model's place, through the whole check:
    /// what the rule refuses is `schema` at the model, what it takes is read.
    #[test]
    fn every_form_at_the_model_is_refused_or_taken_by_the_rule() {
        let base = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../contracts/share-cases/quoted-model.device.yaml"),
        )
        .unwrap();
        let at = |v: &str| {
            check(&base.replace("model: \"1000\"", &format!("model: {v}")))
                .into_iter()
                .map(|p| (p.code, p.line, p.at))
                .collect::<Vec<_>>()
        };
        let model = vec![("schema".to_owned(), 5, Some("/model".to_owned()))];
        for v in [
            "1_000",
            "0b101",
            "0x1_F",
            "+12",
            "0x1F",
            "0o17",
            "017",
            "1e3",
            "1.5",
            ".5",
            "~",
            "null",
            "true",
            ".inf",
            ".nan",
            "12:30",
            "1.2.3",
            "2021-03-04",
            "Yes",
            "ON",
            "-x",
            "!mine Plug",
            "",
        ] {
            assert_eq!(at(v), model, "{v}");
        }
        for v in ["Plug 1_000", "\"1_000\"", "'3EM'", "/path?x=1", "Plug One"] {
            assert_eq!(at(v), vec![], "{v}");
        }
    }

    /// Each case: its file, its text, its codes, and whether it is an
    /// Official item's.
    fn cases() -> Vec<(String, String, Vec<String>, bool)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/share-cases");
        let list: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
        list["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let file = c["file"].as_str().unwrap().to_owned();
                let text = std::fs::read_to_string(dir.join(&file)).unwrap();
                let codes = c["codes"]
                    .as_array()
                    .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
                    .unwrap_or_default();
                let official = c["label"] == "official";
                (file, text, codes, official)
            })
            .collect()
    }

    /// An Official item's description as a home takes it from the
    /// marketplace: read as every description is, then held to the
    /// marketplace's rules ([`desc::parse_guarded`]). Its refusals as the
    /// marketplace's check gives them, each problem by its code
    /// ([`guard::refusal_code`]): a description the module does not read is
    /// `schema`, a host put together `address_put_together`, a host written
    /// out it does not reach `host_written_out`.
    fn official_codes(text: &str) -> Vec<String> {
        let problems = match desc::parse_guarded(text, "case") {
            Err(problems) => problems,
            Ok(None) => return vec!["protocol_not_open".into()],
            Ok(Some(_)) => return Vec::new(),
        };
        let mut codes: Vec<String> = problems
            .iter()
            .map(|p| guard::refusal_code(p).to_owned())
            .collect();
        codes.sort();
        codes.dedup();
        codes
    }

    #[test]
    fn every_shared_case_has_its_verdict() {
        let all = cases();
        // Every case is a description, a recipe, a card or a page; all but the descriptions are the core's to run.
        let descriptions = all.iter().filter(|(f, ..)| f.ends_with(".device.yaml")).count();
        let others = all
            .iter()
            .filter(|(f, ..)| f.ends_with(".json") || f.ends_with(".card.html"))
            .count();
        assert_eq!(descriptions + others, all.len(), "a case of no kind");
        let mut ran = 0;
        let mut official = 0;
        for (file, text, codes, is_official) in all.into_iter().filter(|(f, ..)| f.ends_with(".device.yaml"))
        {
            if is_official {
                assert_eq!(official_codes(&text), codes, "{file}");
                official += 1;
            } else {
                let found = check(&text);
                let mut got: Vec<String> = found.iter().map(|p| p.code.clone()).collect();
                got.sort();
                got.dedup();
                assert_eq!(got, codes, "{file}: {found:?}");
            }
            ran += 1;
        }
        assert_eq!(ran, descriptions, "every description of cases.json ran");
        assert!(ran >= 10, "{ran} cases");
        assert!(official >= 5, "{official} Official cases");
        // Every file of the folder is a case, so that none is left out of cases.json.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/share-cases");
        let files = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name() != "cases.json")
            .count();
        assert_eq!(
            files,
            descriptions + others,
            "files of the folder not in cases.json"
        );
    }

    #[test]
    fn every_example_is_written_by_the_rule() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/examples/device-descriptions");
        let mut seen = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap();
            let found = written::refused(&text);
            assert!(found.is_empty(), "{:?}: {found:?}", e.file_name());
            assert!(strict_read(&text).is_ok(), "{:?}", e.file_name());
            seen += 1;
        }
        assert!(seen >= 4);
    }

    #[test]
    fn a_refusal_stands_where_it_is_in_the_file() {
        let text = "format: 1\nid: acme.cloud\nmaker: Acme\nmodel: Cloud\nprotocol: http\nkind: plug\nsettings:\n  host: {type: string, title: Address}\nconnection:\n  http: {base: \"http://api.example.com\"}\nparts:\n  - id: main\n    capabilities:\n      - capability: onoff\n        values:\n          \"on\": {http: {poll: state, pointer: /on}}\npolls:\n  - {id: state, every: PT30S, http: {method: GET, path: /status}}\n"; // text-spaces: meant
        let found = check(text);
        let host = found
            .iter()
            .find(|p| p.code == "host_written_out")
            .unwrap_or_else(|| panic!("{found:?}"));
        assert_eq!(
            (host.line, host.at.as_deref()),
            (10, Some("/connection/http/base"))
        );
        // The value's place: after `base: `, quotes and all.
        assert_eq!(host.column, 16);
        assert_eq!(host.length, 24);
        // A model written as a plain number: `schema` at the model's line.
        let number = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../contracts/share-cases/number-model.device.yaml"),
        )
        .unwrap();
        let found = check(&number);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].code.as_str(), found[0].line),
            ("schema", 5),
            "{found:?}"
        );
        // Text that is not YAML: one refusal, at its line.
        let broken = check("format: 1\nid: [\n");
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].code, "schema");
    }
}
