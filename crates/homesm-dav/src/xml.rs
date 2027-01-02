//! A WebDAV document read into a tree of elements, each with its namespace
//! and local name, its attributes and its text, and text written back
//! escaped.
//!
//! Limits: elements nest at most [`MAX_DEPTH`] deep and a document holds at
//! most [`MAX_ELEMENTS`]; the caller bounds the document's size (an answer
//! or a request body). quick-xml expands no entities a document declares,
//! so a document cannot grow by them.

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};

pub const MAX_DEPTH: usize = 32;
pub const MAX_ELEMENTS: usize = 200_000;

/// One element: its namespace (empty when none), local name, attributes
/// by local name, children, and its own text (unescaped, as written, not
/// trimmed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Element {
    pub ns: String,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    pub text: String,
}

impl Element {
    /// Whether it is `name` in `ns`.
    pub fn is(&self, ns: &str, name: &str) -> bool {
        self.name == name && self.ns == ns
    }
    /// The first child that is `name` in `ns`.
    pub fn child(&self, ns: &str, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.is(ns, name))
    }
    /// Every child that is `name` in `ns`.
    pub fn all<'a>(&'a self, ns: &'a str, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.is(ns, name))
    }
    /// The text trimmed.
    pub fn trimmed(&self) -> &str {
        self.text.trim()
    }
    /// The value of an attribute, by local name.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    /// The trimmed text of the child `name` in `ns`.
    pub fn child_text(&self, ns: &str, name: &str) -> Option<&str> {
        self.child(ns, name).map(Element::trimmed)
    }
}

fn start(res: ResolveResult<'_>, e: &BytesStart<'_>) -> Element {
    let ns = match res {
        ResolveResult::Bound(n) => {
            let v: &str = n.as_ref();
            v.to_owned()
        }
        _ => String::new(),
    };
    let attrs = e
        .attributes()
        .flatten()
        .filter(|a| {
            let k: &str = a.key.as_ref();
            k != "xmlns" && !k.starts_with("xmlns:")
        })
        .filter_map(|a| {
            let v = a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned();
            let local = a.key.local_name();
            let k: &str = local.as_ref();
            Some((k.to_owned(), v))
        })
        .collect();
    let local = e.local_name();
    let name: &str = local.as_ref();
    Element {
        ns,
        name: name.to_owned(),
        attrs,
        children: Vec::new(),
        text: String::new(),
    }
}

