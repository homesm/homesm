//! A conversation's pins (docs/contracts/api.md, "Chat kept in HomeSM",
//! "Pins"): at most [`MAX_PINS`], each by a member, with an end
//! when one was given. Pinning and taking one down are changes of the
//! message, each with its own number. The core takes a pin down at its end
//! with [`take_down`], which the night's part calls when the end is due.

use homesm_base::time::{days_from_civil, format_rfc3339};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::ApiError;

use super::body;
use super::held::Held;
use super::message::{self, Reader, Row};

/// Pins in a conversation.
pub const MAX_PINS: usize = 5;

/// One pin with its message.
#[derive(Debug, Clone)]
pub struct Pin {
    pub place: i64,
    pub by: String,
    pub at: i64,
    pub until: Option<i64>,
    pub row: Row,
}

fn e(x: rusqlite::Error) -> String {
    x.to_string()
}

/// A conversation's pins, in the order they were pinned.
pub fn of(conn: &Connection, cv: &str) -> Result<Vec<Pin>, String> {
    let mut st = conn
        .prepare_cached("SELECT place, by, at, until FROM pin WHERE conversation = ?1 ORDER BY at, place")
        .map_err(e)?;
    let rows = st
        .query_map([cv], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })
        .map_err(e)?;
    let mut out = Vec::new();
    for x in rows.take(MAX_PINS) {
        let (place, by, at, until) = x.map_err(e)?;
        // A pin outlives no message: taking a message away takes its pin.
        if let Some(row) = message::at_place(conn, cv, place)? {
            out.push(Pin {
                place,
                by,
                at,
                until,
                row,
            });
        }
    }
    Ok(out)
}

/// A pin of a message, when it is pinned: its end.
pub fn pinned(conn: &Connection, cv: &str, place: i64) -> Result<Option<Option<i64>>, String> {
    conn.prepare_cached("SELECT until FROM pin WHERE conversation = ?1 AND place = ?2")
        .map_err(e)?
        .query_row(params![cv, place], |r| r.get::<_, Option<i64>>(0))
        .optional()
        .map_err(e)
}

/// How many pins a conversation has.
pub fn count(conn: &Connection, cv: &str) -> Result<usize, String> {
    let n: i64 = conn
        .query_row("SELECT count(*) FROM pin WHERE conversation = ?1", [cv], |r| {
            r.get(0)
        })
        .map_err(e)?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// Pins a message (new or with a new end), as a change of the message.
pub fn put(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    place: i64,
    by: &str,
    until: Option<i64>,
    now: i64,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO pin (conversation, place, by, at, until) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (conversation, place) DO UPDATE SET until = excluded.until",
        params![cv, place, by, now, until],
    )
    .map_err(e)?;
    message::touch(conn, held, cv, place)
}

/// Takes a message's pin down, as a change of the message: by a member, or
/// by the core at the pin's end. Whether there was one.
pub fn take_down(conn: &Connection, held: &mut Held, cv: &str, place: i64) -> Result<bool, String> {
    let n = conn
        .execute(
            "DELETE FROM pin WHERE conversation = ?1 AND place = ?2",
            params![cv, place],
        )
        .map_err(e)?;
    if n > 0 {
        message::touch(conn, held, cv, place)?;
    }
    Ok(n > 0)
}

/// A pin's end as asked (`until`): `tonight`, midnight in the home's time
/// zone, or a date, the end of that day there; none until someone takes it
/// down. A day that has ended is refused.
pub fn until(tz: &TimeZone, now: i64, asked: Option<&str>) -> Result<Option<i64>, ApiError> {
    let Some(s) = asked else { return Ok(None) };
    let day = if s == "tonight" {
        tz.local_day(now)
    } else {
        let bad = || ApiError::invalid("/until", "tonight, or a date");
        let mut it = s.splitn(3, '-');
        let (y, m, d) = (it.next(), it.next(), it.next());
        let (Some(y), Some(m), Some(d)) = (y, m, d) else {
            return Err(bad());
        };
        if y.len() != 4 || m.len() != 2 || d.len() != 2 {
            return Err(bad());
        }
        let (y, m, d): (i64, u32, u32) = (
            y.parse().map_err(|_| bad())?,
            m.parse().map_err(|_| bad())?,
            d.parse().map_err(|_| bad())?,
        );
        if !(1..=12).contains(&m) || d < 1 || d > homesm_base::time::days_in_month(y, m) {
            return Err(bad());
        }
        days_from_civil(y, m, d)
    };
    let end = tz.at_day_time(day + 1, 0);
    if end <= now {
        return Err(ApiError::invalid("/until", "a day that has not ended"));
    }
    Ok(Some(end))
}

/// What the pinned messages hold.
pub fn parts(pins: &[Pin]) -> impl Iterator<Item = &Json> {
    pins.iter().filter_map(|p| p.row.parts.as_ref())
}

/// A pin as a reader is answered it (`ChatPin`): the line of its message
/// only when they may read it.
pub fn view(x: &Reader<'_>, p: &Pin) -> Json {
    let r = &p.row;
    let mut v = json!({ "message": r.id, "by": p.by, "at": format_rfc3339(p.at) });
    if let Some(u) = p.until {
        v["until"] = json!(format_rfc3339(u));
    }
    if r.place >= x.start
        && !r.is_removed()
        && let Some(parts) = &r.parts
    {
        v["line"] = json!(body::first_line(x.m, x.r, x.home, x.person, parts));
    }
    v
}
