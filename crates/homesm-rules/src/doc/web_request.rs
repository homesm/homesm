//! Reading the step `web_request`: the web service it goes to (a device's
//! part with `web_request`, or a recipe's blank of one), the method, the
//! address after the service's own (text with values in it), plain
//! headers, the body (text with values) and its type, the text variable
//! the answer goes into, how long the run waits, and the steps for when it
//! fails. The service's address and its secret header are the module's,
//! never the rule's.

use super::{Do, Header, Obj, Ps, Target, flip, idx, is_var, ptr};

/// The fields of the step besides those every step has.
pub(super) const FIELDS: &[&str] = &[
    "service",
    "method",
    "path",
    "headers",
    "body",
    "content_type",
    "into",
    "timeout",
    "failed",
];

/// The methods a step sends.
pub const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
/// Plain headers of one step.
pub const MAX_HEADERS: usize = 8;

/// A header's name: letters, digits and `-`, not one the module sets.
fn is_header(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && ![
            "host",
            "content-type",
            "content-length",
            "connection",
            "transfer-encoding",
        ]
        .contains(&s.to_ascii_lowercase().as_str())
}

/// A body's type: `type/subtype`.
fn is_content_type(s: &str) -> bool {
    (3..=100).contains(&s.len())
        && s.split_once('/')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

impl Ps {
    pub(super) fn web_request(&mut self, m: &Obj, at: &str, depth: u32) -> Option<Do> {
        let service = self.req(m, at, "service").and_then(|x| {
            let at = ptr(at, "service");
            match self.target(x, &at)? {
                t @ (Target::Part { .. } | Target::Blank { .. }) => Some(t),
                _ => {
                    self.bad(
                        at,
                        "a web service is one device's part, not a group or the part that fired",
                    );
                    None
                }
            }
        });
        let method = self.req_str(m, at, "method");
        let method = method.and_then(|x| {
            if METHODS.contains(&x.as_str()) {
                Some(x)
            } else {
                self.bad(ptr(at, "method"), format!("one of {}", METHODS.join(", ")));
                None
            }
        });
        let path = match m.get("path") {
            Some(x) => self.text_parts(x, &ptr(at, "path")).map(Some),
            None => Some(None),
        };
        let headers = match m.get("headers") {
            None => Some(Vec::new()),
            Some(v) => {
                let hat = ptr(at, "headers");
                let a = self.array(v, &hat, 1, MAX_HEADERS)?;
                let list: Vec<Option<Header>> = a
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let at = idx(&hat, i);
                        let hm = self.obj(h, &at, "a header", &["name", "value"])?;
                        let name = self.req_pat(hm, &at, "name", is_header, "a header's name");
                        let value = self
                            .req(hm, &at, "value")
                            .and_then(|x| self.text_parts(x, &ptr(&at, "value")));
                        Some(Header {
                            name: name?,
                            value: value?,
                        })
                    })
                    .collect();
                list.into_iter().collect()
            }
        };
        let body = match m.get("body") {
            Some(x) => self.text_parts(x, &ptr(at, "body")).map(Some),
            None => Some(None),
        };
        let content_type = self.opt_pat(
            m,
            at,
            "content_type",
            is_content_type,
            "a type such as application/json",
        );
        if m.contains_key("content_type") && content_type.is_none() {
            return None;
        }
        let into = self.opt_pat(m, at, "into", is_var, "a variable name");
        if m.contains_key("into") && into.is_none() {
            return None;
        }
        let timeout = self.opt_dur(m, at, "timeout");
        let failed = m
            .get("failed")
            .map(|x| self.steps(x, &ptr(at, "failed"), depth + 1));
        Some(Do::WebRequest {
            service: service?,
            method: method?,
            path: path?,
            headers: headers?,
            body: body?,
            content_type,
            into,
            timeout: timeout?,
            failed: flip(failed)?,
        })
    }
}
