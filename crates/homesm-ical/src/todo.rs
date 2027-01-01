//! To-dos in iCalendar (RFC 5545, `VTODO`): a list's items written out for
//! other programs (Apple's Reminders, Thunderbird, Nextcloud's Tasks), and
//! read in from a file one of them wrote. A to-do has its summary, a due
//! date or time, how it repeats (`RRULE`), the notes (`DESCRIPTION`), its
//! priority, the people it is for as attendees (`ATTENDEE` with their name
//! as `CN`, and `PARTSTAT=COMPLETED` for one who has done their part), and
//! when it was done (`STATUS:COMPLETED` with `COMPLETED`). What iCalendar
//! cannot say, a repeat that counts from the day it was done, is HomeSM's
//! own `X-HOMESM-AFTER-DONE`, which other programs pass over and read as a
//! repeat by the calendar.
//!
//! Every limit is written down: the to-dos read from one file, the people
//! of one, the characters of a summary, and the times counted to turn a
//! repeat's `COUNT` into its last day.

use homesm_base::time::{civil_from_days, parse_rfc3339};
use homesm_base::tz::TimeZone;

use crate::ical::{self, Ctx, Stamp};
use crate::kept::{When, escape, line, stamp, utc};

/// To-dos read from one file; more are left out.
pub const MAX_TODOS: usize = 2_000;
/// Characters of a to-do's summary kept: an item's text.
pub const MAX_SUMMARY: usize = 200;
/// People one to-do names.
pub const MAX_ATTENDEES: usize = 10;
/// Times a repeat's `COUNT` is followed to find its last day.
const MAX_COUNT: u32 = 1_000;
/// Steps the `COUNT`s of one file may take in all; the rule of a to-do
/// after that is left off.
const COUNT_STEPS: usize = 10 * ical::MAX_STEPS;
/// HomeSM's own property: it repeats that long after it was done.
const AFTER_DONE: &str = "X-HOMESM-AFTER-DONE";

/// A person a to-do is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    /// Their name (`CN`), when given.
    pub name: Option<String>,
    /// Their calendar address as written: `mailto:…`, `urn:…`.
    pub address: String,
    /// They have done their part (`PARTSTAT=COMPLETED`).
    pub completed: bool,
}

/// One to-do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Todo {
    pub uid: String,
    pub summary: String,
    pub due: Option<When>,
    /// An `RRULE`, by the calendar from its due date; a `COUNT` read in is
    /// turned into the day of its last time (`UNTIL`).
    pub repeat: Option<String>,
    /// It repeats that long after it was done, which `RRULE` cannot say.
    pub after_done: bool,
    pub notes: Option<String>,
    /// `PRIORITY`: 1 the highest to 9 the lowest; 0, not given.
    pub priority: u8,
    pub attendees: Vec<Attendee>,
    /// When it was done.
    pub completed: Option<i64>,
    pub created: Option<i64>,
    pub changed: Option<i64>,
}

impl Todo {
    /// High priority, as RFC 5545 counts it: 1 to 4.
    pub fn is_high(&self) -> bool {
        (1..=4).contains(&self.priority)
    }
}

// ------------------------------------------------------------------ writing

/// A parameter's value in quotes, which may not hold a quote itself.
fn quoted(s: &str) -> String {
    let clean: String = s.chars().filter(|c| *c != '"' && !c.is_control()).collect();
    format!("\"{clean}\"")
}

