//! Correcting an hour (docs/contracts/api.md, "Energy", Correcting an
//! hour): a person who may configure a meter's device marks one written
//! hour of it wrong, zeroes it, or spreads its energy over the hours around
//! it. The corrected hours are written into `stat_hour` itself, each
//! flagged `corrected`, so every reader (`/history/samples`, `GET /energy`
//! and its day documents, made again from the first day changed, the CSV,
//! the InfluxDB export for the hours it reads) has one figure. The fix
//! (`energy_fix` in `home.db`, a document per fix) keeps each hour it
//! changed exactly as it was, so `DELETE` puts the rows back to the bit.
//!
//! An hour is held by one fix at a time, and only hours the history has
//! written and will not write again are taken: never the running hour, one
//! waiting for the history's next write, or the hour it goes on from after
//! a start ([`crate::history::History::open_hour`]); the history never
//! writes over a corrected row ([`crate::history::WRITE_HOUR`]). A fix
//! moves no pointer the history goes on from: only `h_first`, when an hour
//! spread into lies before every row the meter has.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get};
use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, created, no_content, ok};
use crate::core::{Core, lock};
use crate::db::{Dbs, HOUR_BUCKET};
use crate::history::{self, StatRow, flag};
use crate::model::Right;

/// The format of a stored fix.
pub const FORMAT: i64 = 1;
/// Fixes of one home, at most (the list's most).
pub const MAX_FIXES: i64 = 500;
/// A spread's hours, at most: 7 days of them.
pub const MAX_SPREAD: i64 = 7 * DAY;
/// The value a meter part's hours are kept under.
pub(crate) const METER: (&str, &str) = ("energy_meter", "imported");

/// What a fix does to its hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The hour keeps its energy, marked wrong.
    Wrong,
    /// Its energy becomes 0.
    Zero,
    /// Its energy is spread evenly over the fix's hours.
    Spread,
}

impl Action {
    fn word(self) -> &'static str {
        match self {
            Action::Wrong => "wrong",
            Action::Zero => "zero",
            Action::Spread => "spread",
        }
    }

    fn of(s: &str) -> Option<Action> {
        match s {
            "wrong" => Some(Action::Wrong),
            "zero" => Some(Action::Zero),
            "spread" => Some(Action::Spread),
            _ => None,
        }
    }
}

/// One hour a fix changed: its row as it was (none: the hour had no row)
/// and as the fix wrote it.
#[derive(Debug, Clone)]
pub struct Changed {
    pub start: i64,
    pub was: Option<StatRow>,
    pub now: StatRow,
}

/// A fix as stored.
#[derive(Debug, Clone)]
pub struct Fix {
    pub id: String,
    pub device: String,
    pub part: String,
    pub start: i64,
    pub action: Action,
    /// With `spread`: its hours, from the first to the end (not included).
    pub spread: Option<(i64, i64)>,
    /// Oldest first.
    pub hours: Vec<Changed>,
    /// The person who made it; none for one brought in without them.
    pub by: Option<String>,
    pub at: i64,
}

/// A figure kept exactly: Rust's shortest text that reads back to the same
/// bits (serde_json's own reading may miss the last one).
fn exact(x: Option<f64>) -> Json {
    x.map_or(Json::Null, |x| Json::String(x.to_string()))
}

fn exact_of(v: &Json) -> Option<Option<f64>> {
    match v {
        Json::Null => Some(None),
        Json::String(s) => s.parse::<f64>().ok().map(Some),
        _ => None,
    }
}

/// A row as a fix keeps it.
fn row_doc(r: &StatRow) -> Json {
    json!({
        "mean": exact(r.mean), "min": exact(r.min), "max": exact(r.max), "sum": exact(r.sum),
        "last": exact(r.last), "n": r.n, "flags": r.flags, "high": exact(r.high),
    })
}

