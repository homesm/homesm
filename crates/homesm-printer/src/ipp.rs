//! IPP's encoding (RFC 8010) for the one request this module sends,
//! Get-Printer-Attributes (RFC 8011, 4.2.5), and for its answer. The
//! request asks only for the attributes the module reads; the answer is
//! read in one pass, collections and values of unknown kinds passed over,
//! within the limits below.

use std::collections::BTreeMap;

/// Get-Printer-Attributes.
const GET_PRINTER_ATTRIBUTES: u16 = 0x000B;
/// Delimiters.
const OPERATION: u8 = 0x01;
const PRINTER: u8 = 0x04;
const END: u8 = 0x03;
/// Value tags.
const INTEGER: u8 = 0x21;
const BOOLEAN: u8 = 0x22;
const ENUM: u8 = 0x23;
const BEG_COLLECTION: u8 = 0x34;
const TEXT_WITH_LANGUAGE: u8 = 0x35;
const NAME_WITH_LANGUAGE: u8 = 0x36;
const END_COLLECTION: u8 = 0x37;
#[cfg(test)]
const TEXT: u8 = 0x41;
const NAME: u8 = 0x42;
const KEYWORD: u8 = 0x44;
const URI: u8 = 0x45;
const CHARSET: u8 = 0x47;
const LANGUAGE: u8 = 0x48;

/// Attributes kept from one answer, and values of one attribute, at most.
pub const MAX_ATTRIBUTES: usize = 64;
pub const MAX_VALUES: usize = 64;
/// Characters kept of a text.
pub const MAX_TEXT: usize = 255;
/// Collections nested inside each other, at most.
const MAX_DEPTH: usize = 8;

/// What this module asks a printer for.
pub const ASKED: &[&str] = &[
    "printer-state",
    "printer-state-reasons",
    "printer-name",
    "printer-info",
    "printer-make-and-model",
    "printer-uuid",
    "printer-firmware-string-version",
    "marker-names",
    "marker-types",
    "marker-levels",
    "marker-low-levels",
];

/// One value, as far as this module reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i32),
    Bool(bool),
    Text(String),
    /// A value of another kind (a date, a resolution, a range, out of band).
    Other,
}

impl Value {
    pub fn int(&self) -> Option<i32> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// A printer's answer: its status code and the printer's attributes.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub attributes: BTreeMap<String, Vec<Value>>,
}

impl Answer {
    /// The answer is a success: 0x0000 to 0x00FF.
    pub fn ok(&self) -> bool {
        self.status <= 0x00FF
    }
    pub fn first(&self, name: &str) -> Option<&Value> {
        self.attributes.get(name).and_then(|v| v.first())
    }
    pub fn texts(&self, name: &str) -> Vec<&str> {
        self.attributes
            .get(name)
            .map(|v| v.iter().filter_map(Value::text).collect())
            .unwrap_or_default()
    }
    pub fn ints(&self, name: &str) -> Vec<Option<i32>> {
        self.attributes
            .get(name)
            .map(|v| v.iter().map(Value::int).collect())
            .unwrap_or_default()
    }
}

fn attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    out.push(tag);
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
}

/// Get-Printer-Attributes for `uri` (`ipp://host:631/ipp/print`), IPP 1.1,
/// which every printer of IPP 1.1 and 2.x takes.
pub fn request(uri: &str, id: u32) -> Vec<u8> {
    let mut out = vec![1, 1];
    out.extend(GET_PRINTER_ATTRIBUTES.to_be_bytes());
    out.extend(id.to_be_bytes());
    out.push(OPERATION);
    attr(&mut out, CHARSET, "attributes-charset", b"utf-8");
    attr(&mut out, LANGUAGE, "attributes-natural-language", b"en");
    attr(&mut out, URI, "printer-uri", uri.as_bytes());
    attr(&mut out, NAME, "requesting-user-name", b"homesm");
    for (i, a) in ASKED.iter().enumerate() {
        let name = if i == 0 { "requested-attributes" } else { "" };
        attr(&mut out, KEYWORD, name, a.as_bytes());
    }
    out.push(END);
    out
}

