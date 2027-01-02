//! What a CalDAV client sends and how it reads the answers: the bodies of
//! `PROPFIND` and the three `REPORT`s HomeSM uses, and a `207 Multi-Status`
//! read into its responses.
//!
//! Discovery (RFC 6764 and RFC 4791, 6): `/.well-known/caldav` leads to the
//! server's root; `DAV:current-user-principal` there names the principal;
//! its `CALDAV:calendar-home-set` names the home; the home's members at
//! depth 1 are the calendars ([`DISCOVERY`], [`CALENDARS`]).

use crate::ns::{CALDAV, CS, DAV, ICAL};
use crate::xml::{self, Element};

/// A property, by its namespace and name.
pub type Name = (&'static str, &'static str);

/// What discovery asks of the root and of the principal.
pub const DISCOVERY: &[Name] = &[
    (DAV, "current-user-principal"),
    (CALDAV, "calendar-home-set"),
    (DAV, "resourcetype"),
];

/// What is asked of each member of a calendar home.
pub const CALENDARS: &[Name] = &[
    (DAV, "resourcetype"),
    (DAV, "displayname"),
    (CALDAV, "supported-calendar-component-set"),
    (DAV, "current-user-privilege-set"),
    (DAV, "sync-token"),
    (CS, "getctag"),
    (ICAL, "calendar-color"),
    (CALDAV, "calendar-timezone"),
];

/// What is asked of a calendar before a read: whether it changed at all.
pub const TAGS: &[Name] = &[(CS, "getctag"), (DAV, "sync-token")];

fn props(names: &[Name]) -> String {
    names.iter().map(|(ns, n)| xml::empty(ns, n)).collect()
}

fn root(ns: &str, name: &str, inner: &str) -> Vec<u8> {
    let p = xml::prefix(ns).unwrap_or("d");
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<{p}:{name}{}>{inner}</{p}:{name}>",
        xml::ROOT_NS
    )
    .into_bytes()
}

/// A `PROPFIND` body asking for `names`.
pub fn propfind(names: &[Name]) -> Vec<u8> {
    root(DAV, "propfind", &xml::wrap(DAV, "prop", &props(names)))
}

/// UTC in iCalendar's form, for a time range: `20261124T070000Z`.
pub fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

/// The civil date of a day count since 1970 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// A `calendar-query` for the events that overlap `from` to `to`, asking
/// for their ETags and, with `data`, their iCalendar.
pub fn calendar_query(from: i64, to: i64, data: bool) -> Vec<u8> {
    query(from, Some(to), data)
}

/// A `calendar-query` for the events from `from` on, with no end (RFC
/// 4791, 9.9: a time-range without `end` runs to positive infinity).
pub fn calendar_query_from(from: i64, data: bool) -> Vec<u8> {
    query(from, None, data)
}

fn query(from: i64, to: Option<i64>, data: bool) -> Vec<u8> {
    let mut p = xml::empty(DAV, "getetag");
    if data {
        p.push_str(&xml::empty(CALDAV, "calendar-data"));
    }
    let range = match to {
        Some(to) => format!("<c:time-range start=\"{}\" end=\"{}\"/>", utc(from), utc(to)),
        None => format!("<c:time-range start=\"{}\"/>", utc(from)),
    };
    let filter = format!(
        "<c:filter><c:comp-filter name=\"VCALENDAR\"><c:comp-filter name=\"VEVENT\">{range}</c:comp-filter></c:comp-filter></c:filter>"
    );
    root(
        CALDAV,
        "calendar-query",
        &format!("{}{filter}", xml::wrap(DAV, "prop", &p)),
    )
}

/// A `calendar-multiget` for these hrefs (as the server wrote them), asking
/// for their ETags and iCalendar.
pub fn multiget(hrefs: &[String]) -> Vec<u8> {
    let p = format!(
        "{}{}",
        xml::empty(DAV, "getetag"),
        xml::empty(CALDAV, "calendar-data")
    );
    let mut inner = xml::wrap(DAV, "prop", &p);
    for h in hrefs {
        inner.push_str(&xml::text(DAV, "href", h));
    }
    root(CALDAV, "calendar-multiget", &inner)
}

/// A `sync-collection` from `token` (empty for the first), asking for
/// ETags only: changed objects are fetched with [`multiget`].
pub fn sync_collection(token: &str) -> Vec<u8> {
    let inner = format!(
        "{}{}{}",
        xml::text(DAV, "sync-token", token),
        xml::text(DAV, "sync-level", "1"),
        xml::wrap(DAV, "prop", &xml::empty(DAV, "getetag"))
    );
    root(DAV, "sync-collection", &inner)
}

/// One response of a multistatus: its href, a status of its own (a member
/// removed, in `sync-collection`), and the properties found (200) and not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub href: String,
    pub status: Option<u16>,
    pub found: Vec<Element>,
    pub missing: Vec<(String, String)>,
}