/// To-dos as an iCalendar file: `VCALENDAR` with the zone's `VTIMEZONE`
/// and one `VTODO` each, in the order given. A due time is in the zone; a
/// to-do that repeats starts (`DTSTART`) when it is due, as RFC 5545 asks.
pub fn write(name: &str, todos: &[Todo], tz: &TimeZone, now: i64) -> String {
    let mut out = String::new();
    let vtz = tz.vtimezone();
    line(&mut out, "BEGIN:VCALENDAR");
    line(&mut out, "VERSION:2.0");
    line(&mut out, "PRODID:-//HomeSM//HomeSM//EN");
    line(&mut out, "CALSCALE:GREGORIAN");
    line(&mut out, &format!("X-WR-CALNAME:{}", escape(name)));
    if let Some(v) = &vtz {
        line(&mut out, &format!("X-WR-TIMEZONE:{}", tz.name));
        out.push_str(v);
    }
    let zoned = vtz.is_some();
    let stamped = utc(now);
    for t in todos {
        line(&mut out, "BEGIN:VTODO");
        line(&mut out, &format!("UID:{}", escape(&t.uid)));
        line(&mut out, &format!("DTSTAMP:{stamped}"));
        if let Some(c) = t.created {
            line(&mut out, &format!("CREATED:{}", utc(c)));
        }
        if let Some(c) = t.changed {
            line(&mut out, &format!("LAST-MODIFIED:{}", utc(c)));
        }
        line(&mut out, &format!("SUMMARY:{}", escape(&t.summary)));
        if let Some(n) = t.notes.as_deref().filter(|n| !n.is_empty()) {
            line(&mut out, &format!("DESCRIPTION:{}", escape(n)));
        }
        if let Some(d) = t.due {
            if t.repeat.is_some() {
                line(&mut out, &stamp("DTSTART", d, tz, zoned));
            }
            line(&mut out, &stamp("DUE", d, tz, zoned));
        }
        if let Some(r) = &t.repeat {
            line(&mut out, &format!("RRULE:{r}"));
            if t.after_done {
                line(&mut out, &format!("{AFTER_DONE}:TRUE"));
            }
        }
        if t.priority > 0 {
            line(&mut out, &format!("PRIORITY:{}", t.priority.min(9)));
        }
        for a in &t.attendees {
            let mut p = String::from("ATTENDEE");
            if let Some(n) = &a.name {
                p.push_str(&format!(";CN={}", quoted(n)));
            }
            p.push_str(";CUTYPE=INDIVIDUAL");
            if a.completed {
                p.push_str(";PARTSTAT=COMPLETED");
            }
            p.push(':');
            p.push_str(&a.address);
            line(&mut out, &p);
        }
        match t.completed {
            Some(c) => {
                line(&mut out, "STATUS:COMPLETED");
                line(&mut out, &format!("COMPLETED:{}", utc(c)));
                line(&mut out, "PERCENT-COMPLETE:100");
            }
            None => line(&mut out, "STATUS:NEEDS-ACTION"),
        }
        line(&mut out, "END:VTODO");
    }
    line(&mut out, "END:VCALENDAR");
    out
}

// ------------------------------------------------------------------ reading

/// A to-do as it is read, before its rule is settled.
#[derive(Default)]
struct Raw {
    todo: Todo,
    start: Option<Stamp>,
    due: Option<Stamp>,
    status_done: bool,
    cancelled: bool,
    count: Option<u32>,
}

/// An instant in UTC as iCalendar writes it: `20261110T080000Z`.
fn utc_instant(v: &str) -> Option<i64> {
    let v = v.trim();
    let b = v.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let s = format!(
        "{}-{}-{}T{}:{}:{}Z",
        v.get(0..4)?,
        v.get(4..6)?,
        v.get(6..8)?,
        v.get(9..11)?,
        v.get(11..13)?,
        v.get(13..15)?
    );
    parse_rfc3339(&s)
}

/// A rule without its `COUNT`, ended on `day` instead (`UNTIL`), unless it
/// has an `UNTIL` already.
fn until_instead(rule: &str, day: Option<i64>) -> String {
    let parts: Vec<&str> = rule
        .split(';')
        .filter(|p| {
            !p.split_once('=')
                .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("COUNT"))
        })
        .collect();
    let has_until = parts.iter().any(|p| {
        p.split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("UNTIL"))
    });
    let mut out = parts.join(";");
    if let (Some(d), false) = (day, has_until) {
        let (y, m, dd) = civil_from_days(d);
        out.push_str(&format!(";UNTIL={y:04}{m:02}{dd:02}"));
    }
    out
}

