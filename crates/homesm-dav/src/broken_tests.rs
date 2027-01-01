//! Broken input never ends the module or the core: a CalDAV server's
//! answers and what calendar programs ask of HomeSM's own, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use crate::client;
use crate::ns::{CALDAV, DAV};
use crate::served::{Level, Serve, feed, object};
use crate::server::memory::Memory;
use crate::server::{Req, handle, parse_utc};
use crate::{href_path, status_code, xml};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/London\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:e1@x\r\nDTSTART:20261124T080000Z\r\nDTEND:20261124T090000Z\r\nSUMMARY:School run €\r\n  and back\r\nATTENDEE;CN=\"Bo: B\":mailto:bo@example.org\r\nBEGIN:VALARM\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn a_servers_answers() {
    let mut seeds = broken::samples(include_str!("client.rs"), "multistatus");
    seeds.push("<d:error xmlns:d=\"DAV:\"><d:valid-sync-token/></d:error>");
    broken::xml("multistatus", &seeds, 12_000, |t| {
        if let Ok(m) = client::read_multistatus(t.as_bytes()) {
            for r in &m.responses {
                r.is_a(CALDAV, "calendar");
                r.may_write();
                r.holds_events();
                r.text(DAV, "displayname");
                r.href_in(DAV, "current-user-principal");
            }
        }
        client::error_names(t.as_bytes(), DAV, "valid-sync-token");
    });
    let seeds = [
        "HTTP/1.1 404 Not Found",
        "/cal/a%40b/%c5%a0.ics",
        "20261124T080000Z",
        "20261124",
    ];
    broken::text("status, path or time", &seeds, 25_000, |t| {
        status_code(t);
        href_path(t);
        xml::escape(t);
        if let Some(ms) = parse_utc(t) {
            client::utc(ms);
        }
    });
}

/// What a person's calendar program sends HomeSM's CalDAV server.
#[test]
fn requests() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let store = Memory::new("amy");
    store.add_calendar("fam", "Family", true);
    store.add_object("fam", "e1.ics", EVENT, true);
    let seeds = [
        "PROPFIND /dav/calendars/amy/ 1\n<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/><x:y xmlns:x=\"urn:x\"/></d:prop></d:propfind>",
        "REPORT /dav/calendars/amy/fam/ 1\n<c:calendar-query xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop><c:calendar-data><c:expand start=\"20260101T010000Z\" end=\"20270101T010000Z\"/></c:calendar-data></d:prop><c:filter><c:comp-filter name=\"VCALENDAR\"><c:time-range start=\"20261101T010000Z\"/></c:comp-filter></c:filter></c:calendar-query>",
        "REPORT /dav/calendars/amy/fam/ 1\n<c:calendar-multiget xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop><d:getetag/><c:calendar-data/></d:prop><d:href>/dav/calendars/amy/fam/e1.ics</d:href></c:calendar-multiget>",
        "REPORT /dav/calendars/amy/fam/ 1\n<d:sync-collection xmlns:d=\"DAV:\"><d:sync-token>http://homesm/sync/full-1</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>",
        "PROPPATCH /dav/calendars/amy/fam/ 0\n<d:propertyupdate xmlns:d=\"DAV:\"><d:set><d:prop><d:displayname>x</d:displayname></d:prop></d:set></d:propertyupdate>",
        "PUT /dav/calendars/amy/fam/e2.ics 0\nBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:e2\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    ];
    broken::xml("CalDAV request", &seeds, 12_000, |t| {
        let (head, body) = t.split_once('\n').unwrap_or((t, ""));
        let mut head = head.split(' ');
        let req = Req {
            method: head.next().unwrap_or("PROPFIND"),
            path: head.next().unwrap_or("/dav/"),
            depth: head.next(),
            if_match: head.next(),
            if_none_match: None,
            body: body.as_bytes(),
        };
        rt.block_on(handle(&store, req));
    });
}

/// An event as another person or a feed is served it.
#[test]
fn events_served() {
    broken::text("event", &[EVENT], 8_000, |t| {
        for level in [Level::Busy, Level::Titles, Level::Full] {
            let s = Serve {
                level,
                feed: false,
                alarms: true,
            };
            object(t, s);
        }
        let s = Serve {
            level: Level::Full,
            feed: true,
            alarms: false,
        };
        feed(t, Some("red"), [t], s);
    });
}
