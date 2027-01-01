//! Bringing in history, the rows (docs/contracts/api.md, "Energy",
//! Bringing in history): `POST /energy/import` reads a file with the
//! readers of import.rs, off the database thread, into the hours before
//! the first one HomeSM counted itself; with `preview=false` it writes them
//! into `stat_hour` on the database thread, each a measured hour of the
//! part flagged `brought_in`, never over a stored row, `h_first` lowered to
//! the oldest ([`history::lower_first`], so the seeds a start goes on from
//! stay), and the home's days made again from the first one
//! ([`super::days::redo_from`]). `DELETE` takes them out the same way;
//! `GET` says what is in.
//!
//! HomeSM's own first hour is kept apart, in `energy_import` (stats.db, a
//! row per meter value): `own_first`, set at the part's first import from
//! the first hour HomeSM counted then (its first stored hour, the hour the
//! history holds, or the window's end for a meter that counted none yet)
//! and never moved by a later one, and the imports' `{hours, first, last,
//! at, by}`. What reads "the first hour HomeSM counted" takes it where it
//! is ([`first_counted`]): the import's window, and an energy-from-power
//! helper's cut-off on a part with a meter of its own, so an import never
//! moves which hours the helper counts.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::Router;
use axum::body::Body as HttpBody;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::routing::get;
use homesm_base::time::{format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::fixes::METER;
use super::import::{self, Ask, Dates, Decimal, Format, Hour, Kind, Refused, Times, Unit, Window};
use crate::api::{ApiError, Auth, Principal, R, ok};
use crate::core::{Core, lock};
use crate::db::{Dbs, HOUR_BUCKET};
use crate::history::{self, flag};
use crate::model::Right;

/// The import's record of a meter value (db/plans.rs).
pub(crate) const RECORD_SQL: &str = "SELECT own_first, doc FROM energy_import WHERE value_id = ?1";
pub(crate) const PUT_RECORD_SQL: &str =
    "INSERT OR REPLACE INTO energy_import (value_id, own_first, doc) VALUES (?1, ?2, ?3)";
pub(crate) const DROP_RECORD_SQL: &str = "DELETE FROM energy_import WHERE value_id = ?1";
/// A move-out's records of the values in the JSON list `?1` (db/plans.rs).
pub(crate) const DROP_RECORDS_SQL: &str =
    "DELETE FROM energy_import WHERE value_id IN (SELECT value FROM json_each(?1))";
/// A brought-in hour, never over a stored row (db/plans.rs).
pub(crate) const PUT_HOUR_SQL: &str = "INSERT OR IGNORE INTO stat_hour (d, value_id, start, sum, n, flags)
     VALUES (?2 / 86400000, ?1, ?2, ?3, 0, ?4)";

/// The value `?3`'s brought-in hours from `?4` to `?5` in the days `?1` to
/// `?2` that `stat_hour` holds: one seek per day (db/plans.rs).
pub(crate) fn drop_hours_sql() -> String {
    format!(
        "DELETE FROM stat_hour WHERE d IN {} AND value_id = ?3 AND start >= ?4 AND start <= ?5
           AND flags & {} != 0",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2"),
        flag::BROUGHT_IN
    )
}

/// What a part was brought in: its hours, the first's and the last's
/// start, when and by whom last.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub own_first: i64,
    pub hours: i64,
    pub first: i64,
    pub last: i64,
    pub at: i64,
    pub by: Option<String>,
}

impl Record {
    fn doc(&self) -> Json {
        let mut v = json!({
            "hours": self.hours, "first": format_rfc3339(self.first),
            "last": format_rfc3339(self.last), "at": format_rfc3339(self.at),
        });
        if let Some(by) = &self.by {
            v["by"] = json!(by);
        }
        v
    }

    /// `EnergyImported`.
    fn json(r: Option<&Record>) -> Json {
        match r.filter(|r| r.hours > 0) {
            Some(r) => {
                json!({ "hours": r.hours, "first": format_rfc3339(r.first), "last": format_rfc3339(r.last) })
            }
            None => json!({ "hours": 0 }),
        }
    }
}

