//! Broken input never ends the module: events as calendar servers, Google
//! and Microsoft send them, and calendars behind a link, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_base::time::{DAY, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::{Value, json};

use crate::fields::{self, Change, Fields, When};
use crate::{caldav, google, graph, ics, link};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Own\r\nX-LIC-LOCATION:Europe/London\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:run@x\r\nDTSTART;TZID=Europe/London:20261123T073000\r\nDTEND;TZID=Europe/London:20261123T081500\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE;COUNT=20\r\nEXDATE;TZID=Europe/London:20261202T073000\r\nSUMMARY:School run €\r\nORGANIZER:mailto:amy@example.org\r\nATTENDEE;PARTSTAT=DECLINED:mailto:bo@example.org\r\nCATEGORIES:Kids\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:run@x\r\nRECURRENCE-ID;TZID=Europe/London:20261125T073000\r\nDTSTART;TZID=Europe/London:20261125T090000\r\nDTEND;TZID=Europe/London:20261125T094500\r\nSUMMARY:School run (late)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

fn london() -> TimeZone {
    TimeZone::named("Europe/London").unwrap()
}

fn day() -> i64 {
    parse_rfc3339("2026-11-23T01:00:00Z").unwrap()
}

/// What a person changes on what the account holds: the rest of a series
/// from a day on, moved by an hour.
fn changed(theirs: &Fields, tz: &TimeZone) {
    let change = Change {
        starts: Some(When::At(day() + DAY)),
        ends: Some(When::At(day() + DAY + 3_600_000)),
        ..Change::default()
    };
    for key in ["20261130T073000Z", "20261130"] {
        fields::rest_of(theirs, &change, key, tz);
    }
    let moved = Change {
        moved: Some((day(), day() + 3_600_000)),
        ..change.clone()
    };
    moved.resolved(theirs, tz);
    fields::merge(&Fields::default(), theirs, &change);
}

#[test]
fn a_servers_events() {
    let tz = london();
    broken::text("event", &[SERIES], 900, |t| {
        let _ = link::items(t);
        let Ok(mut c) = ics::parse(t) else { return };
        ics::occurrences(
            &c,
            &tz,
            &["mailto:amy@example.org".into()],
            day(),
            day() + 20 * DAY,
        );
        for ev in c.events() {
            let f = ics::fields_of(ev, &tz, &[]);
            let _ = graph::change_json(&Change::whole(&f), &f, "Europe/London");
            google::change_json(&Change::whole(&f), &f, "Europe/London");
            changed(&f, &tz);
        }
        for o in ics::take_overrides_from(&mut c, "20261123", &tz) {
            ics::moved_override(o, "new", &|w| fields::moved_with(&tz, When::At(0), w, w), &tz);
        }
        if let Some(ev) = c.children.first_mut() {
            let _ = ics::end_series(ev, "20261130T073000Z");
        }
        ics::uid(&c);
        c.write();
    });
}

#[test]
fn googles_events() {
    let tz = london();
    let seed = json!([
        {"id": "run1", "status": "confirmed", "summary": "School run €",
            "start": {"dateTime": "2026-11-23T07:30:00+00:00", "timeZone": "Europe/London"},
            "end": {"dateTime": "2026-11-23T08:15:00+00:00", "timeZone": "Europe/London"},
            "attendees": [{"email": "amy@example.org", "self": true, "responseStatus": "declined"}],
            "reminders": {"overrides": [{"method": "popup", "minutes": 10}]},
            "recurrence": ["RRULE:FREQ=DAILY;COUNT=5", "EXDATE;TZID=Europe/London:20261125T073000"]},
        {"id": "run1_1", "recurringEventId": "run1", "status": "confirmed",
            "originalStartTime": {"dateTime": "2026-11-24T07:30:00+00:00"},
            "start": {"dateTime": "2026-11-24T09:00:00+00:00"}, "end": {"dateTime": "2026-11-24T09:45:00+00:00"}},
        {"id": "a", "start": {"date": "2026-11-24"}, "end": {"date": "2026-11-25"}, "recurrence": ["RRULE:FREQ=WEEKLY"]}
    ])
    .to_string();
    broken::json("Google's events", &[seed], 1_200, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        google::read_list(&v);
        let items: Vec<&Value> = v.as_array().into_iter().flatten().collect();
        google::occurrences(&items, &tz, "amy@example.org", day(), day() + 10 * DAY);
        for i in items {
            google::event_key(i);
            google::before_window(i, &tz, day());
            changed(&google::fields(i, &tz, "amy@example.org"), &tz);
        }
    });
}

#[test]
fn microsofts_events() {
    let tz = london();
    let own = ["mailto:amy@outlook.com".to_owned()];
    let seed = json!([
        {"id": "AAMk1", "type": "exception", "seriesMasterId": "AAMk0", "subject": "Lunch €",
            "start": {"dateTime": "2026-11-26T11:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-11-26T12:00:00.0000000", "timeZone": "UTC"},
            "originalStart": "2026-11-26T12:00:00Z", "isOrganizer": false, "isReminderOn": true, "reminderMinutesBeforeStart": 15,
            "attendees": [{"emailAddress": {"address": "boss@contoso.com"}}]},
        {"id": "AAMk0", "type": "seriesMaster", "isAllDay": true,
            "start": {"dateTime": "2026-11-26T00:00:00.0000000"}, "end": {"dateTime": "2026-11-27T00:00:00.0000000"},
            "recurrence": {"pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["monday", "sunday"]},
                "range": {"type": "endDate", "startDate": "2026-11-23", "endDate": "2027-01-31", "recurrenceTimeZone": "W. Europe Standard Time"}},
            "cancelledOccurrences": ["OID.AAMk0.2027-06-01"],
            "exceptionOccurrences": [{"originalStart": "2026-11-30T01:00:00Z"}]}
    ])
    .to_string();
    broken::json("Microsoft's events", &[seed], 8_000, |t| {
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            return;
        };
        graph::read_list(&v, &own);
        graph::own_addresses(&v);
        for i in v.as_array().into_iter().flatten() {
            graph::occurrence(i, &own, &tz, day(), day() + 10 * DAY);
            graph::event_key(i);
            graph::master_id(i);
            graph::changed_of(i);
            graph::original_start(i);
            let zone = graph::recurrence_zone(i, &tz);
            if let Some((first, last)) = graph::series_days(i) {
                zone.at_day_time(first, 0);
                graph::ended_before(i, first);
                graph::moved_recurrence(i, 3, first);
                graph::rest_recurrence(i, first, last, -3);
            }
            graph::fields(i, &own);
        }
    });
}

#[test]
fn keys_rules_and_addresses() {
    let tz = london();
    let seeds = [
        "20261124T083000Z",
        "20261124",
        "2026-11-24",
        "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;UNTIL=20270101T010000Z",
        "FREQ=MONTHLY;BYMONTHDAY=5;COUNT=3",
        "https://cal.example.org/dav/amy/a%40b.ics?x=1",
        "e1~20261124T083000Z",
    ];
    broken::text("key, rule or address", &seeds, 25_000, |t| {
        if let Some(w) = fields::key_when(t) {
            fields::start_key(w);
            fields::moved_with(&tz, When::At(day()), w, w);
        }
        let _ = fields::occurrence_key("e1", t);
        if let Some(d) = fields::day_of(t) {
            graph::date_text(d);
            tz.at_day_time(d, 0);
        }
        graph::recurrence(t, day() / DAY, "Europe/London");
        caldav::canonical(t);
        caldav::absolute("https://cal.example.org/dav/", t);
        ics::prop(t);
        ics::unescape(t);
        ics::zone_of(t);
    });
}
