//! How a value is written (docs/contracts/device-descriptions.md, "How a
//! value is written"): one rule by a value's letters, which the module
//! applies to every description it reads and Share to every description it
//! checks, before the YAML reader's own rules. The marketplace's check and
//! the description editor apply the same rule, held to it by the shared
//! cases (contracts/share-cases/).
//!
//! The rule never asks how a reader reads a value. It reads the file's
//! events with the parser of the module's YAML reader (`granit-parser`,
//! which `serde-saphyr` is built on): each scalar's style, its tag and
//! anchor, each alias, and the bytes the scalar stands on, which are its
//! raw text.

use homesm_lists::share::{Lines, Place, code};
use serde_saphyr::granit_parser::{Event, Parser, ScalarStyle, Span};

/// What a value is, by how it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// In quotes, as a block, or a plain text the rule takes.
    Text,
    /// A number in plain decimal, or a whole number in hex.
    Number,
    /// `true` or `false`.
    Truth,
    /// Nothing at all: taken only where a payload or a body may be empty.
    Empty,
}

/// What is said of a value the rule refuses, the same on the three sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentence {
    /// A text that the rule does not take without quotes.
    Quotes,
    /// A number written otherwise than in plain decimal or in hex.
    PlainDigits,
    /// A tag, an anchor, an alias or a merge key.
    NoProperty,
    /// At a place that takes only a text: a number, a truth, or any value
    /// the rule refuses but for a tag, an anchor, an alias or a merge key.
    TextBelongs,
}

impl Sentence {
    /// The sentence after `{field}: `.
    pub fn text(self) -> &'static str {
        match self {
            Sentence::Quotes => {
                "write this value in quotes. A text that begins with a digit, +, -, . or ~, or is yes, no, on, \
                 off, true, false, y, n or null, needs quotes."
            }
            Sentence::PlainDigits => "write this number in plain digits, such as 8080 or -0.5.",
            Sentence::NoProperty => "a description holds no tag, anchor, alias or merge key.",
            Sentence::TextBelongs => "a text belongs here: put the value in quotes.",
        }
    }

    /// The sentence's name, as the shared cases and the API name it.
    pub fn name(self) -> &'static str {
        match self {
            Sentence::Quotes => "quotes",
            Sentence::PlainDigits => "digits",
            Sentence::NoProperty => "property",
            Sentence::TextBelongs => "text",
        }
    }
}

/// The words that are no text without quotes, in any case.
const RESERVED: [&str; 9] = ["true", "false", "yes", "no", "on", "off", "y", "n", "null"];

/// Whether a plain value is a number in plain decimal: an optional `-`,
/// digits with no leading zero (a lone `0` is one), optionally `.` and
/// digits.
fn plain_decimal(raw: &str) -> bool {
    let s = raw.strip_prefix('-').unwrap_or(raw);
    let (whole, part) = match s.split_once('.') {
        Some((w, p)) => (w, Some(p)),
        None => (s, None),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && (whole == "0" || !whole.starts_with('0')) && part.is_none_or(digits)
}

/// Whether a plain value is a whole number in hex: `0x` and one to eight
/// hex digits, in either case, with nothing before it.
fn hex(raw: &str) -> bool {
    raw.strip_prefix("0x")
        .is_some_and(|d| (1..=8).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether a plain value that the rule refuses is written as a number in
/// another form: with `+`, an exponent, `_`, in hex otherwise than [`hex`]
/// takes (`0X`, a sign, `_`, more than eight digits), octal or binary, with a
/// leading zero or `.` first, or `.inf` and `.nan`.
fn other_number(raw: &str) -> bool {
    let s = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if matches!(s, ".inf" | ".Inf" | ".INF") || matches!(raw, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let all = |t: &str, f: fn(u8) -> bool| !t.is_empty() && t.bytes().all(|b| f(b) || b == b'_');
    for (prefix, f) in [
        ("0x", (|b: u8| b.is_ascii_hexdigit()) as fn(u8) -> bool),
        ("0X", |b| b.is_ascii_hexdigit()),
        ("0o", |b| matches!(b, b'0'..=b'7')),
        ("0b", |b| matches!(b, b'0' | b'1')),
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return all(rest, f);
        }
    }
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
    });
    let (whole, part) = match mantissa.split_once('.') {
        Some((w, p)) => (w, Some(p)),
        None => (mantissa, None),
    };
    let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    let shaped = match part {
        None => !whole.is_empty() && whole.starts_with(|c: char| c.is_ascii_digit()) && digits(whole),
        Some(p) => {
            digits(whole)
                && digits(p)
                && (whole.starts_with(|c: char| c.is_ascii_digit())
                    || p.starts_with(|c: char| c.is_ascii_digit()))
        }
    };
    shaped && exponent_ok
}

/// The rule for one value: what it is, or what is said of it. `quoted` is
/// true for a value in quotes or written as a block; `raw` is a plain
/// value's text as written.
pub fn kind(raw: &str, quoted: bool) -> Result<Kind, Sentence> {
    if quoted {
        return Ok(Kind::Text);
    }
    if raw.is_empty() {
        return Ok(Kind::Empty);
    }
    if plain_decimal(raw) || hex(raw) {
        return Ok(Kind::Number);
    }
    if raw == "true" || raw == "false" {
        return Ok(Kind::Truth);
    }
    if raw.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | '~')) {
        return Err(if other_number(raw) {
            Sentence::PlainDigits
        } else {
            Sentence::Quotes
        });
    }
    if RESERVED.iter().any(|w| raw.eq_ignore_ascii_case(w)) {
        return Err(Sentence::Quotes);
    }
    Ok(Kind::Text)
}

