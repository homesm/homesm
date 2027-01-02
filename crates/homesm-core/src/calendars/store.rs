//! The events of calendars kept in HomeSM as `home.db` keeps them
//! (`calendar_event`, format 10): every column read into an event whole
//! ([`Row`]) and written back, the calendar's change counter moved on in
//! the same transaction as each change, and a tombstone left by each event
//! removed (`calendar_tombstone`): kept [`TOMBSTONE_DAYS`] days, at most
//! [`MAX_TOMBSTONES`] a calendar, and taken away when the event is written
//! again (an undo); CalDAV's `sync-collection` answers from them, from
//! `tombstones_from` on.

use homesm_base::Cause;
use homesm_base::time::{DAY, civil_from_days, format_rfc3339, parse_rfc3339};
use homesm_ical::kept::{Event, Override, When};
use rusqlite::{Connection, OptionalExtension, Row as SqlRow, params};
use serde_json::{Value as Json, json};

use crate::calendar::Marks;

/// Days a removed event's tombstone is kept.
pub const TOMBSTONE_DAYS: i64 = 30;
/// Tombstones of one calendar.
pub const MAX_TOMBSTONES: i64 = 2_000;

/// An event kept in HomeSM with what the core keeps beside its iCalendar
/// fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub calendar: String,
    pub event: Event,
    /// The people it is for.
    pub people: Vec<String>,
    pub colour: Option<String>,
    pub place_zone: Option<String>,
    /// `workdays_only`, `skip_public_holidays` or `skip_school_holidays`.
    pub repeat_skip: Option<String>,
    pub added: i64,
    pub created: i64,
    pub changed: i64,
    pub created_by: Option<String>,
    /// The rule and run that wrote it.
    pub origin: Option<Cause>,
    /// The synced calendars it has a copy in.
    pub copies: Vec<String>,
    /// The calendar's change counter at its last change.
    pub change: i64,
    /// Its icon, star and linked lists: HomeSM's own.
    pub marks: Marks,
}

impl Row {
    pub fn new(calendar: &str, event: Event, now: i64) -> Row {
        Row {
            calendar: calendar.to_owned(),
            event,
            people: Vec::new(),
            colour: None,
            place_zone: None,
            repeat_skip: None,
            added: now,
            created: now,
            changed: now,
            created_by: None,
            origin: None,
            copies: Vec::new(),
            change: 0,
            marks: Marks::default(),
        }
    }
}

