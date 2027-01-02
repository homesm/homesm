//! What an event's iCalendar carries as it is served to a person's phone
//! over CalDAV or in a calendar's feed, by the level it is served at
//! (docs/contracts/api.md, "Calendars kept in HomeSM", "Calendars on other
//! devices"): an allow-list of properties, never a list of what to take
//! out, so a property HomeSM does not know never reaches a level below
//! `full`.
//!
//! - **`titles`:** `UID`, `DTSTAMP`, `DTSTART`, `DTEND` or `DURATION`,
//!   `RRULE`, `RDATE`, `EXDATE`, `RECURRENCE-ID`, `SUMMARY`, `LOCATION`,
//!   `STATUS`, `TRANSP` and `SEQUENCE`.
//! - **`busy`:** the same without `LOCATION`, with `SUMMARY` "Busy" and
//!   `CLASS:PRIVATE`.
//! - **`full`:** everything the event was read with.
//! - **Never:** `X-HOMESM-ORIGIN` and `X-HOMESM-EVENT` (HomeSM's own
//!   record), and in a feed `ATTENDEE` and `ORGANIZER` at any level.
//! - **Alarms** only at `full`, and only for a person who takes reminders
//!   from the phone's calendar app (`alarms`): one who takes them from
//!   HomeSM gets none, so no reminder comes twice.
//!
//! The level here is already the item's: the calendar's for this person,
//! capped at `busy` for a private event of someone else (the core's one
//! level function decides it). A time zone the event names travels with it.

/// The level an event is served at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Busy,
    Titles,
    Full,
}

/// How an event is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serve {
    pub level: Level,
    /// In a feed, which never carries attendees or the organiser.
    pub feed: bool,
    /// The person takes reminders from the phone's calendar app.
    pub alarms: bool,
}

const TITLES: &[&str] = &[
    "UID",
    "DTSTAMP",
    "DTSTART",
    "DTEND",
    "DURATION",
    "RRULE",
    "RDATE",
    "EXDATE",
    "RECURRENCE-ID",
    "SUMMARY",
    "LOCATION",
    "STATUS",
    "TRANSP",
    "SEQUENCE",
];

fn name_of(line: &str) -> String {
    let end = line.find([';', ':']).unwrap_or(line.len());
    line[..end].trim().to_ascii_uppercase()
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix(' ').or_else(|| raw.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
            }
        } else if !raw.is_empty() {
            lines.push(raw.to_owned());
        }
    }
    lines
}

fn fold(out: &mut String, line: &str) {
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
}