/// The places where the schema (`contracts/schemas/device-description.schema.json`)
/// takes only a text, outside a payload or a body: a number or a truth at
/// one of them is refused with [`Sentence::TextBelongs`]. A step `#` stands
/// for any item of a list, `*` for any name. The test
/// `the_text_places_are_the_schemas` derives the list from the schema, as
/// the marketplace's check and the editor derive theirs.
const TEXT_PLACES: [&str; 62] = [
    "/connection/http/auth",
    "/connection/http/base",
    "/connection/http/header",
    "/connection/http/key",
    "/connection/http/password",
    "/connection/http/timeout",
    "/connection/http/token",
    "/connection/http/user",
    "/connection/modbus/host",
    "/connection/modbus/parity",
    "/connection/modbus/transport",
    "/connection/modbus/word_order",
    "/connection/mqtt/availability/pointer",
    "/connection/mqtt/availability/topic",
    "/connection/mqtt/base_topic",
    "/id",
    "/kind",
    "/maker",
    "/match/#/firmware",
    "/match/#/mdns_name",
    "/match/#/mdns_service",
    "/match/#/mdns_txt/*",
    "/match/#/zigbee_manufacturer",
    "/match/#/zigbee_model",
    "/model",
    "/notes",
    "/parts/#/capabilities/#/capability",
    "/parts/#/capabilities/#/commands/*/http/method",
    "/parts/#/capabilities/#/commands/*/http/path",
    "/parts/#/capabilities/#/commands/*/modbus/table",
    "/parts/#/capabilities/#/commands/*/modbus/type",
    "/parts/#/capabilities/#/commands/*/modbus/value/$arg",
    "/parts/#/capabilities/#/commands/*/mqtt/topic",
    "/parts/#/capabilities/#/events/*/mqtt/pointer",
    "/parts/#/capabilities/#/events/*/mqtt/topic",
    "/parts/#/capabilities/#/events/*/zigbee/data/*",
    "/parts/#/capabilities/#/features/#",
    "/parts/#/capabilities/#/limits/*/options/#",
    "/parts/#/capabilities/#/reports_every",
    "/parts/#/capabilities/#/values/*/http/pointer",
    "/parts/#/capabilities/#/values/*/http/poll",
    "/parts/#/capabilities/#/values/*/modbus/every",
    "/parts/#/capabilities/#/values/*/modbus/table",
    "/parts/#/capabilities/#/values/*/modbus/type",
    "/parts/#/capabilities/#/values/*/mqtt/pointer",
    "/parts/#/capabilities/#/values/*/mqtt/topic",
    "/parts/#/capabilities/#/values/*/zigbee/report/max",
    "/parts/#/capabilities/#/values/*/zigbee/report/min",
    "/parts/#/id",
    "/parts/#/kind",
    "/parts/#/title",
    "/polls/#/every",
    "/polls/#/http/method",
    "/polls/#/http/path",
    "/polls/#/id",
    "/protocol",
    "/settings/*/description",
    "/settings/*/format",
    "/settings/*/pattern",
    "/settings/*/title",
    "/settings/*/type",
    "/title",
];