impl Response {
    pub fn prop(&self, ns: &str, name: &str) -> Option<&Element> {
        self.found.iter().find(|p| p.is(ns, name))
    }
    /// A property's trimmed text.
    pub fn text(&self, ns: &str, name: &str) -> Option<&str> {
        self.prop(ns, name)
            .map(Element::trimmed)
            .filter(|t| !t.is_empty())
    }
    /// The href inside a property (`current-user-principal`,
    /// `calendar-home-set`).
    pub fn href_in(&self, ns: &str, name: &str) -> Option<String> {
        self.prop(ns, name)?
            .child(DAV, "href")
            .map(|h| h.trimmed().to_owned())
            .filter(|h| !h.is_empty())
    }
    /// Whether its `resourcetype` holds `ns:name` (`CALDAV:calendar`).
    pub fn is_a(&self, ns: &str, name: &str) -> bool {
        self.prop(DAV, "resourcetype")
            .is_some_and(|r| r.child(ns, name).is_some())
    }
    /// Whether `current-user-privilege-set` grants writing: `write`,
    /// `write-content` or `all`. With no such property, yes.
    pub fn may_write(&self) -> bool {
        let Some(set) = self.prop(DAV, "current-user-privilege-set") else {
            return true;
        };
        set.all(DAV, "privilege").any(|p| {
            p.child(DAV, "write").is_some()
                || p.child(DAV, "write-content").is_some()
                || p.child(DAV, "all").is_some()
        })
    }
    /// Whether the calendar holds events: a component set that names
    /// `VEVENT`, or none at all.
    pub fn holds_events(&self) -> bool {
        match self.prop(CALDAV, "supported-calendar-component-set") {
            None => true,
            Some(s) => s.all(CALDAV, "comp").any(|c| c.attr("name") == Some("VEVENT")),
        }
    }
}

/// A multistatus read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MultiStatus {
    pub responses: Vec<Response>,
    /// `sync-collection`'s new token.
    pub sync_token: Option<String>,
}

/// Reads a `207 Multi-Status` body.
pub fn read_multistatus(body: &[u8]) -> Result<MultiStatus, String> {
    let root = xml::parse(body)?;
    if !root.is(DAV, "multistatus") {
        return Err(format!(
            "the answer is a {} where a multistatus was asked for",
            root.name
        ));
    }
    let mut out = MultiStatus {
        responses: Vec::new(),
        sync_token: root.child_text(DAV, "sync-token").map(str::to_owned),
    };
    for r in root.all(DAV, "response") {
        let Some(href) = r.child_text(DAV, "href") else {
            continue;
        };
        let mut resp = Response {
            href: href.to_owned(),
            status: r.child_text(DAV, "status").and_then(crate::status_code),
            ..Response::default()
        };
        for ps in r.all(DAV, "propstat") {
            let code = ps
                .child_text(DAV, "status")
                .and_then(crate::status_code)
                .unwrap_or(200);
            let Some(prop) = ps.child(DAV, "prop") else {
                continue;
            };
            for p in &prop.children {
                if (200..300).contains(&code) {
                    resp.found.push(p.clone());
                } else {
                    resp.missing.push((p.ns.clone(), p.name.clone()));
                }
            }
        }
        out.responses.push(resp);
    }
    Ok(out)
}

/// Whether an error body names the precondition `name` (`valid-sync-token`).
pub fn error_names(body: &[u8], ns: &str, name: &str) -> bool {
    xml::parse(body).is_ok_and(|e| e.is(DAV, "error") && e.child(ns, name).is_some())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn bodies_are_well_formed() {
        for b in [
            propfind(DISCOVERY),
            calendar_query(0, 86_400_000, true),
            multiget(&["/c/a&b.ics".into()]),
            sync_collection(""),
        ] {
            let r = xml::parse(&b).unwrap();
            assert!(!r.children.is_empty(), "{}", String::from_utf8_lossy(&b));
        }
        let q = String::from_utf8(calendar_query(1_795_392_000_000, 1_795_478_400_000, false)).unwrap();
        assert!(
            q.contains("start=\"20261123T000000Z\" end=\"20261124T000000Z\""),
            "{q}"
        );
        let open = String::from_utf8(calendar_query_from(1_795_392_000_000, false)).unwrap();
        assert!(
            open.contains("<c:time-range start=\"20261123T000000Z\"/>"),
            "{open}"
        );
        assert!(
            String::from_utf8(multiget(&["/c/a&b.ics".into()]))
                .unwrap()
                .contains("/c/a&amp;b.ics")
        );
    }

    #[test]
    fn a_multistatus_reads_whole() {
        let body = br#"<?xml version="1.0" encoding="utf-8"?>
<multistatus xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:CS="http://calendarserver.org/ns/">
 <response><href>/cal/amy/family/</href>
  <propstat><prop><resourcetype><collection/><C:calendar/></resourcetype><displayname>Family</displayname>
   <C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set>
   <current-user-privilege-set><privilege><read/></privilege></current-user-privilege-set>
   <CS:getctag>"7"</CS:getctag></prop><status>HTTP/1.1 200 OK</status></propstat>
  <propstat><prop><sync-token/></prop><status>HTTP/1.1 404 Not Found</status></propstat>
 </response>
 <response><href>/cal/amy/family/gone.ics</href><status>HTTP/1.1 404 Not Found</status></response>
 <sync-token>http://x/sync/9</sync-token>
</multistatus>"#;
        let m = read_multistatus(body).unwrap();
        assert_eq!(m.sync_token.as_deref(), Some("http://x/sync/9"));
        let a = &m.responses[0];
        assert!(a.is_a(CALDAV, "calendar") && a.holds_events() && !a.may_write());
        assert_eq!(a.text(DAV, "displayname"), Some("Family"));
        assert_eq!(a.text(CS, "getctag"), Some("\"7\""));
        assert_eq!(a.missing, vec![(DAV.to_owned(), "sync-token".to_owned())]);
        assert_eq!(m.responses[1].status, Some(404));
        assert!(error_names(
            b"<d:error xmlns:d=\"DAV:\"><d:valid-sync-token/></d:error>",
            DAV,
            "valid-sync-token"
        ));
    }
}