pub fn date_text(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A start or an end as stored: a date, or an RFC 3339 instant.
pub fn when_text(w: When) -> String {
    match w {
        When::Day(d) => date_text(d),
        When::At(t) => format_rfc3339(t),
    }
}

pub fn when_of(s: &str) -> Option<When> {
    if s.len() == 10 {
        crate::hours::day_of(s).map(When::Day)
    } else {
        parse_rfc3339(s).map(When::At)
    }
}

fn list_text(l: &[String]) -> Option<String> {
    (!l.is_empty()).then(|| json!(l).to_string())
}

fn list_of(s: Option<String>) -> Vec<String> {
    s.and_then(|x| serde_json::from_str::<Vec<String>>(&x).ok())
        .unwrap_or_default()
}

/// An origin as stored and as the API gives it: `{rule, run}`.
pub fn origin_json(c: &Cause) -> Option<Json> {
    if c.by != homesm_base::CauseBy::Rule {
        return None;
    }
    let mut v = json!({ "rule": c.id.clone().unwrap_or_default() });
    if let Some(run) = &c.parent {
        v["run"] = json!(run);
    }
    Some(v)
}

fn origin_of(s: Option<String>) -> Option<Cause> {
    let v: Json = serde_json::from_str(&s?).ok()?;
    Some(Cause {
        by: homesm_base::CauseBy::Rule,
        id: Some(v.get("rule")?.as_str()?.to_owned()),
        parent: v.get("run").and_then(Json::as_str).map(str::to_owned),
    })
}

/// An override as stored: `{of, starts, ends, title, place, status, notes}`.
pub fn override_json(o: &Override) -> Json {
    let mut v = json!({
        "of": homesm_ical::kept::rid(o.of),
        "starts": when_text(o.start),
        "ends": when_text(o.end),
    });
    for (k, x) in [
        ("title", &o.title),
        ("place", &o.place),
        ("status", &o.status),
        ("notes", &o.notes),
    ] {
        if let Some(x) = x {
            v[k] = json!(x);
        }
    }
    v
}

pub fn override_of(v: &Json) -> Option<Override> {
    let s = |k: &str| v.get(k).and_then(Json::as_str).map(str::to_owned);
    Some(Override {
        of: homesm_ical::kept::rid_of(v.get("of")?.as_str()?)?,
        start: when_of(v.get("starts")?.as_str()?)?,
        end: when_of(v.get("ends")?.as_str()?)?,
        title: s("title"),
        place: s("place"),
        status: s("status"),
        notes: s("notes"),
    })
}

/// The columns every read takes, in [`row_of`]'s order; `notes` empty
/// unless asked for.
fn columns(notes: bool) -> String {
    format!(
        "id, calendar, title, starts, ends, repeat, skipped, {}, added, zone, place, place_zone, people, tags, \
         colour, status, busy, private, reminders, repeat_skip, overrides, attendees, created, changed, \
         created_by, sequence, origin, copies, change, icon, star, lists, place_point, end_zone",
        if notes { "notes" } else { "NULL" }
    )
}

fn row_of(r: &SqlRow) -> rusqlite::Result<Option<Row>> {
    let starts: String = r.get(3)?;
    let ends: String = r.get(4)?;
    let (Some(start), Some(end)) = (when_of(&starts), when_of(&ends)) else {
        return Ok(None);
    };
    let mut e = Event::new(r.get::<_, String>(0)?, r.get::<_, String>(2)?, start, end);
    e.repeat = r.get(5)?;
    e.except = list_of(r.get(6)?).iter().filter_map(|x| when_of(x)).collect();
    e.notes = r.get(7)?;
    e.zone = r.get(9)?;
    e.place = r.get(10)?;
    e.tags = list_of(r.get(13)?);
    e.status = r.get(15)?;
    e.busy = r.get::<_, i64>(16)? != 0;
    e.private = r.get::<_, i64>(17)? != 0;
    e.reminders = r
        .get::<_, Option<String>>(18)?
        .and_then(|x| serde_json::from_str::<Vec<u32>>(&x).ok())
        .unwrap_or_default();
    e.overrides = r
        .get::<_, Option<String>>(20)?
        .and_then(|x| serde_json::from_str::<Vec<Json>>(&x).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(override_of)
        .collect();
    e.attendees = list_of(r.get(21)?);
    e.sequence = u32::try_from(r.get::<_, i64>(25)?).unwrap_or(0);
    e.point = r
        .get::<_, Option<String>>("place_point")?
        .as_deref()
        .and_then(homesm_ical::kept::Point::parse)
        .filter(|_| e.place.is_some());
    e.end_zone = r.get("end_zone")?;
    Ok(Some(Row {
        calendar: r.get(1)?,
        event: e,
        people: list_of(r.get(12)?),
        colour: r.get(14)?,
        place_zone: r.get(11)?,
        repeat_skip: r.get(19)?,
        added: r.get(8)?,
        created: r.get(22)?,
        changed: r.get(23)?,
        created_by: r.get(24)?,
        origin: origin_of(r.get(26)?),
        copies: list_of(r.get(27)?),
        change: r.get(28)?,
        marks: Marks {
            icon: r.get(29)?,
            star: r.get::<_, i64>(30)? != 0,
            lists: list_of(r.get(31)?),
        },
    }))
}

/// One event, notes included.
pub fn one(conn: &Connection, calendar: &str, id: &str) -> Result<Option<Row>, String> {
    conn.query_row(
        &format!(
            "SELECT {} FROM calendar_event WHERE calendar = ?1 AND id = ?2",
            columns(true)
        ),
        params![calendar, id],
        row_of,
    )
    .optional()
    .map(Option::flatten)
    .map_err(|e| e.to_string())
}

/// The events of a calendar that may have an occurrence from `from` to
/// `to` (every repeating one, and the single ones that overlap it, two
/// days wider for the zones), or every event of it when no range is
/// given; their notes only when asked for.
pub fn of_calendar(
    conn: &Connection,
    calendar: &str,
    range: Option<(i64, i64)>,
    notes: bool,
) -> Result<Vec<Row>, String> {
    let mut out = Vec::new();
    let mut push = |r: rusqlite::Result<Option<Row>>| {
        if let Ok(Some(x)) = r {
            out.push(x);
        }
    };
    match range {
        Some((from, to)) => {
            let a = format_rfc3339(from - 2 * DAY);
            let b = format_rfc3339(to + 2 * DAY);
            let mut st = conn
                .prepare(&format!(
                    "SELECT {} FROM calendar_event WHERE calendar = ?1
                     AND (repeat IS NOT NULL OR (starts < ?3 AND ends > substr(?2, 1, 10)))
                     ORDER BY added, id",
                    columns(notes)
                ))
                .map_err(|e| e.to_string())?;
            for r in st
                .query_map(params![calendar, a, b], row_of)
                .map_err(|e| e.to_string())?
            {
                push(r);
            }
        }
        None => {
            let mut st = conn
                .prepare(&format!(
                    "SELECT {} FROM calendar_event WHERE calendar = ?1 ORDER BY added, id",
                    columns(notes)
                ))
                .map_err(|e| e.to_string())?;
            for r in st
                .query_map(params![calendar], row_of)
                .map_err(|e| e.to_string())?
            {
                push(r);
            }
        }
    }
    Ok(out)
}

/// Takes a removed list out of every event that links it: HomeSM's own
/// events and the core's marks of synced ones, in one transaction; answers
/// the calendars kept in HomeSM whose events changed. The links are
/// HomeSM's own and in no file or feed, so no change counter moves.
pub fn unlink_list(conn: &Connection, list: &str) -> Result<Vec<String>, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let linking = "lists IS NOT NULL AND EXISTS (SELECT 1 FROM json_each(lists) WHERE value = ?1)";
    let rest = "(SELECT CASE WHEN count(*) = 0 THEN NULL ELSE json_group_array(value) END \
                FROM json_each(lists) WHERE value <> ?1)";
    let cals: Vec<String> = {
        let mut st = tx
            .prepare(&format!(
                "SELECT DISTINCT calendar FROM calendar_event WHERE {linking}"
            ))
            .map_err(|e| e.to_string())?;
        st.query_map(params![list], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect()
    };
    for table in ["calendar_event", "calendar_synced"] {
        tx.execute(
            &format!("UPDATE {table} SET lists = {rest} WHERE {linking}"),
            params![list],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(cals)
}

/// The events of a calendar that link a list, notes left out.
pub fn linking(conn: &Connection, calendar: &str, list: &str) -> Result<Vec<Row>, String> {
    let mut st = conn
        .prepare(&format!(
            "SELECT {} FROM calendar_event WHERE calendar = ?1 AND lists IS NOT NULL
             AND EXISTS (SELECT 1 FROM json_each(calendar_event.lists) WHERE value = ?2)
             ORDER BY added, id",
            columns(false)
        ))
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![calendar, list], row_of)
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().flatten().collect())
}

/// How many events a calendar keeps.
pub fn count(conn: &Connection, calendar: &str) -> usize {
    conn.query_row(
        "SELECT count(*) FROM calendar_event WHERE calendar = ?1",
        params![calendar],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as usize)
    .unwrap_or(0)
}

/// Moves a calendar's change counter on by one, its row made when it has
/// none; answers the new count.
pub fn bump(conn: &Connection, calendar: &str) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO calendar (device, soon, changes) VALUES (?1, ?2, 1)
         ON CONFLICT(device) DO UPDATE SET changes = changes + 1",
        params![calendar, homesm_ical::calendar::SOON.1],
    )
    .map_err(|e| e.to_string())?;
    conn.query_row(
        "SELECT changes FROM calendar WHERE device = ?1",
        params![calendar],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// Writes an event whole, as a change of its calendar (inside the
/// caller's transaction).
/// Every holiday-aware repeat of these calendars moves on to a new change,
/// as the dates it leaves out changed (the home's holidays, the year they
/// are served for): phones that sync by the change
/// counter read it again. How many moved.
pub fn touch_skipping(conn: &Connection, calendars: &[String]) -> Result<usize, String> {
    let mut n = 0;
    for cal in calendars {
        let ids: Vec<String> = {
            let mut st = conn
                .prepare(
                    "SELECT id FROM calendar_event WHERE calendar = ?1 AND repeat_skip IS NOT NULL AND repeat IS NOT NULL",
                )
                .map_err(|e| e.to_string())?;
            st.query_map(params![cal], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect()
        };
        for id in ids {
            let change = bump(conn, cal)?;
            conn.execute(
                "UPDATE calendar_event SET change = ?3 WHERE calendar = ?1 AND id = ?2",
                params![cal, id, change],
            )
            .map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    Ok(n)
}

pub fn write(conn: &Connection, row: &mut Row) -> Result<(), String> {
    let before = place_of(conn, &row.calendar, &row.event.uid)?;
    row.change = bump(conn, &row.calendar)?;
    let e = &row.event;
    let except: Vec<String> = e.except.iter().map(|w| when_text(*w)).collect();
    let overrides: Vec<Json> = e.overrides.iter().map(override_json).collect();
    conn.execute(
        "INSERT INTO calendar_event (id, calendar, title, starts, ends, repeat, skipped, notes, added, zone, place,
           place_zone, people, tags, colour, status, busy, private, reminders, repeat_skip, overrides, attendees,
           created, changed, created_by, sequence, origin, copies, change, icon, star, lists, place_point, end_zone)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22,
           ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34)
         ON CONFLICT(calendar, id) DO UPDATE SET title = ?3, starts = ?4, ends = ?5, repeat = ?6, skipped = ?7,
           notes = ?8, zone = ?10, place = ?11, place_zone = ?12, people = ?13, tags = ?14, colour = ?15,
           status = ?16, busy = ?17, private = ?18, reminders = ?19, repeat_skip = ?20, overrides = ?21,
           attendees = ?22, changed = ?24, sequence = ?26, origin = ?27, copies = ?28, change = ?29,
           icon = ?30, star = ?31, lists = ?32, place_point = ?33, end_zone = ?34",
        params![
            e.uid,
            row.calendar,
            e.title,
            when_text(e.start),
            when_text(e.end),
            e.repeat,
            list_text(&except),
            e.notes,
            row.added,
            e.zone,
            e.place,
            row.place_zone,
            list_text(&row.people),
            list_text(&e.tags),
            row.colour,
            e.status,
            e.busy as i64,
            e.private as i64,
            (!e.reminders.is_empty()).then(|| json!(e.reminders).to_string()),
            row.repeat_skip,
            (!overrides.is_empty()).then(|| Json::Array(overrides).to_string()),
            list_text(&e.attendees),
            row.created,
            row.changed,
            row.created_by,
            i64::from(e.sequence),
            row.origin.as_ref().and_then(origin_json).map(|v| v.to_string()),
            list_text(&row.copies),
            row.change,
            row.marks.icon,
            row.marks.star as i64,
            list_text(&row.marks.lists),
            e.point.filter(|_| e.place.is_some()).map(|p| p.to_string()),
            e.end_zone,
        ],
    )
    .map_err(|e| e.to_string())?;
    super::places::remember(conn, row)?;
    // A place that only this event had, now private, stops being suggested.
    if row.event.private {
        for text in before.iter().chain(row.event.place.as_ref()) {
            super::places::forget(conn, &row.calendar, text)?;
        }
    }
    // An event that is back (an undo, an import of the same UID) is no
    // longer removed for phones.
    conn.execute(
        "DELETE FROM calendar_tombstone WHERE calendar = ?1 AND id = ?2",
        params![row.calendar, row.event.uid],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The place an event kept in HomeSM has now.
fn place_of(conn: &Connection, calendar: &str, id: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT place FROM calendar_event WHERE calendar = ?1 AND id = ?2",
        params![calendar, id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(|e| e.to_string())
}

/// Removes an event, leaving its tombstone (inside the caller's
/// transaction); `false` when it was not there.
pub fn remove(conn: &Connection, calendar: &str, id: &str, now: i64) -> Result<bool, String> {
    let before = place_of(conn, calendar, id)?;
    let n = conn
        .execute(
            "DELETE FROM calendar_event WHERE calendar = ?1 AND id = ?2",
            params![calendar, id],
        )
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(false);
    }
    if let Some(text) = &before {
        super::places::forget(conn, calendar, text)?;
    }
    let change = bump(conn, calendar)?;
    conn.execute(
        "INSERT INTO calendar_tombstone (calendar, id, change, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(calendar, id) DO UPDATE SET change = ?3, at = ?4",
        params![calendar, id, change, now],
    )
    .map_err(|e| e.to_string())?;
    trim_tombstones(conn, calendar, now)?;
    Ok(true)
}

/// Lets tombstones older than [`TOMBSTONE_DAYS`] go, and those past
/// [`MAX_TOMBSTONES`], the oldest first; `tombstones_from` then names the
/// oldest change a sync token may still start from.
pub fn trim_tombstones(conn: &Connection, calendar: &str, now: i64) -> Result<(), String> {
    let cut: Option<i64> = conn
        .query_row(
            "SELECT max(change) FROM (
               SELECT change FROM calendar_tombstone WHERE calendar = ?1 AND at < ?2
               UNION ALL
               SELECT change FROM (SELECT change FROM calendar_tombstone WHERE calendar = ?1
                 ORDER BY change DESC LIMIT -1 OFFSET ?3))",
            params![calendar, now - TOMBSTONE_DAYS * DAY, MAX_TOMBSTONES],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if let Some(c) = cut {
        conn.execute(
            "DELETE FROM calendar_tombstone WHERE calendar = ?1 AND change <= ?2",
            params![calendar, c],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE calendar SET tombstones_from = max(tombstones_from, ?2) WHERE device = ?1",
            params![calendar, c],
        )
        .map_err(|e| e.to_string())?;
        super::dav::trim_hrefs(conn, calendar)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn an_event_whole_and_its_tombstone() {
        let conn = crate::db::home_in_memory().unwrap();
        let mut e = Event::new("e1@homesm", "Swimming", When::At(1_000_000), When::At(4_600_000));
        e.zone = Some("Europe/London".into());
        e.repeat = Some("FREQ=WEEKLY".into());
        e.except = vec![When::At(605_800_000)];
        e.overrides = vec![Override {
            of: When::At(1_210_600_000),
            start: When::At(1_217_800_000),
            end: When::At(1_221_400_000),
            title: Some("Later".into()),
            place: None,
            status: Some("tentative".into()),
            notes: None,
        }];
        e.notes = Some("Bring a towel".into());
        e.place = Some("Pool".into());
        e.point = homesm_ical::kept::Point::of(51.50634, -0.16229);
        e.end_zone = Some("Europe/London".into());
        e.tags = vec!["sport".into()];
        e.status = Some("tentative".into());
        e.busy = false;
        e.private = true;
        e.reminders = vec![10, 60];
        e.attendees = vec!["ORGANIZER:mailto:coach@example.org".into()];
        e.sequence = 3;
        let mut row = Row::new("d_cal", e, 1_000);
        row.people = vec!["u_amy".into()];
        row.colour = Some("teal".into());
        row.place_zone = Some("z_pool".into());
        row.repeat_skip = Some("skip_public_holidays".into());
        row.created_by = Some("u_amy".into());
        row.origin = Some(Cause {
            by: homesm_base::CauseBy::Rule,
            id: Some("r_swim".into()),
            parent: Some("op_run_1".into()),
        });
        row.copies = vec!["d_google".into()];
        row.marks = Marks {
            icon: Some("🏊".into()),
            star: true,
            lists: vec!["d_shopping".into()],
        };
        write(&conn, &mut row).unwrap();
        assert_eq!(row.change, 1);
        assert_eq!(one(&conn, "d_cal", "e1@homesm").unwrap(), Some(row.clone()));
        let range = of_calendar(&conn, "d_cal", Some((0, 10 * DAY)), false).unwrap();
        assert_eq!(range.len(), 1);
        assert_eq!(range[0].event.notes, None);
        assert!(remove(&conn, "d_cal", "e1@homesm", 2_000).unwrap());
        assert!(!remove(&conn, "d_cal", "e1@homesm", 2_000).unwrap());
        let (changes, tomb): (i64, i64) = conn
            .query_row(
                "SELECT changes, (SELECT change FROM calendar_tombstone WHERE id = 'e1@homesm') FROM calendar WHERE device = 'd_cal'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((changes, tomb), (2, 2));
        // Past 30 days the tombstone goes, and a token from before it is too old.
        trim_tombstones(&conn, "d_cal", 2_000 + 31 * DAY).unwrap();
        let from: i64 = conn
            .query_row(
                "SELECT tombstones_from FROM calendar WHERE device = 'd_cal'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(from, 2);
    }
}
