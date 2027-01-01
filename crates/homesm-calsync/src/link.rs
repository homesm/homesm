//! A calendar read from its shared iCalendar address (Outlook's published
//! calendar, a school's, the bins'): read only, asked with its `ETag` and
//! `Last-Modified` so that an unchanged calendar costs one small answer,
//! its events told apart by their UID.

use std::collections::HashMap;

use homesm_modkit::https::{Client, Request};
use sha2::{Digest, Sha256};

use crate::ics;

/// The largest calendar read from a link.
pub const BODY_LIMIT: usize = homesm_ical::ical::BODY_LIMIT;

/// One event of the link: its UID, a tag of its text, and a calendar of
/// its own (the event with its overrides). The zones the link defines are
/// left out: a zone is read by its name (`homesm_ical`), nothing here is
/// written back, and a copy in every event would make a link's calendar
/// many times its size in this module's memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub uid: String,
    pub tag: String,
    pub ics: String,
}

/// What a read gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// `304`: the same as last time.
    Unchanged,
    /// The whole calendar, by event, and the markers to ask with next.
    Items {
        items: Vec<Item>,
        etag: Option<String>,
        modified: Option<String>,
    },
}

fn tag(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// A link's calendar as its events by UID. It is read one event at a time,
/// each held to an object's size ([`ics::parse`]; one past it is left out),
/// and kept as text only, so that what is held stays near the size of what
/// was read, whatever it holds.
pub fn items(text: &str) -> Result<Vec<Item>, String> {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut by_uid: HashMap<String, usize> = HashMap::new();
    let (mut at, mut from, mut events, mut whole) = (0, None, 0, false);
    for raw in text.split_inclusive('\n') {
        let start = at;
        at += raw.len();
        let line = raw.trim_end();
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            from.get_or_insert(start);
        } else if line.eq_ignore_ascii_case("END:VCALENDAR") {
            whole = true;
        } else if line.eq_ignore_ascii_case("END:VEVENT")
            && let Some(first) = from.take()
        {
            events += 1;
            if events > crate::MAX_OBJECTS * 2 {
                whole = true;
                break;
            }
            let one = format!(
                "BEGIN:VCALENDAR\r\n{}\r\nEND:VCALENDAR\r\n",
                text[first..at].trim_end()
            );
            let Ok(cal) = ics::parse(&one) else { continue };
            for e in cal.events() {
                let Some(uid) = e
                    .get("UID")
                    .map(|p| p.value.trim().to_owned())
                    .filter(|u| !u.is_empty())
                else {
                    continue;
                };
                if let Some(i) = by_uid.get(&uid) {
                    if let Some((_, ics)) = order.get_mut(*i) {
                        ics.push_str(&e.write());
                    }
                } else if order.len() < crate::MAX_OBJECTS {
                    by_uid.insert(uid.clone(), order.len());
                    order.push((uid, format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}", e.write())));
                }
            }
        }
    }
    // One cut short would read as events taken out of it.
    if !whole {
        return Err("the calendar at the address is not whole".into());
    }
    Ok(order
        .into_iter()
        .map(|(uid, mut ics)| {
            ics.push_str("END:VCALENDAR\r\n");
            Item {
                uid,
                tag: tag(&ics),
                ics,
            }
        })
        .collect())
}

/// Reads the link, asking with what the last answer said.
pub async fn read(
    http: &Client,
    url: &str,
    etag: Option<&str>,
    modified: Option<&str>,
) -> Result<Read, String> {
    let mut req = Request::get(url, BODY_LIMIT)
        .accept("text/calendar, */*")
        .private();
    if let Some(e) = etag {
        req = req.header("If-None-Match", e);
    }
    if let Some(m) = modified {
        req = req.header("If-Modified-Since", m);
    }
    let r = http.send(&req).await?;
    match r.status {
        304 => Ok(Read::Unchanged),
        200 => {
            let text = String::from_utf8_lossy(&r.body);
            let start = text
                .find("BEGIN:VCALENDAR")
                .ok_or("the address does not give a calendar in iCalendar format")?;
            Ok(Read::Items {
                items: items(&text[start..])?,
                etag: r.header("etag").map(str::to_owned),
                modified: r.header("last-modified").map(str::to_owned),
            })
        }
        401 | 403 | 404 | 410 => Err(format!(
            "the address answered {}: it may have been made again",
            r.status
        )),
        s => Err(format!("the address answered {s}")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn events_by_uid_with_their_overrides() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261124T080000Z\r\nRRULE:FREQ=DAILY\r\nSUMMARY:A\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261124T080000Z\r\nSUMMARY:B\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID:20261125T080000Z\r\nDTSTART:20261125T090000Z\r\nSUMMARY:A late\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let it = items(text).unwrap();
        assert_eq!(it.len(), 2);
        assert_eq!(it[0].uid, "a");
        assert!(it[0].ics.contains("A late"));
        let again = items(text).unwrap();
        assert_eq!(it[0].tag, again[0].tag, "the same text gives the same tag");
    }

    fn calendar(events: usize, zone: &str, more: &str) -> String {
        let event = |i: usize| {
            format!(
                "BEGIN:VEVENT\r\nUID:e{i}\r\nDTSTART;TZID=Europe/London:20261124T070000\r\nSUMMARY:E{i}\r\n{more}END:VEVENT\r\n"
            )
        };
        let events: String = (0..events).map(event).collect();
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{zone}{events}END:VCALENDAR\r\n")
    }

    /// What is held of a link's calendar is near the size of what was read:
    /// the zones it defines are not copied into every event (100 KB of zones
    /// and 490 events would come to 49 MB, twice the module's memory cap),
    /// and an event of thousands of tiny lines stays its own size.
    #[test]
    fn a_links_events_are_held_near_the_size_of_the_link() {
        let zone = format!(
            "BEGIN:VTIMEZONE\r\nTZID:Europe/London\r\n{}END:VTIMEZONE\r\n",
            "X-A:0123456789012345678901234567890123456789\r\n".repeat(2_200)
        );
        assert!(zone.len() > 100_000);
        for text in [calendar(490, &zone, ""), calendar(100, "", &"A\n".repeat(4_900))] {
            let it = items(&text).unwrap();
            assert!(it.len() >= 100);
            let held: usize = it.iter().map(|i| i.uid.len() + i.tag.len() + i.ics.len()).sum();
            assert!(held < 2 * text.len(), "{held} bytes held of {}", text.len());
        }
        // The event's zone is read by its name, as before.
        let it = items(&calendar(1, &zone, "")).unwrap();
        let utc = homesm_base::tz::TimeZone::named("UTC").unwrap();
        let f = ics::parse(&it[0].ics).unwrap();
        let at = ics::when_of(&f.events().next().unwrap().get("DTSTART").unwrap(), &utc);
        assert_eq!(at.unwrap().instant(&utc), 1_795_503_600_000);
    }

    /// A calendar of many short events is read whole, whatever its size: the
    /// limits of one object (500 components, 5,000 lines) hold for an event,
    /// not for the calendar. One cut short is refused, so that no event is
    /// taken for removed.
    #[test]
    fn a_small_calendar_of_many_events_is_read_whole() {
        let text = calendar(900, "", "STATUS:CONFIRMED\r\nTRANSP:OPAQUE\r\n");
        assert!(text.len() < ics::MAX_OBJECT);
        assert_eq!(items(&text).unwrap().len(), 900);
        let short = &text[..text.len() / 2];
        assert!(items(short).unwrap_err().contains("not whole"));
        assert_eq!(items(&calendar(0, "", "")).unwrap(), []);
    }

    /// A calendar as Google shares it, around `now`: a meeting that began ten
    /// minutes before today's midnight in London and goes on 50 minutes
    /// after `now`, a short call in 4 s for 2 s, lunch in 64 s, today all
    /// day, and a weekly event with this week's occurrence cancelled.
    fn shared(now: i64) -> String {
        use homesm_base::time::HOUR;
        let now = now.div_euclid(1000) * 1000;
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let midnight = tz.at_day_time(tz.local_day(now), 0);
        let (y, m, d) = homesm_base::time::civil_from_days(tz.local_day(now));
        let today = format!("{y:04}{m:02}{d:02}");
        let utc = |ms: i64| {
            let c = homesm_base::time::Civil::from_ms(ms, 0);
            format!(
                "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
                c.year, c.month, c.day, c.hour, c.minute, c.second
            )
        };
        let event = |uid: &str, start: i64, end: i64, title: &str| {
            format!(
                "BEGIN:VEVENT\r\nDTSTART:{}\r\nDTEND:{}\r\nDTSTAMP:20261110T010000Z\r\nUID:{uid}@google.com\r\nSUMMARY:{title}\r\nSTATUS:CONFIRMED\r\nTRANSP:OPAQUE\r\nEND:VEVENT\r\n",
                utc(start),
                utc(end)
            )
        };
        let mut body = String::from(
            "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nVERSION:2.0\r\nCALSCALE:GREGORIAN\r\nMETHOD:PUBLISH\r\nX-WR-CALNAME:Family\r\nX-WR-TIMEZONE:Europe/London\r\n",
        );
        body.push_str(&event("standup", midnight - 600_000, now + 3_000_000, "Standup"));
        body.push_str(&event("call", now + 4_000, now + 6_000, "Short call"));
        body.push_str(&event("lunch", now + 64_000, now + 3_664_000, "Lunch"));
        body.push_str(&format!(
            "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:{today}\r\nDTEND;VALUE=DATE:{today}\r\nUID:day@google.com\r\nSUMMARY:Grandma visits\r\nEND:VEVENT\r\n"
        ));
        let week = now - 7 * 24 * HOUR + 2 * HOUR;
        body.push_str(&format!(
            "BEGIN:VEVENT\r\nDTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY\r\nEXDATE:{}\r\nUID:weekly@google.com\r\nSUMMARY:Piano\r\nEND:VEVENT\r\n",
            utc(week),
            utc(week + HOUR),
            utc(week + 7 * 24 * HOUR)
        ));
        body.push_str("END:VCALENDAR\r\n");
        body
    }

    /// A day's events keep their order and values at any time of day, near
    /// midnight too: the shared calendar read as calsync reads a link (by
    /// UID, each event's occurrences in the index's stretch), in the order
    /// the index keeps (by start, then end), its values made as the core
    /// makes them. The meeting that began before midnight is listed ahead of
    /// today's all-day event at every moment, from just after midnight in
    /// London to 90 s before the next, and the call after both while it
    /// is on; this week's Piano, cancelled, is not there.
    #[test]
    fn a_days_events_keep_their_order_and_values_at_any_time_of_day() {
        use homesm_base::Data;
        use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms};
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let day = tz.local_day(now_ms());
        let (midnight, next) = (tz.at_day_time(day, 0), tz.at_day_time(day + 1, 0));
        for at in [
            midnight + 1_000,
            midnight + 300_000,
            midnight + 599_000,
            midnight + 601_000,
            midnight + 12 * HOUR,
            next - 90_000,
        ] {
            let when = format_rfc3339(at);
            let (from, to) = (midnight - DAY, midnight + 37 * DAY);
            let mut occ: Vec<(i64, i64, String, String, bool)> = Vec::new();
            for it in items(&shared(at)).unwrap() {
                let one = ics::parse(&it.ics).unwrap();
                for o in ics::occurrences(&one, &tz, &[], from, to) {
                    let id = format!("{}~{}", it.uid, o.key.clone().unwrap_or_default());
                    occ.push((
                        o.starts,
                        o.ends,
                        id,
                        o.fields.title.clone().unwrap_or_default(),
                        o.all_day,
                    ));
                }
            }
            occ.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
            assert!(
                !occ.iter()
                    .any(|o| o.3 == "Piano" && o.0 > at && o.0 < at + 3 * HOUR),
                "{when}: this week's Piano is cancelled: {occ:?}"
            );
            let simple: Vec<homesm_ical::calendar::Occurrence> = occ
                .iter()
                .map(|(s, e, _, title, all_day)| homesm_ical::calendar::Occurrence {
                    start: *s,
                    end: *e,
                    title: title.clone(),
                    all_day: *all_day,
                    id: None,
                })
                .collect();
            let value = |t: i64, name: &str| {
                homesm_ical::calendar::values(&simple, t, &tz)
                    .into_iter()
                    .find(|(v, _)| *v == name)
                    .map(|(_, d)| d)
            };
            let text = |s: &str| Some(Data::Text(s.into()));
            assert_eq!(
                value(at, "event"),
                text("Standup, Grandma visits"),
                "{when}: {occ:?}"
            );
            assert_eq!(value(at, "next_event"), text("Short call"), "{when}");
            assert_eq!(
                value(at + 5_000, "event"),
                text("Standup, Grandma visits, Short call"),
                "{when}"
            );
            assert_eq!(
                value(at, "today"),
                text("Standup, Grandma visits, Short call, Lunch"),
                "{when}"
            );
        }
    }
}