/// The components of an object as served: its time zones whole, and each
/// event (and override) with what its level allows.
fn served_parts(ics: &str, s: Serve) -> (Vec<String>, Vec<String>) {
    let mut zones: Vec<String> = Vec::new();
    let mut events: Vec<String> = Vec::new();
    // The open components, outermost first.
    let mut stack: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut zone = String::new();
    let mut alarm_ok = false;
    for line in unfold(ics) {
        let name = name_of(&line);
        let value = line
            .split_once(':')
            .map(|(_, v)| v.trim().to_ascii_uppercase())
            .unwrap_or_default();
        if name == "BEGIN" {
            stack.push(value.clone());
            match (stack.len(), value.as_str()) {
                (2, "VEVENT") => {
                    cur.clear();
                    fold(&mut cur, "BEGIN:VEVENT");
                }
                (2, "VTIMEZONE") => {
                    zone.clear();
                    fold(&mut zone, &line);
                }
                (n, "VALARM") if n >= 3 && stack.get(1).is_some_and(|c| c == "VEVENT") => {
                    alarm_ok = s.level == Level::Full && s.alarms;
                    if alarm_ok {
                        fold(&mut cur, &line);
                    }
                }
                (n, _) if n >= 3 && stack.get(1).is_some_and(|c| c == "VTIMEZONE") => fold(&mut zone, &line),
                (n, _) if n >= 3 && stack.get(1).is_some_and(|c| c == "VEVENT") && s.level == Level::Full => {
                    fold(&mut cur, &line)
                }
                _ => {}
            }
            continue;
        }
        if name == "END" {
            let top = stack.pop().unwrap_or_default();
            match (stack.len(), top.as_str()) {
                (1, "VEVENT") => {
                    if s.level == Level::Busy {
                        fold(&mut cur, "CLASS:PRIVATE");
                    }
                    fold(&mut cur, "END:VEVENT");
                    events.push(std::mem::take(&mut cur));
                }
                (1, "VTIMEZONE") => {
                    fold(&mut zone, &line);
                    zones.push(std::mem::take(&mut zone));
                }
                (n, "VALARM") if n >= 2 => {
                    if alarm_ok {
                        fold(&mut cur, &line);
                    }
                    alarm_ok = false;
                }
                (n, _) if n >= 2 && stack.get(1).is_some_and(|c| c == "VTIMEZONE") => fold(&mut zone, &line),
                (n, _) if n >= 2 && stack.get(1).is_some_and(|c| c == "VEVENT") && s.level == Level::Full => {
                    fold(&mut cur, &line)
                }
                _ => {}
            }
            continue;
        }
        match stack.len() {
            n if n >= 2 && stack.get(1).is_some_and(|c| c == "VTIMEZONE") => fold(&mut zone, &line),
            2 if stack.get(1).is_some_and(|c| c == "VEVENT") => {
                if name == "X-HOMESM-ORIGIN" || name == "X-HOMESM-EVENT" {
                    continue;
                }
                if s.feed && (name == "ATTENDEE" || name == "ORGANIZER") {
                    continue;
                }
                match s.level {
                    Level::Full => fold(&mut cur, &line),
                    Level::Titles if TITLES.contains(&name.as_str()) => fold(&mut cur, &line),
                    Level::Busy if name == "SUMMARY" => fold(&mut cur, "SUMMARY:Busy"),
                    Level::Busy if name != "LOCATION" && TITLES.contains(&name.as_str()) => {
                        fold(&mut cur, &line)
                    }
                    _ => {}
                }
            }
            n if n >= 3 && alarm_ok => fold(&mut cur, &line),
            n if n >= 3 && stack.get(1).is_some_and(|c| c == "VEVENT") && s.level == Level::Full => {
                fold(&mut cur, &line)
            }
            _ => {}
        }
    }
    (zones, events)
}

/// One object (an event with its overrides) as served.
pub fn object(ics: &str, s: Serve) -> String {
    let (zones, events) = served_parts(ics, s);
    let mut out = String::new();
    fold(&mut out, "BEGIN:VCALENDAR");
    fold(&mut out, "VERSION:2.0");
    fold(&mut out, "PRODID:-//HomeSM//calendar//EN");
    for z in zones {
        out.push_str(&z);
    }
    for e in events {
        out.push_str(&e);
    }
    fold(&mut out, "END:VCALENDAR");
    out
}