fn row_of(v: &Json, start: i64) -> Option<StatRow> {
    let o = v.as_object()?;
    let x = |k: &str| exact_of(o.get(k).unwrap_or(&Json::Null));
    Some(StatRow {
        value_id: 0,
        start,
        mean: x("mean")?,
        min: x("min")?,
        max: x("max")?,
        sum: x("sum")?,
        last: x("last")?,
        n: o.get("n").and_then(Json::as_i64),
        flags: u32::try_from(o.get("flags")?.as_u64()?).ok()?,
        high: x("high")?,
    })
}

fn wh(r: Option<&StatRow>) -> f64 {
    r.and_then(|r| r.sum).unwrap_or(0.0)
}

impl Fix {
    /// As stored and as a package carries it.
    pub fn doc(&self) -> Json {
        let mut v = json!({
            "format": FORMAT, "id": self.id, "device": self.device, "part": self.part,
            "start": format_rfc3339(self.start), "action": self.action.word(),
            "hours": self.hours.iter().map(|h| json!({
                "start": format_rfc3339(h.start),
                "was": h.was.as_ref().map_or(Json::Null, row_doc),
                "now": row_doc(&h.now),
            })).collect::<Vec<_>>(),
            "at": format_rfc3339(self.at),
        });
        if let Some((a, b)) = self.spread {
            v["spread_from"] = json!(format_rfc3339(a));
            v["spread_to"] = json!(format_rfc3339(b));
        }
        if let Some(by) = &self.by {
            v["by"] = json!(by);
        }
        v
    }

    /// A stored document read back; none for one this program does not read.
    pub fn of(doc: &Json) -> Option<Fix> {
        let o = doc.as_object()?;
        let s = |k: &str| o.get(k).and_then(Json::as_str);
        let t = |k: &str| s(k).and_then(parse_rfc3339);
        let id = s("id").filter(|i| i.starts_with("ef_") && i.len() <= 65)?;
        let action = Action::of(s("action")?)?;
        let spread = match (t("spread_from"), t("spread_to")) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        };
        let mut hours = Vec::new();
        for h in o.get("hours")?.as_array()? {
            let start = h.get("start").and_then(Json::as_str).and_then(parse_rfc3339)?;
            let was = match h.get("was")? {
                Json::Null => None,
                w => Some(row_of(w, start)?),
            };
            hours.push(Changed {
                start,
                was,
                now: row_of(h.get("now")?, start)?,
            });
        }
        Some(Fix {
            id: id.to_owned(),
            device: s("device")?.to_owned(),
            part: s("part")?.to_owned(),
            start: t("start")?,
            action,
            spread: spread.filter(|_| action == Action::Spread),
            hours,
            by: s("by").map(str::to_owned),
            at: t("at")?,
        })
    }

    /// `EnergyFix`.
    pub fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "device": self.device, "part": self.part,
            "start": format_rfc3339(self.start), "action": self.action.word(),
            "hours": self.hours.iter().map(|h| json!({
                "start": format_rfc3339(h.start),
                "wh_before": wh(h.was.as_ref()),
                "wh_after": wh(Some(&h.now)),
            })).collect::<Vec<_>>(),
            "at": format_rfc3339(self.at),
        });
        if let Some((a, b)) = self.spread {
            v["spread_from"] = json!(format_rfc3339(a));
            v["spread_to"] = json!(format_rfc3339(b));
        }
        if let Some(by) = &self.by {
            v["by"] = json!(by);
        }
        v
    }

    /// For the record of changes: `main of d_meter, 2026-12-02T03:00:00.000Z: zero`.
    fn label(&self) -> String {
        format!(
            "{} of {}, {}: {}",
            self.part,
            self.device,
            format_rfc3339(self.start),
            self.action.word()
        )
    }

    /// The first hour it changed.
    fn first(&self) -> i64 {
        self.hours.first().map_or(self.start, |h| h.start)
    }
}

// ------------------------------------------------------------------ the input

/// A fix asked for (`EnergyFixInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub device: String,
    pub part: String,
    pub start: i64,
    pub action: Action,
    pub spread: Option<(i64, i64)>,
}

impl Input {
    /// The hours it changes, oldest first.
    pub fn hours(&self) -> Vec<i64> {
        match self.spread {
            Some((a, b)) => (0..(b - a) / HOUR).map(|k| a + k * HOUR).collect(),
            None => vec![self.start],
        }
    }
}