/// Reads a document into its root element.
pub fn parse(doc: &[u8]) -> Result<Element, String> {
    let text = std::str::from_utf8(doc).map_err(|_| "the XML is not UTF-8".to_owned())?;
    let mut r = NsReader::from_reader(text.as_bytes());
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut count = 0usize;
    loop {
        let (res, ev) = r
            .read_resolved_event()
            .map_err(|e| format!("not well-formed XML: {e}"))?;
        match ev {
            Event::Start(_) | Event::Empty(_) if root.is_some() => {
                return Err("more than one root element".into());
            }
            Event::Start(e) => {
                count += 1;
                if stack.len() >= MAX_DEPTH || count > MAX_ELEMENTS {
                    return Err(format!(
                        "the XML is deeper than {MAX_DEPTH} or longer than {MAX_ELEMENTS} elements"
                    ));
                }
                let el = start(res, &e);
                stack.push(el);
            }
            Event::Empty(e) => {
                count += 1;
                if stack.len() >= MAX_DEPTH || count > MAX_ELEMENTS {
                    return Err(format!(
                        "the XML is deeper than {MAX_DEPTH} or longer than {MAX_ELEMENTS} elements"
                    ));
                }
                let el = start(res, &e);
                match stack.last_mut() {
                    Some(p) => p.children.push(el),
                    None => root = Some(el),
                }
            }
            Event::End(_) => {
                let Some(el) = stack.pop() else {
                    return Err("an element ends that never began".into());
                };
                match stack.last_mut() {
                    Some(p) => p.children.push(el),
                    None => root = Some(el),
                }
            }
            Event::Text(t) => {
                if let Some(p) = stack.last_mut() {
                    p.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(c) => {
                if let Some(p) = stack.last_mut() {
                    p.text.push_str(&c.xml10_content());
                }
            }
            Event::GeneralRef(g) => {
                if let Some(p) = stack.last_mut() {
                    if let Ok(Some(c)) = g.resolve_char_ref() {
                        p.text.push(c);
                    } else {
                        let name = g.xml10_content();
                        match quick_xml::escape::resolve_predefined_entity(&name) {
                            Some(s) => p.text.push_str(s),
                            None => return Err(format!("an unknown entity &{name};")),
                        }
                    }
                }
            }
            Event::DocType(_) => return Err("a document type is not taken".into()),
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("the document ends inside an element".into());
    }
    root.ok_or_else(|| "the document has no element".into())
}

/// Text escaped for XML content.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// The prefix HomeSM writes for a namespace, declared on every document's
/// root ([`ROOT_NS`]).
pub fn prefix(ns: &str) -> Option<&'static str> {
    match ns {
        crate::ns::DAV => Some("d"),
        crate::ns::CALDAV => Some("c"),
        crate::ns::CS => Some("cs"),
        crate::ns::ICAL => Some("ic"),
        _ => None,
    }
}

/// The namespace declarations on the root of every document written.
pub const ROOT_NS: &str = concat!(
    " xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"",
    " xmlns:cs=\"http://calendarserver.org/ns/\" xmlns:ic=\"http://apple.com/ns/ical/\""
);

/// An empty element of a known or another namespace (another written with
/// its own `xmlns`).
pub fn empty(ns: &str, name: &str) -> String {
    match prefix(ns) {
        Some(p) => format!("<{p}:{name}/>"),
        None if ns.is_empty() => format!("<{name}/>"),
        None => format!("<x:{name} xmlns:x=\"{}\"/>", escape(ns)),
    }
}

/// An element with content already written (`inner` is XML).
pub fn wrap(ns: &str, name: &str, inner: &str) -> String {
    match prefix(ns) {
        Some(p) => format!("<{p}:{name}>{inner}</{p}:{name}>"),
        None if ns.is_empty() => format!("<{name}>{inner}</{name}>"),
        None => format!("<x:{name} xmlns:x=\"{}\">{inner}</x:{name}>", escape(ns)),
    }
}

/// An element with text.
pub fn text(ns: &str, name: &str, value: &str) -> String {
    wrap(ns, name, &escape(value))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::ns;

    #[test]
    fn elements_with_namespaces_text_and_entities() {
        let doc = br#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response><D:href>/a%20b/</D:href>
    <D:propstat><D:prop><C:calendar-data>BEGIN:VCALENDAR&#13;
SUMMARY:A &amp; B
END:VCALENDAR</C:calendar-data><x:y xmlns:x="urn:x" a="1"/></D:prop></D:propstat>
  </D:response>
</D:multistatus>"#;
        let root = parse(doc).unwrap();
        assert!(root.is(ns::DAV, "multistatus"));
        let resp = root.child(ns::DAV, "response").unwrap();
        assert_eq!(resp.child_text(ns::DAV, "href"), Some("/a%20b/"));
        let prop = resp
            .child(ns::DAV, "propstat")
            .unwrap()
            .child(ns::DAV, "prop")
            .unwrap();
        let data = prop.child(ns::CALDAV, "calendar-data").unwrap();
        assert!(data.text.contains("SUMMARY:A & B"), "{}", data.text);
        assert!(data.text.contains("VCALENDAR\r\n"), "{:?}", data.text);
        let other = prop.child("urn:x", "y").unwrap();
        assert_eq!(other.attr("a"), Some("1"));
    }

    #[test]
    fn what_is_refused() {
        assert!(parse(b"<a><b></a>").is_err());
        assert!(parse(b"<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>").is_err());
        assert!(parse(b"<a/><b/>").is_err());
        assert!(parse(b"").is_err());
        let deep = format!("{}{}", "<a>".repeat(40), "</a>".repeat(40));
        assert!(parse(deep.as_bytes()).is_err());
    }

    #[test]
    fn written_text_is_escaped() {
        assert_eq!(text(ns::DAV, "href", "/a&b<"), "<d:href>/a&amp;b&lt;</d:href>");
        assert_eq!(empty("urn:x", "y"), "<x:y xmlns:x=\"urn:x\"/>");
        assert_eq!(escape("a\r\nb\u{1}"), "a&#13;\nb");
    }
}