/// Text escaped for an iCalendar property.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// A calendar's feed: its name, its colour (a CSS colour) and how often to
/// read it again (RFC 7986's `NAME`, `COLOR`, `REFRESH-INTERVAL`, an hour),
/// and every object served at the feed's level, each time zone once.
pub fn feed<'a>(
    name: &str,
    colour: Option<&str>,
    objects: impl IntoIterator<Item = &'a str>,
    s: Serve,
) -> String {
    let s = Serve { feed: true, ..s };
    let mut out = String::new();
    fold(&mut out, "BEGIN:VCALENDAR");
    fold(&mut out, "VERSION:2.0");
    fold(&mut out, "PRODID:-//HomeSM//calendar//EN");
    fold(&mut out, &format!("NAME:{}", escape(name)));
    fold(&mut out, &format!("X-WR-CALNAME:{}", escape(name)));
    if let Some(c) = colour {
        fold(&mut out, &format!("COLOR:{}", escape(c)));
    }
    fold(&mut out, "REFRESH-INTERVAL;VALUE=DURATION:PT1H");
    let mut zones: Vec<String> = Vec::new();
    let mut events: Vec<String> = Vec::new();
    for o in objects {
        let (z, e) = served_parts(o, s);
        for x in z {
            if !zones.contains(&x) {
                zones.push(x);
            }
        }
        events.extend(e);
    }
    for z in zones {
        out.push_str(&z);
    }
    for e in events {
        out.push_str(&e);
    }
    fold(&mut out, "END:VCALENDAR");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/London\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:c1@homesm\r\nDTSTAMP:20261124T080000Z\r\nDTSTART;TZID=Europe/London:20261126T150000\r\nDTEND;TZID=Europe/London:20261126T160000\r\nSUMMARY:CANARY-7f3 clinic\r\nLOCATION:CANARY-7f3 street\r\nDESCRIPTION:CANARY-7f3 notes\r\nCATEGORIES:CANARY-7f3\r\nCLASS:PRIVATE\r\nATTENDEE:mailto:canary-7f3@example.org\r\nORGANIZER:mailto:canary-7f3@example.org\r\nX-HOMESM-ORIGIN:rule:CANARY-7f3\r\nX-HOMESM-EVENT:CANARY-7f3@homesm\r\nX-SOMETHING-ELSE:CANARY-7f3\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:CANARY-7f3 alarm\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn served(level: Level, feed: bool, alarms: bool) -> String {
        object(CANARY, Serve { level, feed, alarms })
    }

    #[test]
    fn canary_caldav_busy_carries_no_text_of_the_event() {
        let out = served(Level::Busy, false, true);
        assert!(!out.contains("CANARY"), "{out}");
        assert!(
            out.contains("SUMMARY:Busy") && out.contains("CLASS:PRIVATE"),
            "{out}"
        );
        assert!(
            out.contains("DTSTART;TZID=Europe/London:20261126T150000") && out.contains("TZID:Europe/London")
        );
        assert!(!out.contains("VALARM") && !out.contains("LOCATION"));
    }

    #[test]
    fn canary_caldav_titles_carries_title_and_place_alone() {
        let out = served(Level::Titles, false, true);
        assert!(out.contains("SUMMARY:CANARY-7f3 clinic") && out.contains("LOCATION:CANARY-7f3 street"));
        for gone in [
            "notes",
            "ATTENDEE",
            "ORGANIZER",
            "CATEGORIES",
            "X-SOMETHING",
            "alarm",
            "X-HOMESM",
        ] {
            assert!(!out.contains(gone), "{gone} at titles: {out}");
        }
    }

    #[test]
    fn canary_caldav_full_keeps_all_but_homesms_own_record() {
        let out = served(Level::Full, false, true);
        assert!(
            out.contains("DESCRIPTION:CANARY-7f3 notes")
                && out.contains("ATTENDEE")
                && out.contains("X-SOMETHING-ELSE")
        );
        assert!(
            out.contains("BEGIN:VALARM"),
            "alarms for one who takes them from the phone"
        );
        assert!(!out.contains("X-HOMESM"), "{out}");
        let from_homesm = served(Level::Full, false, false);
        assert!(
            !from_homesm.contains("VALARM"),
            "no alarm for one who takes reminders from HomeSM"
        );
    }

    #[test]
    fn canary_feed_never_carries_attendees_and_names_itself() {
        let out = feed(
            "Family",
            Some("#2E7D32"),
            [CANARY],
            Serve {
                level: Level::Full,
                feed: false,
                alarms: false,
            },
        );
        assert!(
            !out.contains("ATTENDEE") && !out.contains("ORGANIZER") && !out.contains("X-HOMESM"),
            "{out}"
        );
        assert!(
            out.contains("NAME:Family")
                && out.contains("COLOR:#2E7D32")
                && out.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H")
        );
        let busy = feed(
            "Family",
            None,
            [CANARY, CANARY],
            Serve {
                level: Level::Busy,
                feed: true,
                alarms: false,
            },
        );
        assert!(!busy.contains("CANARY"), "{busy}");
        assert_eq!(busy.matches("BEGIN:VTIMEZONE").count(), 1, "each zone once");
        assert_eq!(busy.matches("BEGIN:VEVENT").count(), 2);
    }

    #[test]
    fn canary_caldav_a_level_change_changes_the_etag() {
        let a = crate::etag(served(Level::Full, false, false).as_bytes());
        let b = crate::etag(served(Level::Titles, false, false).as_bytes());
        assert_ne!(a, b, "a phone sees the level change");
    }
}