/// Whether a place is in a payload or a body, where a value may be empty
/// and any field may hold a number.
fn in_payload(at: &str) -> bool {
    at.split('/').any(|step| step == "payload" || step == "body")
}

/// Whether the schema takes only a text at a place: one of
/// [`TEXT_PLACES`], or an argument (`$arg`) named in a payload or a body.
pub fn text_only(at: &str) -> bool {
    if in_payload(at) {
        return at.rsplit('/').next() == Some("$arg");
    }
    TEXT_PLACES.iter().any(|pattern| {
        let mut steps = at.split('/');
        let mut wanted = pattern.split('/');
        loop {
            match (steps.next(), wanted.next()) {
                (None, None) => return true,
                (Some(step), Some("#")) if !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit()) => {}
                (Some(_), Some("*")) => {}
                (Some(step), Some(w)) if step == w => {}
                _ => return false,
            }
        }
    })
}

/// A value the rule refuses: its place (code `schema`, with its JSON
/// pointer) and its sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub place: Place,
    pub sentence: Sentence,
}

impl Refused {
    /// The problem as the module says it: `{field}: {sentence}`, the field
    /// as the module's other problems name a place.
    pub fn problem(&self) -> String {
        let field = self
            .place
            .at
            .as_deref()
            .unwrap_or_default()
            .trim_start_matches('/');
        let field = if field.is_empty() { "(the file)" } else { field };
        format!("{field}: {}", self.sentence.text())
    }
}

/// What a mapping being read waits for, or what its last key was.
enum Key {
    /// A key.
    Wait,
    /// The value of a key that is one value: the value's place is the
    /// mapping's, then the key. With where the key ends, where an empty
    /// value stands.
    Named(String, usize),
    /// The value of a key that is a list or a mapping: a name all the same,
    /// with no place of its own, so the value is said at the mapping's place.
    /// With where the key begins.
    Whole(usize),
}

/// A container being read: its pointer, and whether it stands inside a key
/// (`name`), where only a tag, an anchor or an alias is refused.
enum Frame {
    Map {
        at: String,
        key: Key,
        name: bool,
        start: usize,
    },
    Seq {
        at: String,
        next: usize,
        name: bool,
        start: usize,
    },
}

impl Frame {
    fn at(&self) -> &str {
        match self {
            Frame::Map { at, .. } | Frame::Seq { at, .. } => at,
        }
    }

    fn start(&self) -> usize {
        match self {
            Frame::Map { start, .. } | Frame::Seq { start, .. } => *start,
        }
    }

    fn name(&self) -> bool {
        match self {
            Frame::Map { name, .. } | Frame::Seq { name, .. } => *name,
        }
    }
}

