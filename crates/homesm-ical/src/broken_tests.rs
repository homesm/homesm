//! Broken input never ends the module or the core: calendars and to-do
//! lists other programs wrote, damaged (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use homesm_base::time::{DAY, days_from_civil, parse_rfc3339};
use homesm_base::tz::TimeZone;

use crate::kept::{Options, Shown, When, Written};
use crate::{calendar, expand, ical, kept, todo};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const CALENDAR: &str = concat!(
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n",
    "BEGIN:VTIMEZONE\r\nTZID:Own\r\nX-LIC-LOCATION:Europe/London\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    "BEGIN:VEVENT\r\nUID:run@x\r\nDTSTART;TZID=Europe/London:20261123T073000\r\nDTEND;TZID=Europe/London:20261123T081500\r\n",
    "RRULE:FREQ=WEEKLY;BYDAY=MO,WE;INTERVAL=2;UNTIL=20270701T010000Z\r\nEXDATE;TZID=Europe/London:20261207T073000\r\n",
    "RDATE:20261211T090000Z\r\nSUMMARY:School run\\, late\r\n  and back\r\nLOCATION:Školska €\r\nGEO:51.50;-0.17\r\nCATEGORIES:Kids,School\r\n",
    "ORGANIZER:mailto:amy@example.org\r\nATTENDEE;CN=\"Bo; B\":mailto:bo@example.org\r\n",
    "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\n",
    "BEGIN:VEVENT\r\nUID:run@x\r\nRECURRENCE-ID;TZID=Europe/London:20261125T073000\r\nDTSTART;TZID=Own:20261125T090000\r\n",
    "DURATION:PT45M\r\nSUMMARY:Late\r\nSTATUS:TENTATIVE\r\nEND:VEVENT\r\n",
    "BEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20261126\r\nDURATION:P2D\r\nRRULE:FREQ=MONTHLY;BYDAY=-1FR;BYSETPOS=1;COUNT=12\r\nEND:VEVENT\r\n",
    "BEGIN:VEVENT\r\nUID:y\r\nDTSTART;VALUE=DATE:20240229\r\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29,-1\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
);

const TODOS: &str = concat!(
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:A1\r\nSUMMARY:Take the bins out\r\n",
    "DUE;TZID=America/New_York:20261110T190000\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nPRIORITY:5\r\n",
    "ATTENDEE;CN=Mia;PARTSTAT=COMPLETED:mailto:mia@example.org\r\nEND:VTODO\r\n",
    "BEGIN:VTODO\r\nUID:A2\r\nSUMMARY:Dentist €\r\nDTSTART;VALUE=DATE:20261101\r\nRRULE:FREQ=DAILY;UNTIL=20261201\r\n",
    "STATUS:COMPLETED\r\nLAST-MODIFIED:20261105T100000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
);

fn london() -> TimeZone {
    TimeZone::named("Europe/London").unwrap()
}

#[test]
fn calendars() {
    let tz = london();
    let now = parse_rfc3339("2026-11-24T11:00:00Z").unwrap();
    broken::text("calendar", &[CALENDAR], 1_200, |t| {
        if let Ok(r) = ical::read(t.as_bytes(), &tz, now) {
            calendar::values(&r.occurrences, now, &tz);
            calendar::moments(&r.occurrences, now - DAY, now + DAY, 30 * 60_000);
            calendar::next_change(&r.occurrences, now, &tz, 30 * 60_000);
        }
        let Ok((events, _)) = ical::events(t.as_bytes(), &tz) else {
            return;
        };
        for e in &events {
            expand::occurrences(e, &tz, now - DAY, now + 30 * DAY, &|d| d % 7 == 0, &mut 5_000);
            expand::days_of(e, &tz, e.start.instant(&tz), now + 30 * DAY, &mut 5_000);
        }
        let shown: Vec<Written> = events
            .iter()
            .zip([Shown::Full, Shown::Titles, Shown::Busy].into_iter().cycle())
            .map(|(event, shown)| Written {
                event,
                shown,
                skipped: &[],
            })
            .collect();
        let opts = Options {
            alarms: true,
            attendees: true,
        };
        kept::write_shown("Home", &shown, &tz, now, opts);
    });
}

#[test]
fn to_do_lists() {
    let tz = london();
    broken::text("to-do list", &[TODOS], 4_000, |t| {
        if let Ok((todos, _)) = todo::read(t.as_bytes(), &tz) {
            todo::write("Home", &todos, &tz, 0);
        }
    });
}

#[test]
fn rules_keys_and_places() {
    let seeds = [
        "FREQ=MONTHLY;BYDAY=1MO,-1FR;BYSETPOS=-1;INTERVAL=3;UNTIL=20271231",
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29;COUNT=4",
        "FREQ=WEEKLY;WKST=SU;BYDAY=TU,TH",
        "20261124T083000Z",
        "20261124",
        "51.50634,-0.16229",
    ];
    let day = days_from_civil(2026, 11, 24);
    broken::text("rule, key or place", &seeds, 12_000, |t| {
        if ical::rule_ok(t) {
            ical::next_day(t, day, day + 3);
        }
        if let Some(w) = kept::rid_of(t) {
            kept::rid(w);
        }
        kept::Point::parse(t);
    });
}

/// A series from the year 1 on that leaves many days out, and to-dos whose
/// repeats fall rarely or never: each is read in a moment.
#[test]
fn long_series_take_no_long_time() {
    let tz = london();
    let began = Instant::now();
    let mut series = String::from("BEGIN:VCALENDAR\r\n");
    let mut skip = String::new();
    for k in 0..900 {
        skip.push_str(&format!("EXDATE:20{:02}0101T0{}0000Z\r\n", k % 90, k % 10));
    }
    for k in 0..20 {
        series.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:{k}\r\nDTSTART:16000101T090000Z\r\nDURATION:P11000000D\r\nRRULE:FREQ=DAILY;COUNT=9999\r\n{skip}END:VEVENT\r\n"
        ));
    }
    series.push_str("END:VCALENDAR\r\n");
    ical::read(series.as_bytes(), &tz, 0).unwrap();
    let mut list = String::from("BEGIN:VCALENDAR\r\n");
    for k in 0..todo::MAX_TODOS {
        list.push_str(&format!(
            "BEGIN:VTODO\r\nUID:{k}\r\nSUMMARY:x\r\nDUE;VALUE=DATE:20240229\r\nRRULE:FREQ=DAILY;BYMONTH=2;BYMONTHDAY=29;COUNT=1000\r\nEND:VTODO\r\n"
        ));
    }
    list.push_str("END:VCALENDAR\r\n");
    let (todos, _) = todo::read(list.as_bytes(), &tz).unwrap();
    assert_eq!(todos.len(), todo::MAX_TODOS);
    assert_eq!(todos[0].due, Some(When::Day(days_from_civil(2024, 2, 29))));
    assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
}