/// A value's record; none before its first import.
pub(crate) fn record(stats: &Connection, value: i64) -> Result<Option<Record>, String> {
    let row: Option<(i64, String)> = stats
        .prepare_cached(RECORD_SQL)
        .and_then(|mut st| st.query_row([value], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .map_err(|e| e.to_string())?;
    Ok(row.map(|(own_first, doc)| {
        let d: Json = serde_json::from_str(&doc).unwrap_or(Json::Null);
        let t = |k: &str| d[k].as_str().and_then(parse_rfc3339);
        Record {
            own_first,
            hours: d["hours"].as_i64().unwrap_or(0),
            first: t("first").unwrap_or(own_first),
            last: t("last").unwrap_or(own_first),
            at: t("at").unwrap_or(0),
            by: d["by"].as_str().map(str::to_owned),
        }
    }))
}

/// The first hour of a meter value HomeSM counted itself: its import's
/// `own_first` once history was brought in, else its first stored hour.
pub(crate) fn first_counted(stats: &Connection, value: i64) -> Result<Option<i64>, String> {
    let own: Option<i64> = stats
        .prepare_cached(RECORD_SQL)
        .and_then(|mut st| st.query_row([value], |r| r.get(0)).optional())
        .map_err(|e| e.to_string())?;
    match own {
        Some(o) => Ok(Some(o)),
        None => super::first_stored_hour(stats, value),
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/energy/import", get(status).post(bring).delete(take_out))
}

/// The installations (by their data folder) reading a file now: one file
/// is read at a time in an installation, at most 16 MiB of it in memory.
static READING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// An installation's file being read, until dropped.
struct Reading(PathBuf);

impl Reading {
    fn take(core: &Core) -> Result<Reading, ApiError> {
        let dir = core.cfg.data_dir.clone();
        if !lock(&READING).insert(dir.clone()) {
            return Err(ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "in_use",
                "another file is being brought in: try again when it is done",
            ));
        }
        Ok(Reading(dir))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        lock(&READING).remove(&self.0);
    }
}

#[derive(Deserialize)]
struct Target {
    device: String,
    part: String,
}

/// The meter part a request names, for someone who may configure the home
/// and the device: its value (none before its first reading), the home's
/// zone and the part's limit (a mean power).
#[derive(Clone)]
struct Meter {
    value: Option<i64>,
    zone: TimeZone,
    max_w: f64,
    /// The meter values of the energy-from-power helpers on the part: the
    /// hours they counted are never brought in again.
    helpers: Vec<i64>,
}

fn meter(core: &Core, p: &Principal, device: &str, part: &str) -> Result<Meter, ApiError> {
    let m = lock(&core.model);
    let d = m
        .devices
        .get(device)
        .filter(|d| d.home == p.home)
        .ok_or_else(|| ApiError::not_found("device"))?;
    if !(p.is_admin() || p.rights.home >= Right::Configure) || p.device_right(&m, device) < Right::Configure {
        return Err(ApiError::forbidden(
            "only someone who may configure the home and the device brings history in for it",
        ));
    }
    if !d.info.parts.iter().any(|x| x.part == part) {
        return Err(ApiError::not_found("part"));
    }
    if d.part_capability(part, METER.0).is_none() {
        return Err(ApiError::invalid("/part", "a part with an energy meter"));
    }
    let plug = d.kind == "plug" || d.part_kind(part) == "plug";
    // A grid or home part, set or by itself, takes the main fuse's limit
    // (energy/roles.rs).
    let mains = super::phases::mains_limit(&m, &mut super::roles::HomesRoles::default(), device, part);
    let max_w = history::TotalRule::of(Some("watt_hour"), plug, mains.is_some())
        .on_the_mains(mains)
        .per_hour
        .unwrap_or(f64::MAX);
    let helpers = m
        .devices
        .values()
        .filter(|h| h.module == crate::helpers::MODULE && h.home == p.home)
        .filter(|h| {
            h.helper.as_ref().is_some_and(|x| {
                x.get("type").and_then(Json::as_str) == Some("energy")
                    && x["inputs"][0]["device"].as_str() == Some(device)
                    && x["inputs"][0]["part"].as_str() == Some(part)
            })
        })
        .flat_map(|h| {
            h.info
                .parts
                .iter()
                .filter_map(|x| m.value_ids.get(&key(&h.id, &x.part)).copied())
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Meter {
        value: m.value_ids.get(&key(device, part)).copied(),
        zone: m.tz_of(&p.home).clone(),
        max_w,
        helpers,
    })
}

fn key(device: &str, part: &str) -> crate::model::ValueNames {
    (
        device.to_owned(),
        part.to_owned(),
        METER.0.to_owned(),
        METER.1.to_owned(),
    )
}

async fn status(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<Target>) -> R {
    let mt = meter(&core, &p, &q.device, &q.part)?;
    let Some(v) = mt.value else {
        return ok(Record::json(None));
    };
    let r = core.db.call(move |dbs| record(&dbs.stats, v)).await?;
    ok(Record::json(r.as_ref()))
}

#[derive(Deserialize)]
struct BringQuery {
    device: String,
    part: String,
    format: Option<String>,
    time_zone: Option<String>,
    preview: Option<bool>,
    column: Option<String>,
    kind: Option<String>,
    times: Option<String>,
    unit: Option<String>,
    decimal: Option<String>,
    dates: Option<String>,
    statistic: Option<String>,
}

/// A choice of the query, `invalid` at its field when it is none of `words`.
fn choice<T: Copy>(field: &str, given: &Option<String>, words: &[(&str, T)]) -> Result<Option<T>, ApiError> {
    match given {
        None => Ok(None),
        Some(g) => words
            .iter()
            .find(|(w, _)| w == g)
            .map(|(_, t)| Some(*t))
            .ok_or_else(|| {
                let names: Vec<&str> = words.iter().map(|(w, _)| *w).collect();
                ApiError::invalid(format!("/{field}"), names.join(", "))
            }),
    }
}

/// The hours the part may be given at `now`, and the stored hours of it in
/// them, oldest first: before the first hour HomeSM counted itself (its
/// record's, else its first stored hour or the hour the history holds of
/// it, whichever is first), and before the first an energy-from-power
/// helper on the part counted, whose hours would count twice; with HomeSM's
/// own first hour of the meter (the helper's never moves it).
fn window_of(core: &Core, dbs: &Dbs, mt: &Meter, now: i64) -> Result<(Window, Vec<i64>, i64), String> {
    let mut helped: Option<i64> = None;
    for h in &mt.helpers {
        let held = lock(&core.history).open_hour(*h);
        if let Some(f) = super::first_stored_hour(&dbs.stats, *h)?
            .into_iter()
            .chain(held)
            .min()
        {
            helped = Some(helped.map_or(f, |x| x.min(f)));
        }
    }
    let Some(v) = mt.value else {
        let own = import::window(&mt.zone, None, now).until;
        let w = import::window(&mt.zone, helped, now);
        return Ok((w, Vec::new(), own));
    };
    let first = match record(&dbs.stats, v)? {
        Some(r) => Some(r.own_first),
        None => {
            let held = lock(&core.history).open_hour(v);
            super::first_stored_hour(&dbs.stats, v)?
                .into_iter()
                .chain(held)
                .min()
        }
    };
    let own = import::window(&mt.zone, first, now).until;
    let w = import::window(&mt.zone, first.into_iter().chain(helped).min(), now);
    let mut st = dbs
        .stats
        .prepare_cached(&history::stats_range_sql("stat_hour"))
        .map_err(|e| e.to_string())?;
    let stored = st
        .query_map(
            params![
                w.from / HOUR_BUCKET,
                w.until / HOUR_BUCKET,
                v,
                w.from,
                w.until - 1,
                i64::MAX
            ],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    // HomeSM's own first hour: the window's end, before a helper's, for a
    // meter that counted none yet.
    Ok((w, stored, first.unwrap_or(own)))
}

async fn bring(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Query(q): Query<BringQuery>,
    headers: HeaderMap,
    body: HttpBody,
) -> R {
    let mt = meter(&core, &p, &q.device, &q.part)?;
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase());
    let body_kind = match kind.as_deref() {
        Some("text/csv") => import::Body::Csv,
        Some("application/json") => import::Body::Json,
        _ => return Err(ApiError::bad_request("the body is text/csv or application/json")),
    };
    let format = choice(
        "format",
        &q.format,
        &[
            ("auto", Format::Auto),
            ("supplier_csv", Format::SupplierCsv),
            ("ha_statistics", Format::HaStatistics),
        ],
    )?
    .unwrap_or(Format::Auto);
    let ask_kind = choice(
        "kind",
        &q.kind,
        &[("interval", Kind::Interval), ("readings", Kind::Reading)],
    )?;
    let times = choice("times", &q.times, &[("start", Times::Start), ("end", Times::End)])?;
    let unit = choice(
        "unit",
        &q.unit,
        &[
            ("watt_hour", Unit::WattHour),
            ("kilowatt_hour", Unit::KilowattHour),
        ],
    )?;
    let decimal = choice(
        "decimal",
        &q.decimal,
        &[("point", Decimal::Point), ("comma", Decimal::Comma)],
    )?;
    let dates = choice(
        "dates",
        &q.dates,
        &[("day_month", Dates::DayMonth), ("month_day", Dates::MonthDay)],
    )?;
    let zone = match &q.time_zone {
        Some(z) => TimeZone::named(z).ok_or_else(|| ApiError::invalid("/time_zone", "an IANA time zone"))?,
        None => mt.zone.clone(),
    };
    for (field, s, most) in [("column", &q.column, 200), ("statistic", &q.statistic, 255)] {
        if s.as_ref()
            .is_some_and(|s| s.is_empty() || s.chars().count() > most)
        {
            return Err(ApiError::invalid(
                format!("/{field}"),
                format!("1 to {most} characters"),
            ));
        }
    }
    let _one = Reading::take(&core)?;
    let bytes = axum::body::to_bytes(body, import::MAX_BYTES).await.map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a file is at most 16 MiB",
        )
    })?;
    let now = now_ms();
    let (c, mt2) = (core.clone(), mt.clone());
    let (window, stored, own) = core.db.call(move |dbs| window_of(&c, dbs, &mt2, now)).await?;
    let given = q.time_zone.is_some();
    let (column, statistic) = (q.column.clone(), q.statistic.clone());
    let max_w = mt.max_w;
    let read = tokio::task::spawn_blocking(move || {
        let ask = Ask {
            format,
            body: body_kind,
            zone: &zone,
            zone_given: given,
            column: column.as_deref(),
            kind: ask_kind,
            times,
            unit,
            decimal,
            dates,
            statistic: statistic.as_deref(),
            max_w,
        };
        import::read(&bytes, &ask, window, &|h| stored.binary_search(&h).is_ok())
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?
    .map_err(|r| match r {
        Refused::TooLarge => ApiError::new(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a file is at most 16 MiB",
        ),
        Refused::BadRequest(m) => ApiError::bad_request(m),
        Refused::Invalid { field, message } => ApiError::invalid(field, message),
    })?;
    let mut answer = read.answer;
    if q.preview.unwrap_or(true) {
        return ok(serde_json::to_value(&answer).map_err(|e| ApiError::internal(e.to_string()))?);
    }
    if answer.problem.is_some() {
        return Err(ApiError::invalid(
            "/body",
            "the file gives no hours to bring in: see the preview's problem",
        ));
    }
    // The value is made when the meter sent nothing yet.
    let (value, fresh) = lock(&core.model).value_id(&key(&q.device, &q.part));
    let (home, by, zone, k) = (
        p.home.clone(),
        p.person.clone(),
        mt.zone.clone(),
        key(&q.device, &q.part),
    );
    let hours = read.hours;
    let written = core
        .db
        .call(move |dbs| {
            if fresh {
                dbs.home
                    .execute(
                        "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![value, k.0, k.1, k.2, k.3],
                    )
                    .map_err(|e| e.to_string())?;
            }
            write(dbs, &home, &zone, value, &hours, (window, own), &by, now)
        })
        .await?;
    answer.written = Some(written);
    // Rows of today may be among them (energy/device.rs).
    super::device::touch_home(&core, &p.home);
    ok(serde_json::to_value(&answer).map_err(|e| ApiError::internal(e.to_string()))?)
}

/// Writes the hours read into `stat_hour` as brought-in hours of `value`,
/// never over a stored row, only those of `window`; keeps the record
/// (`own_first` at the first import: `own`, the first hour HomeSM counted
/// then, [`window_of`]); lowers `h_first` to the oldest written; asks for
/// the home's days from the first written to be made again. One
/// transaction of `stats.db`. Answers how many were written.
#[allow(clippy::too_many_arguments)]
fn write(
    dbs: &Dbs,
    home: &str,
    zone: &TimeZone,
    value: i64,
    hours: &[Hour],
    (window, own): (Window, i64),
    by: &str,
    now: i64,
) -> Result<u32, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let tx = dbs.stats.unchecked_transaction().map_err(e)?;
    let mut n = 0u32;
    let (mut first, mut last) = (i64::MAX, i64::MIN);
    {
        let mut put = tx.prepare_cached(PUT_HOUR_SQL).map_err(e)?;
        for h in hours.iter().filter(|h| window.holds(h.start)) {
            if put.execute(params![value, h.start, h.wh, h.flags()]).map_err(e)? > 0 {
                n += 1;
                first = first.min(h.start);
                last = last.max(h.start);
            }
        }
    }
    if n > 0 {
        history::lower_first(&tx, value, first).map_err(e)?;
        let before = record(&tx, value)?;
        let r = Record {
            own_first: before.as_ref().map_or(own, |r| r.own_first),
            hours: before.as_ref().map_or(0, |r| r.hours) + i64::from(n),
            first: before.as_ref().map_or(first, |r| r.first.min(first)),
            last: before.as_ref().map_or(last, |r| r.last.max(last)),
            at: now,
            by: Some(by.to_owned()),
        };
        tx.execute(PUT_RECORD_SQL, params![value, r.own_first, r.doc().to_string()])
            .map_err(e)?;
        super::days::redo_from(dbs, home, zone.local_day(first))?;
    }
    tx.commit().map_err(e)?;
    Ok(n)
}

async fn take_out(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<Target>) -> R {
    let mt = meter(&core, &p, &q.device, &q.part)?;
    let Some(v) = mt.value else {
        return ok(json!({ "removed": 0 }));
    };
    let (home, zone) = (p.home.clone(), mt.zone.clone());
    let removed = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.stats.unchecked_transaction().map_err(e)?;
            // Every brought-in hour of it, before its own first hour: those
            // of its record, and any that came with a package, which brings
            // the rows but not the record. Its days are made again from the
            // first of them, or every day without a record.
            let r = record(&tx, v)?;
            let (until, from_day) = match &r {
                Some(r) => {
                    let oldest = super::first_stored_hour(&tx, v)?.unwrap_or(r.first);
                    (r.own_first, zone.local_day(oldest.min(r.first)))
                }
                None => (now_ms(), i64::MIN),
            };
            let n = tx
                .prepare_cached(&drop_hours_sql())
                .and_then(|mut st| {
                    st.execute(params![
                        i64::MIN / HOUR_BUCKET,
                        until / HOUR_BUCKET,
                        v,
                        i64::MIN,
                        until
                    ])
                })
                .map_err(e)?;
            tx.execute(DROP_RECORD_SQL, [v]).map_err(e)?;
            if n > 0 {
                super::days::redo_from(dbs, &home, from_day)?;
            }
            tx.commit().map_err(e)?;
            Ok(n)
        })
        .await?;
    super::device::touch_home(&core, &p.home);
    ok(json!({ "removed": removed }))
}

#[cfg(test)]
mod tests;