/// A node is read: the key of a mapping waits for its value, a value moves
/// on to the next key or item. `key` is the node's text when it is one
/// value, with where it ends; none for a list or a mapping, with where it
/// begins.
fn done(stack: &mut [Frame], key: Option<String>, at: usize) {
    match stack.last_mut() {
        Some(Frame::Map { key: k, .. }) => {
            *k = match k {
                Key::Wait => key.map_or(Key::Whole(at), |name| Key::Named(name, at)),
                _ => Key::Wait,
            };
        }
        Some(Frame::Seq { next, .. }) => *next += 1,
        None => {}
    }
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Every value of a description's file that the rule refuses, in the order
/// of the file. Empty when nothing is refused, and when the file is no YAML
/// the parser reads to its end: reading it says that. Only the file's first
/// document is looked at; a second is the reader's to refuse.
///
/// A key is a name, whatever its form: of a key only a tag, an anchor, an
/// alias or a plain `<<` is refused, said at its mapping's place. A key
/// that is a list or a mapping has no place of its own, so its value is said
/// at its mapping's place too.
pub fn refused(text: &str) -> Vec<Refused> {
    let lines = Lines::new(text);
    let mut out = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut documents = 0;
    let place = |span: &Span, at: &str| {
        let range = span.byte_range().unwrap_or(0..0);
        let start = span
            .tag_start
            .and_then(|m| m.byte_offset())
            .filter(|s| *s < range.start)
            .unwrap_or(range.start);
        lines.place(
            code::SCHEMA,
            start,
            range.end.saturating_sub(start),
            Some(at.to_owned()),
        )
    };
    for event in Parser::new_from_str(text) {
        let Ok((event, span)) = event else {
            return Vec::new();
        };
        // Where this node stands: a value with its pointer, or a name (a
        // key, or inside one) said at its mapping's place.
        // An empty value of a key stands where its key ends.
        let (at, name, key_end) = match stack.last() {
            None => (String::new(), false, None),
            Some(frame) if frame.name() => (frame.at().to_owned(), true, None),
            Some(Frame::Map {
                at, key: Key::Wait, ..
            }) => (at.clone(), true, None),
            Some(Frame::Map {
                at,
                key: Key::Named(k, end),
                ..
            }) => (format!("{at}/{}", escaped(k)), false, Some(*end)),
            Some(Frame::Map {
                at,
                key: Key::Whole(end),
                ..
            }) => (at.clone(), false, Some(*end)),
            Some(Frame::Seq { at, next, .. }) => (format!("{at}/{next}"), false, None),
        };
        let end = span.byte_range().map_or(0, |r| r.end);
        let mut refuse = |sentence| {
            out.push(Refused {
                place: place(&span, &at),
                sentence,
            })
        };
        match event {
            Event::DocumentStart(..) => {
                documents += 1;
                if documents > 1 {
                    break;
                }
            }
            Event::Scalar(value, style, anchor, tag) => {
                let raw = span.byte_range().and_then(|r| text.get(r)).unwrap_or(&value);
                let plain = style == ScalarStyle::Plain;
                if anchor != 0 || tag.is_some() {
                    refuse(Sentence::NoProperty);
                } else if name {
                    // A key's letters are free, but a merge key is refused.
                    if plain && value == "<<" {
                        refuse(Sentence::NoProperty);
                    }
                } else {
                    // Where only a text may stand, one sentence for all.
                    let only_text = text_only(&at);
                    let said = |sentence| {
                        if only_text {
                            Sentence::TextBelongs
                        } else {
                            sentence
                        }
                    };
                    match kind(raw, !plain) {
                        Err(sentence) => refuse(said(sentence)),
                        Ok(Kind::Empty) if !in_payload(&at) => out.push(Refused {
                            place: match key_end {
                                Some(start) => lines.place(code::SCHEMA, start, 0, Some(at.clone())),
                                None => place(&span, &at),
                            },
                            sentence: said(Sentence::Quotes),
                        }),
                        Ok(Kind::Number | Kind::Truth) if only_text => refuse(Sentence::TextBelongs),
                        Ok(_) => {}
                    }
                }
                done(&mut stack, Some(value.into_owned()), end);
            }
            Event::Alias(_) | Event::UnresolvedAlias(_) => {
                refuse(Sentence::NoProperty);
                done(&mut stack, Some(String::new()), end);
            }
            Event::MappingStart(_, anchor, ref tag) | Event::SequenceStart(_, anchor, ref tag) => {
                if anchor != 0 || tag.is_some() {
                    refuse(Sentence::NoProperty);
                }
                let start = span.byte_range().map_or(0, |r| r.start);
                stack.push(if matches!(event, Event::MappingStart(..)) {
                    Frame::Map {
                        at,
                        key: Key::Wait,
                        name,
                        start,
                    }
                } else {
                    Frame::Seq {
                        at,
                        next: 0,
                        name,
                        start,
                    }
                });
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let start = stack.pop().map_or(end, |frame| frame.start());
                done(&mut stack, None, start);
            }
            _ => {}
        }
    }
    // Each place names its sentence, for a side that says it in its own
    // language (Share, Install).
    for r in &mut out {
        r.place.sentence = Some(r.sentence.name().to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field that takes a number with a fraction, read as a description's
    /// `scale` is.
    #[derive(serde::Deserialize)]
    struct Fraction {
        #[serde(default, deserialize_with = "crate::desc::number")]
        v: Option<f64>,
    }

    /// Values the rule takes, each read with the module's YAML reader
    /// (`serde-saphyr`): the same text, number or truth as written.
    #[test]
    fn what_the_rule_takes_reads_as_written() {
        let texts = [
            "Plug One",
            "PT30S",
            "/path?x=1",
            "/status",
            "tele/{topic}",
            "admin",
            "GET",
            "Plug 1_000",
            "a1.2.3",
            "x-12",
            "SDM120-Modbus",
            "Online",
        ];
        for raw in texts {
            assert_eq!(kind(raw, false), Ok(Kind::Text), "{raw}");
            let v: serde_json::Value = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(v["v"], serde_json::Value::String(raw.into()), "{raw}");
        }
        for raw in ["\"3EM\"", "'1_000'", "\"yes\"", "'12:30'", "\"\""] {
            assert_eq!(kind(raw, true), Ok(Kind::Text), "{raw}");
            let v: serde_json::Value = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(
                v["v"],
                serde_json::Value::String(raw[1..raw.len() - 1].into()),
                "{raw}"
            );
        }
        for raw in [
            "0", "-0", "8080", "-40", "-0.5", "0.5", "1.0", "12.25", "1000", "65535",
        ] {
            assert_eq!(kind(raw, false), Ok(Kind::Number), "{raw}");
            let v: serde_json::Value = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            let read = v["v"].as_f64().unwrap_or_else(|| panic!("{raw}: {v}"));
            assert_eq!(read, raw.parse::<f64>().unwrap(), "{raw}");
        }
        // A whole number in hex: `0x` and one to eight hex digits, in either
        // case, read as that number, as a description's field reads it too.
        for (raw, n) in [
            ("0x1F", 31_u64),
            ("0x1f", 31),
            ("0x0", 0),
            ("0x0156", 342),
            ("0x000C", 12),
            ("0xaBcD1234", 0xABCD_1234),
            ("0xFFFFFFFF", 4_294_967_295),
        ] {
            assert_eq!(kind(raw, false), Ok(Kind::Number), "{raw}");
            let v: serde_json::Value = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(v["v"].as_u64(), Some(n), "{raw}: {v}");
            let w: std::collections::BTreeMap<String, u32> =
                serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(u64::from(w["v"]), n, "{raw}");
            // At a place that takes a number with a fraction (a scale, an
            // offset, a setting's minimum), as a description's field reads it.
            let f: Fraction = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(f.v, Some(n as f64), "{raw}");
        }
        for raw in ["0", "-40", "-0.5", "12.25", "1000"] {
            let f: Fraction = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(f.v, Some(raw.parse::<f64>().unwrap()), "{raw}");
        }
        assert!(serde_saphyr::from_str::<Fraction>("v: \"0x1F\"\n").is_err());
        assert!(serde_saphyr::from_str::<Fraction>("v: true\n").is_err());
        for (raw, truth) in [("true", true), ("false", false)] {
            assert_eq!(kind(raw, false), Ok(Kind::Truth));
            let v: serde_json::Value = serde_saphyr::from_str(&format!("v: {raw}\n")).unwrap();
            assert_eq!(v["v"], serde_json::Value::Bool(truth));
        }
        assert_eq!(kind("", false), Ok(Kind::Empty));
    }

    /// Values the rule refuses, each with its sentence.
    #[test]
    fn what_the_rule_refuses_and_what_it_says() {
        for raw in [
            "1_000",
            "+12",
            "0o17",
            "0b101",
            "1e3",
            ".5",
            "010",
            ".inf",
            "-.inf",
            ".nan",
            "1.",
            "00.5",
            "0X1F",
            "-0x1F",
            "+0x1F",
            "0x1_F",
            "0x123456789",
        ] {
            assert_eq!(kind(raw, false), Err(Sentence::PlainDigits), "{raw}");
        }
        for raw in [
            "~",
            "Yes",
            "yes",
            "ON",
            "off",
            "Null",
            "null",
            "NULL",
            "y",
            "N",
            "True",
            "FALSE",
            "2021-03-04",
            "12:30",
            "1.2.3",
            "192.168.1.5",
            "-x",
            "3EM",
            ".hidden",
            "0x",
            "0xG1",
        ] {
            assert_eq!(kind(raw, false), Err(Sentence::Quotes), "{raw}");
        }
    }

    fn sentences(text: &str) -> Vec<(String, Sentence)> {
        refused(text)
            .into_iter()
            .map(|r| (r.place.at.unwrap_or_default(), r.sentence))
            .collect()
    }

    #[test]
    fn each_value_by_its_place() {
        // text-spaces: meant
        let text = "format: 1\nid: acme.x\nmodel: 1000\ntitle:\nmaker: !mine Acme\nnotes: &n Hold it\nmore: *n\n\
                    polls:\n  - {id: s, every: 1e3}\nbody: {a: , b: 1}\n\"on\": {payload: }\nsettings:\n  room:\n    <<: {x: 1}\n";
        assert_eq!(
            sentences(text),
            vec![
                ("/model".into(), Sentence::TextBelongs),
                ("/title".into(), Sentence::TextBelongs),
                ("/maker".into(), Sentence::NoProperty),
                ("/notes".into(), Sentence::NoProperty),
                ("/more".into(), Sentence::NoProperty),
                ("/polls/0/every".into(), Sentence::TextBelongs),
                ("/settings/room".into(), Sentence::NoProperty),
            ]
        );
        let r = refused("unit: 1_000\n");
        assert_eq!((r[0].place.line, r[0].place.column, r[0].place.length), (1, 7, 5));
        assert_eq!(
            r[0].problem(),
            "unit: write this number in plain digits, such as 8080 or -0.5."
        );
        // Where only a text may stand, every value the rule refuses and every
        // number or truth is said with one sentence; digits only where a
        // number may stand.
        for raw in [
            "0x1F", "1_000", "1000", "3EM", "yes", "true", "-x", "0X1F", "~", "",
        ] {
            assert_eq!(
                sentences(&format!("model: {raw}\nmatch:\n  - firmware: {raw}\n")),
                vec![
                    ("/model".into(), Sentence::TextBelongs),
                    ("/match/0/firmware".into(), Sentence::TextBelongs),
                ],
                "{raw}"
            );
        }
        assert_eq!(
            sentences("model: !mine x\n"),
            vec![("/model".into(), Sentence::NoProperty)]
        );
        assert_eq!(
            sentences("unit: 0X1F\n"),
            vec![("/unit".into(), Sentence::PlainDigits)]
        );
        assert_eq!(sentences("unit: 0x\n"), vec![("/unit".into(), Sentence::Quotes)]);
        assert!(sentences("unit: 0x1F\nscale: 0x10\n").is_empty());
        // A key's letters are free; a value in quotes is a text.
        assert!(refused("\"on\": {yes: \"1_000\", 2021-03-04: 'Yes'}\n").is_empty());
    }

    /// The forms where the three sides once read a file otherwise, each
    /// with the places, lines and sentences all three give
    /// (`homesm-marketplace` tools/test/written.test.mjs and the app's
    /// tests/describe-editor.test.mjs hold the same table).
    #[test]
    fn the_forms_the_three_sides_say_alike() {
        use Sentence::*;
        // A refusal: its place, its line and its sentence.
        type Said = (&'static str, u32, Sentence);
        let table: [(&str, &[Said]); 23] = [
            (
                "n: [0x1F, 0X1F, 0x, 0x1_F, 0x123456789, -0x1F]\n",
                &[
                    ("/n/1", 1, PlainDigits),
                    ("/n/2", 1, Quotes),
                    ("/n/3", 1, PlainDigits),
                    ("/n/4", 1, PlainDigits),
                    ("/n/5", 1, PlainDigits),
                ],
            ),
            ("m:\n  ? k\n  : 0o1\n", &[("/m/k", 3, PlainDigits)]),
            // text-spaces: meant
            ("s:\n  - ? k\n    : 0o1\n", &[("/s/0/k", 3, PlainDigits)]),
            ("? k\n: 0o1\nj: 1\n", &[("/k", 2, PlainDigits)]),
            // text-spaces: meant
            ("m:\n  ? k\n  :\n    0o1\n", &[("/m/k", 4, PlainDigits)]),
            ("m:\n  ? k\n  : yes\n", &[("/m/k", 3, Quotes)]),
            (
                "m:\n  ? k\n  ? j\n  l: 1\n",
                &[("/m/k", 2, Quotes), ("/m/j", 3, Quotes)],
            ),
            ("m:\n  ? [a]\n  : 0o1\n", &[("/m", 3, PlainDigits)]),
            ("m:\n  {a: 1}: 0o1\n", &[("/m", 2, PlainDigits)]),
            ("m:\n  [a]: 0o1\n", &[("/m", 2, PlainDigits)]),
            ("m:\n  ? k : 0o1\n", &[("/m", 2, Quotes)]),
            ("x:\n  -\n", &[("/x/0", 2, Quotes)]),
            ("l:\n  - -\n", &[("/l/0/0", 2, Quotes)]),
            ("l:\n  - a\n  -\n  - b\n", &[("/l/1", 3, Quotes)]),
            ("m: {k: 1,000}\n", &[("/m/000", 1, Quotes)]),
            ("m: {a, b: 1}\n", &[("/m/a", 1, Quotes)]),
            ("s: [a,\n  0o1]\n", &[("/s/1", 2, PlainDigits)]),
            // text-spaces: meant
            ("s:\n  - [1,\n     2,\n     0o3]\n", &[("/s/0/2", 4, PlainDigits)]),
            (
                "match:\n  - {mdns_txt: {ver: 2}, mdns_name: 12345}\n",
                &[
                    ("/match/0/mdns_txt/ver", 2, TextBelongs),
                    ("/match/0/mdns_name", 2, TextBelongs),
                ],
            ),
            (
                "connection:\n  modbus: {host: 12, transport: 1}\n",
                &[
                    ("/connection/modbus/host", 2, TextBelongs),
                    ("/connection/modbus/transport", 2, TextBelongs),
                ],
            ),
            (
                "polls:\n  - http: {body: {$arg: 1, n: 1}}\n",
                &[("/polls/0/http/body/$arg", 2, TextBelongs)],
            ),
            ("--- !mine\nx: 1\n", &[("", 1, NoProperty)]),
            ("# hi\n", &[]),
        ];
        for (text, want) in table {
            let got: Vec<(String, u32, Sentence)> = refused(text)
                .into_iter()
                .map(|r| (r.place.at.unwrap_or_default(), r.place.line, r.sentence))
                .collect();
            let want: Vec<(String, u32, Sentence)> =
                want.iter().map(|(a, l, s)| ((*a).to_owned(), *l, *s)).collect();
            assert_eq!(got, want, "{text:?}");
        }
        // What every reader takes: a byte order mark, an end marker, a directive.
        for text in [
            "\u{feff}model: \"x\"\n",
            "x: 1\n...\n",
            "%YAML 1.2\n---\nx: 1\n",
            "",
        ] {
            assert!(refused(text).is_empty(), "{text:?}");
        }
    }

    /// Every shared case's `rule` in cases.json is what the rule refuses in
    /// it: place, line and sentence.
    #[test]
    fn every_shared_case_says_its_rule() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/share-cases");
        let list: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
        let mut ruled = 0;
        for c in list["cases"].as_array().unwrap() {
            let file = c["file"].as_str().unwrap();
            if !file.ends_with(".device.yaml") {
                continue;
            }
            let text = std::fs::read_to_string(dir.join(file)).unwrap();
            let got: Vec<serde_json::Value> = refused(&text)
                .into_iter()
                .map(|r| {
                    // The place names the sentence it is said with.
                    assert_eq!(r.place.sentence.as_deref(), Some(r.sentence.name()), "{file}");
                    serde_json::json!({
                        "at": r.place.at.unwrap_or_default(),
                        "line": r.place.line,
                        "sentence": r.sentence.name(),
                    })
                })
                .collect();
            let want = c
                .get("rule")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default();
            assert_eq!(got, want, "{file}");
            ruled += usize::from(!want.is_empty());
        }
        assert!(ruled >= 30, "{ruled} cases the rule refuses");
    }

    type Types = Option<std::collections::BTreeSet<String>>;

    fn resolve(r: &str, file: &str, load: &dyn Fn(&str) -> serde_json::Value) -> (serde_json::Value, String) {
        let (f, fragment) = r.split_once('#').unwrap_or((r, ""));
        let f = if f.is_empty() { file } else { f };
        let mut node = load(f);
        for step in fragment.split('/').filter(|s| !s.is_empty()) {
            node = node[step].clone();
        }
        (node, f.to_owned())
    }

    /// The types a part of the schema takes, through its references and its
    /// choices: none when it takes anything.
    fn types_of(
        node: &serde_json::Value,
        file: &str,
        load: &dyn Fn(&str) -> serde_json::Value,
        seen: &[String],
    ) -> Types {
        use std::collections::BTreeSet;
        let kind = |v: &serde_json::Value| {
            match v {
                serde_json::Value::Null => "null",
                serde_json::Value::Bool(_) => "boolean",
                serde_json::Value::Number(_) => "number",
                serde_json::Value::String(_) => "string",
                serde_json::Value::Array(_) => "array",
                serde_json::Value::Object(_) => "object",
            }
            .to_owned()
        };
        let mut types: Types = None;
        let mut and = |s: Types| {
            if let Some(s) = s {
                types = Some(match types.take() {
                    None => s,
                    Some(t) => t.intersection(&s).cloned().collect(),
                });
            }
        };
        if let Some(r) = node["$ref"].as_str()
            && !seen.iter().any(|s| s == r)
        {
            let (target, f) = resolve(r, file, load);
            let mut seen = seen.to_vec();
            seen.push(r.to_owned());
            and(types_of(&target, &f, load, &seen));
        }
        match &node["type"] {
            serde_json::Value::String(t) => and(Some(BTreeSet::from([t.replace("integer", "number")]))),
            serde_json::Value::Array(ts) => and(Some(
                ts.iter()
                    .map(|t| t.as_str().unwrap_or_default().replace("integer", "number"))
                    .collect(),
            )),
            _ => {}
        }
        if let Some(e) = node["enum"].as_array() {
            and(Some(e.iter().map(kind).collect()));
        }
        if let Some(c) = node.get("const") {
            and(Some(BTreeSet::from([kind(c)])));
        }
        for k in ["oneOf", "anyOf"] {
            if let Some(alts) = node[k].as_array() {
                let mut all = BTreeSet::new();
                let mut any = false;
                for a in alts {
                    match types_of(a, file, load, seen) {
                        Some(s) => all.extend(s),
                        None => any = true,
                    }
                }
                if !any {
                    and(Some(all));
                }
            }
        }
        for a in node["allOf"].as_array().into_iter().flatten() {
            and(types_of(a, file, load, seen));
        }
        types
    }

    /// Every place of the schema, outside a payload or a body, with the
    /// types it takes (`#` any item, `*` any name).
    fn places(
        node: &serde_json::Value,
        at: &str,
        file: &str,
        load: &dyn Fn(&str) -> serde_json::Value,
        seen: &[String],
        out: &mut std::collections::BTreeMap<String, Types>,
    ) {
        if let Some(r) = node["$ref"].as_str()
            && !seen.iter().any(|s| s == r)
        {
            let (target, f) = resolve(r, file, load);
            let mut seen = seen.to_vec();
            seen.push(r.to_owned());
            places(&target, at, &f, load, &seen, out);
        }
        let mut add = |child: &serde_json::Value, step: &str| {
            if step == "payload" || step == "body" {
                return;
            }
            let at = format!("{at}/{step}");
            let t = types_of(child, file, load, seen);
            let merged = match out.get(&at) {
                None => t,
                Some(None) => None,
                Some(Some(prev)) => t.map(|t| prev.union(&t).cloned().collect()),
            };
            out.insert(at.clone(), merged);
            places(child, &at, file, load, seen, out);
        };
        for (k, v) in node["properties"].as_object().into_iter().flatten() {
            add(v, k);
        }
        for (_, v) in node["patternProperties"].as_object().into_iter().flatten() {
            add(v, "*");
        }
        if node["additionalProperties"].is_object() {
            add(&node["additionalProperties"], "*");
        }
        if node["items"].is_object() {
            add(&node["items"], "#");
        }
        for k in ["oneOf", "anyOf", "allOf"] {
            for a in node[k].as_array().into_iter().flatten() {
                places(a, at, file, load, seen, out);
            }
        }
        for k in ["if", "then", "else"] {
            if node[k].is_object() {
                places(&node[k], at, file, load, seen, out);
            }
        }
    }

    /// TEXT_PLACES is every place where the schema takes only a text,
    /// outside a payload or a body, derived from the schema as the
    /// marketplace's check and the editor derive theirs.
    #[test]
    fn the_text_places_are_the_schemas() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/schemas");
        let load = |f: &str| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join(f)).unwrap()).unwrap()
        };
        let file = "device-description.schema.json";
        let mut out = std::collections::BTreeMap::new();
        places(&load(file), "", file, &load, &[], &mut out);
        let derived: Vec<String> = out
            .into_iter()
            .filter(|(_, t)| t.as_ref().is_some_and(|t| t.len() == 1 && t.contains("string")))
            .map(|(at, _)| at)
            .collect();
        let mut listed: Vec<String> = TEXT_PLACES.iter().map(|s| (*s).to_owned()).collect();
        listed.sort();
        assert_eq!(listed, derived);
        assert!(text_only("/match/3/mdns_txt/ver") && text_only("/connection/modbus/host"));
        assert!(!text_only("/connection/modbus/unit") && !text_only("/match/x/mdns_name"));
        assert!(text_only("/polls/0/http/body/a/$arg") && !text_only("/polls/0/http/body/id"));
    }
}