/// `EnergyFixInput` read; each fault `invalid` at its field.
pub fn parse(v: &Json) -> Result<Input, ApiError> {
    let o = v
        .as_object()
        .ok_or_else(|| ApiError::invalid("", "a fix is an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !["device", "part", "start", "action", "spread_from", "spread_to"].contains(&k.as_str()))
    {
        return Err(ApiError::invalid(format!("/{k}"), "not a field of a fix"));
    }
    let text = |k: &str| o.get(k).and_then(Json::as_str);
    let device = text("device")
        .filter(|d| {
            d.len() <= 64
                && d.strip_prefix("d_").is_some_and(|r| {
                    !r.is_empty()
                        && r.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                })
        })
        .ok_or_else(|| ApiError::invalid("/device", "a device's id"))?;
    let part = text("part")
        .filter(|p| !p.is_empty() && p.len() <= 64)
        .ok_or_else(|| ApiError::invalid("/part", "a part of the device, at most 64 characters"))?;
    let hour = |k: &str| -> Result<Option<i64>, ApiError> {
        match o.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(x) => x
                .as_str()
                .and_then(parse_rfc3339)
                .filter(|t| t.rem_euclid(HOUR) == 0)
                .map(Some)
                .ok_or_else(|| ApiError::invalid(format!("/{k}"), "a whole hour, as date and time")),
        }
    };
    let start =
        hour("start")?.ok_or_else(|| ApiError::invalid("/start", "a whole hour, as date and time"))?;
    let action = text("action")
        .and_then(Action::of)
        .ok_or_else(|| ApiError::invalid("/action", "wrong, zero or spread"))?;
    let (from, to) = (hour("spread_from")?, hour("spread_to")?);
    let spread = match (action, from, to) {
        (Action::Spread, Some(a), Some(b)) => {
            if a > start {
                return Err(ApiError::invalid("/spread_from", "at or before the hour fixed"));
            }
            if b <= start {
                return Err(ApiError::invalid("/spread_to", "after the hour fixed"));
            }
            if b - a > MAX_SPREAD {
                return Err(ApiError::invalid(
                    "/spread_to",
                    "at most 7 days after spread_from",
                ));
            }
            if b - a < 2 * HOUR {
                return Err(ApiError::invalid(
                    "/spread_to",
                    "a spread takes the hour fixed and at least one more",
                ));
            }
            Some((a, b))
        }
        (Action::Spread, None, _) => {
            return Err(ApiError::invalid("/spread_from", "the first hour to spread over"));
        }
        (Action::Spread, _, None) => {
            return Err(ApiError::invalid(
                "/spread_to",
                "the end of the hours to spread over",
            ));
        }
        (_, Some(_), _) => return Err(ApiError::invalid("/spread_from", "only with spread")),
        (_, _, Some(_)) => return Err(ApiError::invalid("/spread_to", "only with spread")),
        _ => None,
    };
    Ok(Input {
        device: device.to_owned(),
        part: part.to_owned(),
        start,
        action,
        spread,
    })
}

/// The rows a fix writes, from the hours' rows as stored (`rows`, by
/// start; the fixed hour has one): `wrong` its hour flagged, `zero` its
/// energy 0, `spread` its energy shared evenly over the hours, each keeping
/// its own with the share added (an hour of no row is written with the
/// share alone, at the level of the nearest row). Every hour is flagged
/// `corrected`; its other figures stay as they were.
pub fn apply(input: &Input, rows: &BTreeMap<i64, StatRow>) -> Vec<Changed> {
    let Some(fixed) = rows.get(&input.start).copied() else {
        return Vec::new();
    };
    let hours = input.hours();
    let share = wh(Some(&fixed)).max(0.0) / hours.len() as f64;
    // A new hour's level: the meter's at the nearest row before it, else
    // after it.
    let level = |h: i64| {
        rows.range(..h)
            .next_back()
            .or_else(|| rows.range(h..).next())
            .and_then(|(_, r)| r.last)
    };
    hours
        .into_iter()
        .map(|h| {
            let was = rows.get(&h).copied();
            let mut now = was.unwrap_or(StatRow {
                value_id: fixed.value_id,
                start: h,
                last: level(h),
                n: Some(0),
                ..StatRow::default()
            });
            match input.action {
                Action::Wrong => {}
                Action::Zero => now.sum = Some(0.0),
                Action::Spread if h == input.start => now.sum = Some(share),
                Action::Spread => now.sum = Some(wh(was.as_ref()) + share),
            }
            now.flags |= flag::CORRECTED;
            Changed { start: h, was, now }
        })
        .collect()
}

// ------------------------------------------------------------------ storage

/// A home's fixes as stored; one that does not read is passed over.
pub fn read_all(conn: &Connection, home: &str) -> Result<Vec<Fix>, String> {
    let mut st = conn
        .prepare_cached("SELECT doc FROM energy_fix WHERE home = ?1")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([home], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    Ok(rows
        .flatten()
        .filter_map(|d| serde_json::from_str::<Json>(&d).ok())
        .filter_map(|d| Fix::of(&d))
        .collect())
}

/// Writes a fix of a home.
pub fn write(conn: &Connection, home: &str, f: &Fix) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO energy_fix (home, id, doc) VALUES (?1, ?2, ?3)",
        params![home, f.id, f.doc().to_string()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A fix's write of an hour, over the row the history wrote (db/plans.rs).
pub(crate) const PUT_SQL: &str =
    "INSERT OR REPLACE INTO stat_hour (d, value_id, start, mean, min, max, sum, last, n, flags, high)
     VALUES (?2 / 86400000, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";
/// An hour that had no row before a fix, taken out again (db/plans.rs).
pub(crate) const DROP_SQL: &str =
    "DELETE FROM stat_hour WHERE d = ?2 / 86400000 AND value_id = ?1 AND start = ?2";

/// The value's rows of the hours from `from` to `to` (not included).
fn rows_of(stats: &Connection, value: i64, from: i64, to: i64) -> Result<BTreeMap<i64, StatRow>, String> {
    let mut st = stats
        .prepare_cached(&history::stats_range_sql("stat_hour"))
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(
            params![
                from / HOUR_BUCKET,
                (to - 1) / HOUR_BUCKET,
                value,
                from,
                to - 1,
                1000
            ],
            |r| history::stat_row(value, r),
        )
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().map(|r| (r.start, r)).collect())
}

/// Writes a row as a fix keeps it.
fn put(stats: &Connection, value: i64, r: &StatRow) -> Result<(), String> {
    stats
        .prepare_cached(PUT_SQL)
        .and_then(|mut st| {
            st.execute(params![
                value, r.start, r.mean, r.min, r.max, r.sum, r.last, r.n, r.flags, r.high
            ])
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Writes a fix's hours of `value`: its rows as the fix has them (`now`)
/// or, undoing it, as they were; `h_first` lowered to an hour written that
/// had no row, and nothing else of `stat_run` moved
/// ([`history::lower_first`]). Then the home's days from the first day
/// changed are to be made again ([`super::days::redo_from`]). In one
/// transaction of `stats.db`.
fn write_hours(dbs: &Dbs, home: &str, tz: &TimeZone, value: i64, f: &Fix, undo: bool) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let tx = dbs.stats.unchecked_transaction().map_err(e)?;
    for h in &f.hours {
        match (undo, &h.was) {
            (true, None) => {
                tx.prepare_cached(DROP_SQL)
                    .and_then(|mut st| st.execute(params![value, h.start]))
                    .map_err(e)?;
            }
            (true, Some(was)) => put(&tx, value, was)?,
            (false, was) => {
                put(&tx, value, &h.now)?;
                if was.is_none() {
                    history::lower_first(&tx, value, h.start).map_err(e)?;
                }
            }
        }
    }
    super::days::redo_from(dbs, home, tz.local_day(f.first()))?;
    tx.commit().map_err(e)
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/fixes", get(list).post(add))
        .route("/energy/fixes/{id}", delete(remove))
}

/// The meter value of a part of a device of `p`'s home that `p` has
/// `right` for, with the home's time zone: `404` for a device or part the
/// home does not have, `403` without the right, `invalid` at `/part` for a
/// part with no energy meter.
fn meter(
    core: &Core,
    p: &Principal,
    device: &str,
    part: &str,
    right: Right,
) -> Result<(Option<i64>, TimeZone), ApiError> {
    let m = lock(&core.model);
    let d = m
        .devices
        .get(device)
        .filter(|d| d.home == p.home)
        .ok_or_else(|| ApiError::not_found("device"))?;
    if p.device_right(&m, device) < right {
        return Err(ApiError::forbidden(match right {
            Right::Configure => "only someone who may configure the device corrects its hours",
            _ => "only someone who may see the device sees its hours' fixes",
        }));
    }
    if !d.info.parts.iter().any(|x| x.part == part) {
        return Err(ApiError::not_found("part"));
    }
    if d.part_capability(part, METER.0).is_none() {
        return Err(ApiError::invalid(
            "/part",
            "a part with an energy meter: an estimate or a part without a meter has no hour to correct",
        ));
    }
    let v = m
        .value_ids
        .get(&(
            device.to_owned(),
            part.to_owned(),
            METER.0.to_owned(),
            METER.1.to_owned(),
        ))
        .copied();
    Ok((v, m.tz_of(&p.home).clone()))
}

#[derive(Deserialize)]
struct ListQuery {
    device: String,
    part: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

async fn list(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<ListQuery>) -> R {
    let bound = |k: &str, s: &Option<String>| -> Result<Option<i64>, ApiError> {
        s.as_deref()
            .map(|s| parse_rfc3339(s).ok_or_else(|| ApiError::invalid(format!("/{k}"), "a date and time")))
            .transpose()
    };
    let (from, to) = (bound("from", &q.from)?, bound("to", &q.to)?);
    {
        let m = lock(&core.model);
        if !m.devices.get(&q.device).is_some_and(|d| d.home == p.home) {
            return Err(ApiError::not_found("device"));
        }
        if p.device_right(&m, &q.device) < Right::See {
            return Err(ApiError::forbidden(
                "only someone who may see the device sees its hours' fixes",
            ));
        }
    }
    let home = p.home.clone();
    let mut fixes = core.db.call(move |dbs| read_all(&dbs.home, &home)).await?;
    fixes.retain(|f| {
        f.device == q.device
            && q.part.as_ref().is_none_or(|x| f.part == *x)
            && from.is_none_or(|t| f.start >= t)
            && to.is_none_or(|t| f.start < t)
    });
    fixes.sort_by(|a, b| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
    ok(json!(fixes.iter().map(Fix::json).collect::<Vec<_>>()))
}

async fn add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    crate::api::Body(body): crate::api::Body<Json>,
) -> R {
    let input = parse(&body)?;
    let (value, tz) = meter(&core, &p, &input.device, &input.part, Right::Configure)?;
    let Some(value) = value else {
        return Err(ApiError::invalid("/start", "no hour of this part is written"));
    };
    let now = now_ms();
    let (home, by, c) = (p.home.clone(), p.person.clone(), core.clone());
    let id = homesm_base::ids::new("ef_");
    let made = core
        .db
        .call(move |dbs| -> Result<Result<Fix, ApiError>, String> {
            let hours = input.hours();
            let (first, end) = (hours[0], hours[hours.len() - 1] + HOUR);
            // Only hours the history has written and will not write again.
            let open = lock(&c.history).open_hour(value);
            let written_by = open.unwrap_or(i64::MAX).min(now - now.rem_euclid(HOUR));
            if input.start >= written_by {
                return Ok(Err(ApiError::conflict(
                    "this hour is not written yet: it runs, or waits for the history's next write (every 2 minutes), or its meter has not reported since HomeSM started; correct it once the history has written it",
                )));
            }
            if end > written_by {
                return Ok(Err(ApiError::conflict(format!(
                    "the hours spread over reach {}, which the history has not written yet: end them before it",
                    format_rfc3339(written_by)
                ))));
            }
            let rows = rows_of(&dbs.stats, value, first, end)?;
            if !rows.contains_key(&input.start) {
                return Ok(Err(ApiError::invalid(
                    "/start",
                    "no hour of this part is written at this time",
                )));
            }
            let fixes = read_all(&dbs.home, &home)?;
            if let Some(r) = rows.values().find(|r| r.flags & flag::CORRECTED != 0) {
                let by = fixes
                    .iter()
                    .find(|f| f.device == input.device && f.part == input.part && f.hours.iter().any(|h| h.start == r.start))
                    .map_or_else(String::new, |f| format!(" ({})", f.id));
                return Ok(Err(ApiError::conflict(format!(
                    "the hour from {} is corrected by another fix{by}: undo that one first",
                    format_rfc3339(r.start)
                ))));
            }
            if fixes.len() as i64 >= MAX_FIXES {
                return Ok(Err(ApiError::conflict(
                    "a home keeps at most 500 fixes: undo one first",
                )));
            }
            let fix = Fix {
                id,
                device: input.device.clone(),
                part: input.part.clone(),
                start: input.start,
                action: input.action,
                spread: input.spread,
                hours: apply(&input, &rows),
                by: Some(by.clone()),
                at: now,
            };
            // The fix is kept first: were the hours not written after it,
            // undoing it puts back what they still are.
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            write(&tx, &home, &fix)?;
            crate::db::record_change(
                &tx,
                Some(&by),
                "energy_fix.added",
                Some(&fix.id),
                None,
                Some(&fix.label()),
            )?;
            tx.commit().map_err(e)?;
            if let Err(x) = write_hours(dbs, &home, &tz, value, &fix, false) {
                let _ = dbs.home.execute(
                    "DELETE FROM energy_fix WHERE home = ?1 AND id = ?2",
                    params![home, fix.id],
                );
                return Err(x);
            }
            Ok(Ok(fix))
        })
        .await??;
    // An hour of today may be the one fixed (energy/device.rs).
    super::device::touch_home(&core, &p.home);
    created(made.json())
}

async fn remove(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let (home, i) = (p.home.clone(), id.clone());
    let fix = core
        .db
        .call(move |dbs| Ok(read_all(&dbs.home, &home)?.into_iter().find(|f| f.id == i)))
        .await?
        .ok_or_else(|| ApiError::not_found("fix"))?;
    // Its device's right; for a device gone, the home's.
    let found = lock(&core.model)
        .devices
        .get(&fix.device)
        .is_some_and(|d| d.home == p.home);
    let (value, tz) = if found {
        meter(&core, &p, &fix.device, &fix.part, Right::Configure)?
    } else if p.is_admin() || p.rights.home >= Right::Configure {
        (None, lock(&core.model).tz_of(&p.home).clone())
    } else {
        return Err(ApiError::forbidden(
            "only someone who may configure the home undoes a fix of a device it no longer has",
        ));
    };
    let (home, by) = (p.home.clone(), p.person.clone());
    let gone = core
        .db
        .call(move |dbs| {
            // The hours first: were the fix not removed after them, undoing
            // it again puts back the same.
            if let Some(v) = value {
                write_hours(dbs, &home, &tz, v, &fix, true)?;
            }
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            let n = tx
                .execute(
                    "DELETE FROM energy_fix WHERE home = ?1 AND id = ?2",
                    params![home, fix.id],
                )
                .map_err(e)?;
            if n > 0 {
                crate::db::record_change(
                    &tx,
                    Some(&by),
                    "energy_fix.removed",
                    Some(&fix.id),
                    Some(&fix.label()),
                    None,
                )?;
            }
            tx.commit().map_err(e)?;
            Ok(n > 0)
        })
        .await?;
    if !gone {
        return Err(ApiError::not_found("fix"));
    }
    super::device::touch_home(&core, &p.home);
    no_content()
}

#[cfg(test)]
mod tests;
