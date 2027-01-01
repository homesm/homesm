//! The FRITZ!Box's XML (TR-064's description and SOAP answers, AHA-HTTP's
//! device list and session info, the host list) read with quick-xml into a
//! small tree. Names are local names (prefixes dropped); text is unescaped
//! and trimmed; of the attributes, only those this module reads are kept.
//!
//! Limits: elements nest at most [`MAX_DEPTH`] deep and a document makes at
//! most [`MAX_NODES`] elements; the caller bounds the document's size.
//! quick-xml expands no entities a document declares.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

pub const MAX_DEPTH: usize = 32;
pub const MAX_NODES: usize = 20_000;
/// The attributes kept: AHA-HTTP's devices, buttons and lamps, and a user's
/// `last` in the session info.
const ATTRS: &[&str] = &[
    "identifier",
    "id",
    "functionbitmask",
    "fwversion",
    "productname",
    "manufacturer",
    "last",
];

/// One element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(&'static str, String)>,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    /// The first child of that name.
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    /// Every child of that name.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
    /// The text of the first child of that name.
    pub fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }
    /// The text of a child, read as a number.
    pub fn number(&self, name: &str) -> Option<f64> {
        self.text_of(name)?.trim().parse().ok()
    }
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }
    /// Every element below this one, depth first, this one included.
    pub fn descendants(&self) -> Vec<&Node> {
        let mut out = vec![self];
        let mut i = 0;
        while i < out.len() {
            let n = out[i];
            out.extend(n.children.iter());
            i += 1;
        }
        out
    }
}

fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == key)
        .and_then(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

fn open(e: &BytesStart<'_>) -> Node {
    let name = e.local_name().as_ref().to_owned();
    let attrs = ATTRS.iter().filter_map(|k| attr(e, k).map(|v| (*k, v))).collect();
    Node {
        name,
        attrs,
        text: String::new(),
        children: Vec::new(),
    }
}

/// Reads a document into its root element.
pub fn parse(doc: &str) -> Result<Node, String> {
    let mut r = Reader::from_str(doc);
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    let mut count = 0usize;
    let close = |stack: &mut Vec<Node>, root: &mut Option<Node>| {
        if let Some(mut n) = stack.pop() {
            n.text = n.text.trim().to_owned();
            match stack.last_mut() {
                Some(parent) => parent.children.push(n),
                None => {
                    if root.is_none() {
                        *root = Some(n);
                    }
                }
            }
        }
    };
    loop {
        let ev = r.read_event().map_err(|e| format!("not well-formed XML: {e}"))?;
        match ev {
            Event::Start(e) | Event::Empty(e) if stack.len() >= MAX_DEPTH => {
                let _ = e;
                return Err(format!("elements nest deeper than {MAX_DEPTH}"));
            }
            Event::Start(e) => {
                count += 1;
                if count > MAX_NODES {
                    return Err(format!("more than {MAX_NODES} elements"));
                }
                stack.push(open(&e));
            }
            Event::Empty(e) => {
                count += 1;
                if count > MAX_NODES {
                    return Err(format!("more than {MAX_NODES} elements"));
                }
                stack.push(open(&e));
                close(&mut stack, &mut root);
            }
            Event::End(_) => close(&mut stack, &mut root),
            Event::Text(t) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(c) => {
                if let Some(n) = stack.last_mut() {
                    n.text.push_str(&c.xml10_content());
                }
            }
            Event::GeneralRef(g) => {
                if let Some(n) = stack.last_mut() {
                    if let Ok(Some(c)) = g.resolve_char_ref() {
                        n.text.push(c);
                    } else {
                        let name = g.xml10_content();
                        if let Some(s) = quick_xml::escape::resolve_predefined_entity(&name) {
                            n.text.push_str(s);
                        }
                    }
                }
            }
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
    quick_xml::escape::escape(s).into_owned()
}

/// Keeps at most `max` characters of `s`, trimmed.
pub fn cut(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_tree_with_text_and_attributes() {
        let n = parse(
            r#"<?xml version="1.0"?><s:Envelope xmlns:s="x"><s:Body><u:R xmlns:u="y">
            <NewA> one &amp; two </NewA><NewB/><d identifier="08761 0114116" other="no">t</d>
            </u:R></s:Body></s:Envelope>"#,
        )
        .unwrap();
        assert_eq!(n.name, "Envelope");
        let r = n.child("Body").unwrap().child("R").unwrap();
        assert_eq!(r.text_of("NewA"), Some("one & two"));
        assert_eq!(r.text_of("NewB"), Some(""));
        let d = r.child("d").unwrap();
        assert_eq!(d.attr("identifier"), Some("08761 0114116"));
        assert_eq!(d.attr("other"), None);
        assert_eq!(n.descendants().len(), 6);
    }

    #[test]
    fn bad_documents_are_refused() {
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("").is_err());
        let deep = "<a>".repeat(MAX_DEPTH + 1) + &"</a>".repeat(MAX_DEPTH + 1);
        assert!(parse(&deep).unwrap_err().contains("deeper"));
        let many = format!("<a>{}</a>", "<b/>".repeat(MAX_NODES));
        assert!(parse(&many).unwrap_err().contains("more than"));
        assert_eq!(escape("a<b&"), "a&lt;b&amp;");
        assert_eq!(cut("  abcdef ", 3), "abc");
    }
}
