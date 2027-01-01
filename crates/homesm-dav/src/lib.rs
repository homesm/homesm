//! homesm-dav: the XML of WebDAV (RFC 4918), CalDAV (RFC 4791) and
//! collection sync (RFC 6578), for both sides HomeSM is on.
//!
//! - [`xml`]: a document read into a small tree, with its namespaces, and
//!   text written back escaped. Every limit is written down: depth,
//!   elements, and the size of what is read, which the caller bounds.
//! - [`client`]: what the calendar module (`calsync`) sends a CalDAV server
//!   (`PROPFIND`, `calendar-query`, `calendar-multiget`, `sync-collection`)
//!   and how it reads the multistatus answers.
//! - [`server`]: the core's CalDAV server for HomeSM's own calendars: the
//!   paths under `/dav/`, `PROPFIND`, `REPORT`, `GET`, `PUT` and `DELETE`
//!   with strong ETags and `If-Match`, over a [`server::Store`] the core
//!   gives for the person who asks, already at that person's level.
//!
//! No code of another WebDAV program is in it; RFC texts are the source.

#[cfg(test)]
mod broken_tests;
pub mod client;
pub mod served;
pub mod server;
pub mod xml;

/// The namespaces HomeSM reads and writes.
pub mod ns {
    pub const DAV: &str = "DAV:";
    pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
    /// CalendarServer's extensions (`getctag`).
    pub const CS: &str = "http://calendarserver.org/ns/";
    /// Apple's calendar properties (`calendar-color`, `calendar-order`).
    pub const ICAL: &str = "http://apple.com/ns/ical/";
}

/// A strong ETag of what is served, as a header carries it (quoted): the
/// same bytes give the same tag, so a change of a person's level, which
/// changes what they are served, changes it.
pub fn etag(served: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(served);
    let hex: String = d.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("\"{hex}\"")
}

/// The status line of a `DAV:status` element.
pub fn status_line(code: u16) -> String {
    let reason = match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        412 => "Precondition Failed",
        507 => "Insufficient Storage",
        _ => "Status",
    };
    format!("HTTP/1.1 {code} {reason}")
}

/// The code of a `DAV:status` element's text (`HTTP/1.1 404 Not Found`).
pub fn status_code(line: &str) -> Option<u16> {
    line.split_whitespace().nth(1)?.parse().ok()
}

/// An `href` percent-decoded into a path: `%20` and the like, nothing
/// else; a scheme and host before it are dropped (`https://h/a/b` is
/// `/a/b`).
pub fn href_path(href: &str) -> String {
    let h = href.trim();
    let path = match h.find("://") {
        Some(i) => match h[i + 3..].find('/') {
            Some(j) => &h[i + 3 + j..],
            None => "/",
        },
        None => h,
    };
    let b = path.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = b
                .get(i + 1..i + 3)
                .and_then(|x| std::str::from_utf8(x).ok())
                .and_then(|x| u8::from_str_radix(x, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path segment percent-encoded for an `href`: letters, digits and
/// `-._~@` as they are, every other byte as `%XX`.
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_follow_the_bytes() {
        assert_eq!(etag(b"a"), etag(b"a"));
        assert_ne!(etag(b"a"), etag(b"b"));
        assert!(etag(b"a").starts_with('"') && etag(b"a").len() == 34);
    }

    #[test]
    fn hrefs_and_segments() {
        assert_eq!(href_path("https://h.example/dav/a%20b/"), "/dav/a b/");
        assert_eq!(href_path("/dav/x%2"), "/dav/x%2");
        assert_eq!(href_path("http://h"), "/");
        assert_eq!(encode_segment("a b@c.ics"), "a%20b@c.ics");
        assert_eq!(status_code("HTTP/1.1 404 Not Found"), Some(404));
        assert_eq!(status_line(412), "HTTP/1.1 412 Precondition Failed");
    }
}