fn u16_at(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

fn text_of(b: &[u8]) -> String {
    String::from_utf8_lossy(b).chars().take(MAX_TEXT).collect()
}

fn value(tag: u8, v: &[u8]) -> Value {
    match tag {
        INTEGER | ENUM if v.len() == 4 => Value::Int(i32::from_be_bytes([v[0], v[1], v[2], v[3]])),
        BOOLEAN if v.len() == 1 => Value::Bool(v[0] != 0),
        TEXT_WITH_LANGUAGE | NAME_WITH_LANGUAGE => {
            // A language's length and itself, then the text's.
            let Some(lang) = u16_at(v, 0) else {
                return Value::Other;
            };
            let at = 2 + usize::from(lang);
            match (u16_at(v, at), v.get(at + 2..)) {
                (Some(n), Some(rest)) if rest.len() >= usize::from(n) => {
                    Value::Text(text_of(&rest[..usize::from(n)]))
                }
                _ => Value::Other,
            }
        }
        // The kinds of text: text, name, keyword, uri, uriScheme, charset,
        // naturalLanguage, mimeMediaType.
        0x41..=0x49 => Value::Text(text_of(v)),
        _ => Value::Other,
    }
}

/// Reads an answer. `None` for one that is not a well-formed IPP message.
pub fn parse(p: &[u8]) -> Option<Answer> {
    let status = u16_at(p, 2)?;
    if p.len() < 8 {
        return None;
    }
    let mut a = Answer {
        status,
        attributes: BTreeMap::new(),
    };
    let mut pos = 8;
    let mut group = 0u8;
    let mut last: Option<String> = None;
    let mut depth = 0usize;
    loop {
        let tag = *p.get(pos)?;
        pos += 1;
        if tag == END {
            return Some(a);
        }
        if tag < 0x10 {
            group = tag;
            last = None;
            continue;
        }
        let name_len = usize::from(u16_at(p, pos)?);
        let name = p.get(pos + 2..pos + 2 + name_len)?;
        pos += 2 + name_len;
        let value_len = usize::from(u16_at(p, pos)?);
        let v = p.get(pos + 2..pos + 2 + value_len)?;
        pos += 2 + value_len;
        // A collection is passed over whole, with what it holds.
        if tag == BEG_COLLECTION {
            depth += 1;
            if depth > MAX_DEPTH {
                return None;
            }
            continue;
        }
        if tag == END_COLLECTION {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth > 0 {
            continue;
        }
        if group != PRINTER && group != OPERATION {
            continue;
        }
        let key = if name_len == 0 {
            match &last {
                Some(k) => k.clone(),
                None => continue,
            }
        } else {
            let k = String::from_utf8_lossy(name).into_owned();
            last = Some(k.clone());
            k
        };
        if !a.attributes.contains_key(&key) && a.attributes.len() >= MAX_ATTRIBUTES {
            continue;
        }
        let values = a.attributes.entry(key).or_default();
        if values.len() < MAX_VALUES {
            values.push(value(tag, v));
        }
    }
}

/// Builds answers as printers send them, for tests here and in the module.
#[cfg(test)]
pub mod build {
    use super::*;

    /// One attribute: its tag, name and values (each a tag's bytes).
    pub struct Attr<'a> {
        pub tag: u8,
        pub name: &'a str,
        pub values: Vec<Vec<u8>>,
    }

    pub fn ints<'a>(name: &'a str, tag: u8, v: &[i32]) -> Attr<'a> {
        Attr {
            tag,
            name,
            values: v.iter().map(|n| n.to_be_bytes().to_vec()).collect(),
        }
    }

    pub fn texts<'a>(name: &'a str, tag: u8, v: &[&str]) -> Attr<'a> {
        Attr {
            tag,
            name,
            values: v.iter().map(|s| s.as_bytes().to_vec()).collect(),
        }
    }

    pub fn answer(status: u16, attrs: &[Attr<'_>]) -> Vec<u8> {
        let mut out = vec![1, 1];
        out.extend(status.to_be_bytes());
        out.extend(7u32.to_be_bytes());
        out.push(OPERATION);
        attr(&mut out, CHARSET, "attributes-charset", b"utf-8");
        attr(&mut out, LANGUAGE, "attributes-natural-language", b"en");
        out.push(PRINTER);
        for a in attrs {
            for (i, v) in a.values.iter().enumerate() {
                attr(&mut out, a.tag, if i == 0 { a.name } else { "" }, v);
            }
        }
        out.push(END);
        out
    }

    pub const INT: u8 = INTEGER;
    pub const ENUMERATION: u8 = ENUM;
    pub const KEY: u8 = KEYWORD;
    pub const NAME_TAG: u8 = NAME;
    pub const TEXT_TAG: u8 = TEXT;
    pub const URI_TAG: u8 = URI;
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    #[test]
    fn the_request_is_encoded_as_rfc_8010_says() {
        let r = request("ipp://192.168.1.30:631/ipp/print", 7);
        assert_eq!(&r[..8], &[1, 1, 0, 0x0B, 0, 0, 0, 7]);
        assert_eq!(r[8], OPERATION);
        // The charset first, the natural language second, then the URI.
        assert_eq!(r[9], CHARSET);
        assert_eq!(&r[10..12], &[0, 18]);
        assert_eq!(&r[12..30], b"attributes-charset");
        assert!(r.windows(32).any(|w| w == b"ipp://192.168.1.30:631/ipp/print"));
        assert_eq!(*r.last().unwrap(), END);
        // The asked attributes: one name, then values without one.
        let parsed = parse(&r).unwrap();
        assert_eq!(parsed.texts("requested-attributes").len(), ASKED.len());
    }

    #[test]
    fn an_answer_is_read() {
        let p = answer(
            0x0001,
            &[
                ints("printer-state", ENUMERATION, &[5]),
                texts(
                    "printer-state-reasons",
                    KEY,
                    &["media-empty-error", "toner-low-warning"],
                ),
                texts("marker-names", NAME_TAG, &["Black", "Cyan"]),
                ints("marker-levels", INT, &[60, -3]),
            ],
        );
        let a = parse(&p).unwrap();
        assert!(a.ok());
        assert_eq!(a.first("printer-state"), Some(&Value::Int(5)));
        assert_eq!(
            a.texts("printer-state-reasons"),
            vec!["media-empty-error", "toner-low-warning"]
        );
        assert_eq!(a.ints("marker-levels"), vec![Some(60), Some(-3)]);
        assert_eq!(a.texts("attributes-charset"), vec!["utf-8"]);
    }

    #[test]
    fn collections_and_other_kinds_are_passed_over() {
        let mut p = vec![1, 1, 0, 0, 0, 0, 0, 1, PRINTER];
        attr(&mut p, BEG_COLLECTION, "media-col-database", b"");
        attr(&mut p, 0x4A, "", b"media-size");
        attr(&mut p, BEG_COLLECTION, "", b"");
        attr(&mut p, 0x4A, "", b"x-dimension");
        attr(&mut p, INTEGER, "", &21000i32.to_be_bytes());
        attr(&mut p, END_COLLECTION, "", b"");
        attr(&mut p, END_COLLECTION, "", b"");
        // A date (0x31) and a text with its language.
        attr(
            &mut p,
            0x31,
            "printer-current-time",
            &[7, 234, 11, 7, 12, 0, 0, 0, b'+', 1, 0],
        );
        let mut twl = vec![0, 2];
        twl.extend(b"en");
        twl.extend([0, 6]);
        twl.extend(b"Office");
        attr(&mut p, TEXT_WITH_LANGUAGE, "printer-info", &twl);
        p.push(END);
        let a = parse(&p).unwrap();
        assert!(!a.attributes.contains_key("x-dimension"));
        assert!(!a.attributes.contains_key("media-col-database"));
        assert_eq!(a.first("printer-current-time"), Some(&Value::Other));
        assert_eq!(a.texts("printer-info"), vec!["Office"]);
    }

    #[test]
    fn bad_answers_are_refused() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[1, 1, 0, 0]).is_none());
        let p = answer(0, &[ints("printer-state", ENUMERATION, &[3])]);
        assert!(parse(&p[..p.len() - 3]).is_none(), "cut short");
        let mut deep = vec![1, 1, 0, 0, 0, 0, 0, 1, PRINTER];
        for _ in 0..20 {
            attr(&mut deep, BEG_COLLECTION, "c", b"");
        }
        deep.push(END);
        assert!(parse(&deep).is_none(), "nested too deeply");
        let a = parse(&answer(0x0406, &[])).unwrap();
        assert!(!a.ok());
    }
}