/// An attendee: `ATTENDEE;CN="Amy Brown";PARTSTAT=COMPLETED:mailto:amy@…`.
fn attendee(p: &ical::Prop) -> Attendee {
    Attendee {
        name: p
            .param("CN")
            .map(|n| ical::one_line(n, 100))
            .filter(|n| !n.is_empty()),
        address: p.value.trim().chars().take(256).collect(),
        completed: p
            .param("PARTSTAT")
            .is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED")),
    }
}

/// The `VTODO`s of a calendar file another program wrote: each with its
/// summary (cut at [`MAX_SUMMARY`] characters), its due date or time (else
/// its start, for one that repeats), its rule when it is one the reader
/// expands (a `COUNT` turned into its last day; another rule is left off),
/// its notes, priority and attendees, and when it was done. Cancelled ones
/// are not read. At most [`MAX_TODOS`]; the number left out comes second.
pub fn read(body: &[u8], home: &TimeZone) -> Result<(Vec<Todo>, usize), String> {
    let text = ical::calendar_text(body)?;
    let mut ctx = Ctx::new(home);
    let mut raws: Vec<Raw> = Vec::new();
    let mut left_out = 0usize;
    let mut cur: Option<Raw> = None;
    let mut nested = 0usize;
    ical::each_line(&text, |l| {
        let Some(p) = ical::prop(l) else { return };
        let name = p.name.as_str();
        let Some(raw) = cur.as_mut() else {
            if name == "BEGIN" && p.value.trim().eq_ignore_ascii_case("VTODO") {
                cur = Some(Raw::default());
                nested = 0;
            }
            return;
        };
        match name {
            "BEGIN" => nested += 1,
            "END" if nested > 0 => nested -= 1,
            "END" => {
                if let Some(r) = cur.take() {
                    if raws.len() >= MAX_TODOS {
                        left_out += 1;
                    } else {
                        raws.push(r);
                    }
                }
            }
            _ if nested > 0 => {}
            "UID" => raw.todo.uid = p.value.trim().chars().take(256).collect(),
            "SUMMARY" => raw.todo.summary = ical::one_line(p.value, MAX_SUMMARY),
            "DESCRIPTION" => raw.todo.notes = Some(ical::notes(p.value)).filter(|n| !n.is_empty()),
            "DUE" => raw.due = ical::stamp_of(&p, &mut ctx),
            "DTSTART" => raw.start = ical::stamp_of(&p, &mut ctx),
            "RRULE" => {
                let r: String = p.value.trim().chars().take(1024).collect();
                raw.count = r.split(';').find_map(|x| {
                    let (k, v) = x.split_once('=')?;
                    k.trim()
                        .eq_ignore_ascii_case("COUNT")
                        .then(|| v.trim().parse::<u32>().ok())
                        .flatten()
                });
                raw.todo.repeat = Some(r);
            }
            AFTER_DONE => raw.todo.after_done = p.value.trim().eq_ignore_ascii_case("TRUE"),
            "PRIORITY" => {
                raw.todo.priority = p.value.trim().parse::<u8>().ok().filter(|n| *n <= 9).unwrap_or(0)
            }
            "ATTENDEE" if raw.todo.attendees.len() < MAX_ATTENDEES => raw.todo.attendees.push(attendee(&p)),
            "STATUS" => {
                let s = p.value.trim();
                raw.status_done = s.eq_ignore_ascii_case("COMPLETED");
                raw.cancelled = s.eq_ignore_ascii_case("CANCELLED");
            }
            "COMPLETED" => raw.todo.completed = utc_instant(p.value),
            "CREATED" => raw.todo.created = utc_instant(p.value),
            "LAST-MODIFIED" => raw.todo.changed = utc_instant(p.value),
            _ => {}
        }
    });
    let mut out = Vec::with_capacity(raws.len());
    let mut steps = COUNT_STEPS;
    for mut r in raws {
        if r.cancelled {
            continue;
        }
        let when = |s: &Stamp| match s.secs {
            None => When::Day(s.day),
            Some(_) => When::At(ctx.instant(s)),
        };
        // A to-do that repeats without a due date is due when it starts.
        let due = r.due.or(r.start.filter(|_| r.todo.repeat.is_some()));
        r.todo.due = due.as_ref().map(when);
        r.todo.repeat = r.todo.repeat.take().and_then(|rule| {
            let rule = match r.count {
                Some(n) => {
                    let last = match due {
                        Some(d) => Some(ical::nth_day(&rule, d.day, n.min(MAX_COUNT), &mut steps)?),
                        None => None,
                    };
                    until_instead(&rule, last)
                }
                None => rule,
            };
            ical::rule_ok(&rule).then_some(rule)
        });
        if r.todo.completed.is_none() && r.status_done {
            r.todo.completed = Some(r.todo.changed.or(r.todo.created).unwrap_or(0));
        }
        out.push(r.todo);
    }
    Ok((out, left_out))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::days_from_civil;

    fn lj() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    #[test]
    fn to_dos_written_out_read_back() {
        let tz = lj();
        let todos = vec![
            Todo {
                uid: "i_1@homesm".into(),
                summary: "Water the plants; the big ones, too".into(),
                due: Some(When::Day(days_from_civil(2026, 11, 16))),
                repeat: Some("FREQ=WEEKLY;BYDAY=MO".into()),
                notes: Some("Not the cactus\nTwice a week in summer".into()),
                priority: 1,
                attendees: vec![
                    Attendee {
                        name: Some("Amy Brown".into()),
                        address: "urn:homesm:person:u_amy".into(),
                        completed: true,
                    },
                    Attendee {
                        name: Some("Bo".into()),
                        address: "urn:homesm:person:u_bo".into(),
                        completed: false,
                    },
                ],
                created: Some(at("2026-11-01T11:00:00Z")),
                changed: Some(at("2026-11-10T11:00:00Z")),
                ..Todo::default()
            },
            Todo {
                uid: "i_2@homesm".into(),
                summary: "Call the plumber".into(),
                due: Some(When::At(at("2026-11-12T17:00:00Z"))),
                completed: Some(at("2026-11-12T16:00:00Z")),
                ..Todo::default()
            },
            Todo {
                uid: "i_3@homesm".into(),
                summary: "Descale the kettle".into(),
                due: Some(When::Day(days_from_civil(2026, 12, 1))),
                repeat: Some("FREQ=WEEKLY;INTERVAL=2".into()),
                after_done: true,
                ..Todo::default()
            },
        ];
        let text = write("Jobs", &todos, &tz, at("2026-11-12T09:00:00Z"));
        assert!(text.contains("BEGIN:VTIMEZONE\r\nTZID:Europe/London\r\n"));
        assert!(text.contains("SUMMARY:Water the plants\\; the big ones\\, too\r\n"));
        assert!(text.contains("DTSTART;VALUE=DATE:20261116\r\nDUE;VALUE=DATE:20261116\r\n"));
        assert!(text.contains("DUE;TZID=Europe/London:20261112T170000\r\n"));
        assert!(text.replace("\r\n ", "").contains(
            "ATTENDEE;CN=\"Amy Brown\";CUTYPE=INDIVIDUAL;PARTSTAT=COMPLETED:urn:homesm:person:u_amy\r\n"
        ));
        assert!(text.contains("STATUS:COMPLETED\r\nCOMPLETED:20261112T160000Z\r\n"));
        assert!(text.contains("PRIORITY:1\r\n"));
        assert!(text.contains("X-HOMESM-AFTER-DONE:TRUE\r\n"));
        assert!(text.lines().all(|l| l.len() <= 76));
        // No event in it: a calendar reads nothing.
        assert!(
            crate::ical::read(text.as_bytes(), &tz, at("2026-11-12T09:00:00Z"))
                .unwrap()
                .occurrences
                .is_empty()
        );
        let (back, left_out) = read(text.as_bytes(), &tz).unwrap();
        assert_eq!(left_out, 0);
        assert_eq!(back, todos);
    }

    #[test]
    fn what_other_programs_write_reads() {
        let tz = lj();
        let body = concat!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//Reminders//EN\r\n",
            // A due time in another zone, an alarm inside, a count of times.
            "BEGIN:VTODO\r\nUID:A1\r\nSUMMARY:Take the bins out\r\nDTSTART;TZID=America/New_York:20261110T190000\r\n",
            "DUE;TZID=America/New_York:20261110T190000\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nPRIORITY:5\r\n",
            "BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nSUMMARY:Alarm\r\nEND:VALARM\r\nEND:VTODO\r\n",
            // Done without COMPLETED; a start but no due date and no repeat.
            "BEGIN:VTODO\r\nUID:A2\r\nSUMMARY:Book the dentist\r\nDTSTART;VALUE=DATE:20261101\r\n",
            "STATUS:COMPLETED\r\nLAST-MODIFIED:20261105T100000Z\r\nEND:VTODO\r\n",
            // Cancelled: not read. A rule this reader does not expand: left off.
            "BEGIN:VTODO\r\nUID:A3\r\nSUMMARY:Gone\r\nSTATUS:CANCELLED\r\nEND:VTODO\r\n",
            "BEGIN:VTODO\r\nUID:A4\r\nSUMMARY:Hourly\r\nDUE:20261110T090000Z\r\nRRULE:FREQ=HOURLY\r\n",
            "ATTENDEE;CN=Mia:mailto:mia@example.org\r\nEND:VTODO\r\n",
            "BEGIN:VEVENT\r\nUID:E1\r\nSUMMARY:An event\r\nDTSTART:20261110T090000Z\r\nEND:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );
        let (todos, left_out) = read(body.as_bytes(), &tz).unwrap();
        assert_eq!(left_out, 0);
        assert_eq!(
            todos.iter().map(|t| t.summary.as_str()).collect::<Vec<_>>(),
            ["Take the bins out", "Book the dentist", "Hourly"]
        );
        let bins = &todos[0];
        assert_eq!(bins.due, Some(When::At(at("2026-11-11T00:00:00Z"))));
        // 10, 17 and 24 November: the third time is its last.
        assert_eq!(bins.repeat.as_deref(), Some("FREQ=WEEKLY;UNTIL=20261124"));
        assert!(!bins.is_high());
        let dentist = &todos[1];
        assert_eq!(dentist.due, None);
        assert_eq!(dentist.repeat, None);
        assert_eq!(dentist.completed, Some(at("2026-11-05T10:00:00Z")));
        let hourly = &todos[2];
        assert_eq!(hourly.repeat, None);
        assert_eq!(hourly.attendees[0].name.as_deref(), Some("Mia"));
        assert_eq!(hourly.attendees[0].address, "mailto:mia@example.org");
        assert!(read(b"milk\nbread\n", &tz).is_err());
    }

    #[test]
    fn many_to_dos_are_cut_at_the_limit() {
        let mut body = String::from("BEGIN:VCALENDAR\r\n");
        for i in 0..MAX_TODOS + 5 {
            body.push_str(&format!(
                "BEGIN:VTODO\r\nUID:{i}\r\nSUMMARY:Item {i}\r\nEND:VTODO\r\n"
            ));
        }
        body.push_str("END:VCALENDAR\r\n");
        let (todos, left_out) = read(body.as_bytes(), &lj()).unwrap();
        assert_eq!((todos.len(), left_out), (MAX_TODOS, 5));
        let long = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nSUMMARY:{}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
            "x".repeat(300)
        );
        let (todos, _) = read(long.as_bytes(), &lj()).unwrap();
        assert_eq!(todos[0].summary.chars().count(), MAX_SUMMARY);
    }
}
