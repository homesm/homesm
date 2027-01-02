//! Checking a bill (docs/contracts/api.md, "Energy", Checking a bill): a
//! home's bills as a person typed them from the supplier's, in `home.db`
//! (`energy_bill`, a document per bill), each checked when asked against
//! the answer `GET /energy` gives for its days ([`super::figures`]), so the
//! check follows a later tariff or an hour's fix and no energy is summed a
//! second way. A bill is the whole home's: it is seen by whoever may see the
//! home's whole figures, and entered and removed by those of them who may
//! configure the home.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get};
use homesm_base::time::{format_rfc3339, now_ms, parse_rfc3339};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::tariffs::{ELECTRICITY, date, parse_date};
use super::{EnergyQuery, figures, gather, round};
use crate::api::{ApiError, Auth, Principal, R, created, no_content, ok};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// Bills of one home, at most.
pub const MAX_BILLS: i64 = 500;
/// A bill's note, at most, in characters.
pub const MAX_NOTE: usize = 200;
/// A bill's days, at most.
pub const MAX_DAYS: i64 = 400;
/// A bill's amounts, at most (and, for its total, at least below zero).
pub const MAX_AMOUNT: f64 = 10_000_000.0;
/// The format of a stored bill.
pub const FORMAT: i64 = 1;
/// The media a bill may be of. Only electricity is checked; the others are
/// refused.
const MEDIA: [&str; 4] = [ELECTRICITY, "gas", "water", "heat"];

/// A bill as typed: its days are local days of the home, both included.
#[derive(Debug, Clone, PartialEq)]
pub struct Bill {
    pub id: String,
    pub medium: String,
    pub from: i64,
    pub to: i64,
    pub amount: f64,
    pub energy_kwh: Option<f64>,
    pub fixed: Option<f64>,
    pub note: Option<String>,
    pub added: i64,
    /// The person who entered it; none for one brought in with a package
    /// whose person did not come.
    pub by: Option<String>,
}

impl Bill {
    /// As stored and as a package carries it: with its format, without its
    /// check.
    pub fn doc(&self) -> Json {
        let mut v = json!({
            "format": FORMAT, "id": self.id, "medium": self.medium, "from": date(self.from),
            "to": date(self.to), "amount": self.amount, "added": format_rfc3339(self.added),
        });
        if let Some(x) = self.energy_kwh {
            v["energy_kwh"] = json!(x);
        }
        if let Some(x) = self.fixed {
            v["fixed"] = json!(x);
        }
        if let Some(x) = &self.note {
            v["note"] = json!(x);
        }
        if let Some(x) = &self.by {
            v["by"] = json!(x);
        }
        v
    }

    /// A stored document read back; none for one this program does not read.
    pub fn of(doc: &Json) -> Option<Bill> {
        let o = doc.as_object()?;
        let s = |k: &str| o.get(k).and_then(Json::as_str);
        let id = s("id").filter(|i| i.starts_with("eb_") && i.len() <= 65)?;
        Some(Bill {
            id: id.to_owned(),
            medium: s("medium").filter(|m| MEDIA.contains(m))?.to_owned(),
            from: parse_date(s("from")?)?,
            to: parse_date(s("to")?)?,
            amount: o.get("amount")?.as_f64()?,
            energy_kwh: o.get("energy_kwh").and_then(Json::as_f64),
            fixed: o.get("fixed").and_then(Json::as_f64),
            note: s("note").map(str::to_owned),
            added: s("added").and_then(parse_rfc3339)?,
            by: s("by").map(str::to_owned),
        })
        .filter(|b| b.from <= b.to)
    }

    /// `EnergyBill`: the bill with its check.
    fn json(&self, check: Json) -> Json {
        let mut v = self.doc();
        if let Some(o) = v.as_object_mut() {
            o.remove("format");
        }
        v["check"] = check;
        v
    }

    /// Its days in words for the record of changes: `2026-10-01 – 2026-10-31`.
    fn label(&self) -> String {
        format!("{} – {}", date(self.from), date(self.to))
    }
}

/// A bill typed in (`EnergyBillInput`) on the home's local day `today`, as
/// the bill `id` entered at `added` by `by`; each fault `invalid` at its
/// field.
pub fn parse(v: &Json, today: i64, id: String, added: i64, by: Option<String>) -> Result<Bill, ApiError> {
    let o = v
        .as_object()
        .ok_or_else(|| ApiError::invalid("", "a bill is an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !["medium", "from", "to", "amount", "energy_kwh", "fixed", "note"].contains(&k.as_str()))
    {
        return Err(ApiError::invalid(format!("/{k}"), "not a field of a bill"));
    }
    let medium = o
        .get("medium")
        .and_then(Json::as_str)
        .filter(|m| MEDIA.contains(m))
        .ok_or_else(|| ApiError::invalid("/medium", "electricity, gas, water or heat"))?;
    if medium != ELECTRICITY {
        return Err(ApiError::invalid(
            "/medium",
            "electricity: only an electricity bill can be checked",
        ));
    }
    let day = |k: &str| {
        o.get(k)
            .and_then(Json::as_str)
            .and_then(parse_date)
            .ok_or_else(|| ApiError::invalid(format!("/{k}"), "a date YYYY-MM-DD"))
    };
    let (from, to) = (day("from")?, day("to")?);
    if to < from {
        return Err(ApiError::invalid("/to", "on or after from"));
    }
    if to > today {
        return Err(ApiError::invalid("/to", "not after today"));
    }
    if to - from + 1 > MAX_DAYS {
        return Err(ApiError::invalid("/to", "a bill of at most 400 days"));
    }
    let number = |k: &str, lo: f64| -> Result<Option<f64>, ApiError> {
        match o.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(x) => x
                .as_f64()
                .filter(|x| x.is_finite() && (lo..=MAX_AMOUNT).contains(x))
                .map(Some)
                .ok_or_else(|| {
                    ApiError::invalid(format!("/{k}"), format!("a number from {lo} to 10,000,000"))
                }),
        }
    };
    let amount = number("amount", -MAX_AMOUNT)?.ok_or_else(|| {
        ApiError::invalid(
            "/amount",
            "the bill's total, a number from -10,000,000 to 10,000,000",
        )
    })?;
    let note = match o.get("note") {
        None | Some(Json::Null) => None,
        Some(Json::String(n)) if n.chars().count() <= MAX_NOTE => {
            Some(n.trim().to_owned()).filter(|n| !n.is_empty())
        }
        Some(_) => return Err(ApiError::invalid("/note", "a text of at most 200 characters")),
    };
    Ok(Bill {
        id,
        medium: medium.to_owned(),
        from,
        to,
        amount,
        energy_kwh: number("energy_kwh", 0.0)?,
        fixed: number("fixed", 0.0)?,
        note,
        added,
        by,
    })
}

// ------------------------------------------------------------------ the check

/// `EnergyBillCheck` of a bill from `a`, the answer of `GET /energy` for its
/// days, and `without_tariff`, its days before the home's first
/// electricity tariff.
pub fn check_of(b: &Bill, a: &Json, without_tariff: i64) -> Json {
    let num = |v: &Json, k: &str| v.get(k).and_then(Json::as_f64);
    let estimated = num(a, "estimated_wh").unwrap_or(0.0);
    let wh = num(a, "measured_wh").unwrap_or(0.0) + estimated;
    let mut v = json!({ "from": a["from"], "to": a["to"], "wh": round(wh, 1) });
    for k in ["currency", "energy_cost", "fixed_cost", "cost"] {
        if let Some(x) = a.get(k) {
            v[k] = x.clone();
        }
    }
    let mut d = json!({});
    if let Some(cost) = num(a, "cost") {
        d["cost"] = json!(round(b.amount - cost, 4));
        if b.amount != 0.0 {
            d["share"] = json!(round((b.amount - cost) / b.amount.abs() * 100.0, 1));
        }
    }
    if let Some(e) = b.energy_kwh {
        d["energy_kwh"] = json!(round(e - wh / 1000.0, 3));
    }
    if let Some(f) = b.fixed {
        d["fixed"] = json!(round(f - num(a, "fixed_cost").unwrap_or(0.0), 4));
    }
    v["difference"] = d;
    if let Some(h) = a["fixed_price_hours"].as_i64().filter(|h| *h > 0) {
        v["fixed_price_hours"] = json!(h);
    }
    if let Some(f) = a.get("flags") {
        v["flags"] = f.clone();
    }
    if estimated > 0.0 {
        v["estimated_wh"] = json!(round(estimated, 1));
    }
    let empty = a["days"].as_array().map_or(0, |days| {
        days.iter()
            .filter(|d| num(d, "measured_wh").unwrap_or(0.0) + num(d, "estimated_wh").unwrap_or(0.0) <= 0.0)
            .count()
    });
    if empty > 0 {
        v["days_without_data"] = json!(empty);
    }
    if without_tariff > 0 {
        v["days_without_tariff"] = json!(without_tariff);
    }
    v
}

/// A bill's check, worked out now: `GET /energy`'s answer for `p` from the
/// bill's first day's midnight to the midnight after its last.
async fn check(core: &Arc<Core>, p: &Principal, b: &Bill, now: i64) -> Result<Json, ApiError> {
    let (tz, first_tariff) = {
        let m = lock(&core.model);
        let first = m
            .tariffs
            .of(&p.home)
            .map(|(t, _)| t.of(ELECTRICITY).first().map(|x| x.valid_from));
        (m.tz_of(&p.home).clone(), first)
    };
    // The bill's days before the first tariff: all of them without one.
    let without_tariff = match first_tariff.flatten() {
        Some(Some(day)) => (day.min(b.to + 1) - b.from).max(0),
        Some(None) => 0,
        None => b.to - b.from + 1,
    };
    let q = EnergyQuery {
        from: Some(format_rfc3339(tz.at_day_time(b.from, 0))),
        to: Some(format_rfc3339(tz.at_day_time(b.to + 1, 0))),
        ..Default::default()
    };
    let a = figures(core, p, &q, now).await?;
    Ok(check_of(b, &a, without_tariff))
}

// ------------------------------------------------------------------ who

/// Whether `p` may see the home's whole figures, by its roles (Decision
/// 25, as `GET /energy` gives them): an administrator, someone who may see
/// one of its grid parts, in a home without one one of its home parts, and
/// in a home with neither someone who may see every part counted.
pub fn sees_whole(m: &Model, p: &Principal) -> bool {
    if p.is_admin() {
        return true;
    }
    let found = gather(m, p, None);
    let seen = |r: super::roles::Role| found.counted.iter().any(|c| c.role == r && c.visible);
    let has = |r: super::roles::Role| found.counted.iter().any(|c| c.role == r);
    if has(super::roles::Role::Grid) {
        return seen(super::roles::Role::Grid);
    }
    if has(super::roles::Role::Home) {
        return seen(super::roles::Role::Home);
    }
    found.counted.iter().all(|c| c.visible)
}

fn may_see(core: &Core, p: &Principal) -> Result<(), ApiError> {
    if sees_whole(&lock(&core.model), p) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "a bill is the whole home's: only someone who may see the home's whole figures sees it",
        ))
    }
}

fn may_configure(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only someone who may configure the home enters or removes a bill",
        ))
    }
}

// ------------------------------------------------------------------ storage

/// A home's bills as stored; one that does not read is passed over.
pub fn read_all(conn: &Connection, home: &str) -> Result<Vec<Bill>, String> {
    let mut st = conn
        .prepare_cached("SELECT doc FROM energy_bill WHERE home = ?1")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([home], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    Ok(rows
        .flatten()
        .filter_map(|d| serde_json::from_str::<Json>(&d).ok())
        .filter_map(|d| Bill::of(&d))
        .collect())
}

/// Writes a bill of a home.
pub fn write(conn: &Connection, home: &str, b: &Bill) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO energy_bill (home, id, doc) VALUES (?1, ?2, ?3)",
        params![home, b.id, b.doc().to_string()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/bills", get(list).post(add))
        .route("/energy/bills/{id}", delete(remove))
}

#[derive(Deserialize)]
struct ListQuery {
    medium: Option<String>,
}

async fn list(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<ListQuery>) -> R {
    may_see(&core, &p)?;
    if let Some(md) = &q.medium
        && !MEDIA.contains(&md.as_str())
    {
        return Err(ApiError::invalid("/medium", "electricity, gas, water or heat"));
    }
    let home = p.home.clone();
    let mut bills = core.db.call(move |dbs| read_all(&dbs.home, &home)).await?;
    bills.retain(|b| q.medium.as_deref().is_none_or(|m| b.medium == m));
    bills.sort_by(|a, b| b.to.cmp(&a.to).then(b.added.cmp(&a.added)).then(a.id.cmp(&b.id)));
    let now = now_ms();
    let mut out = Vec::with_capacity(bills.len());
    for b in &bills {
        out.push(b.json(check(&core, &p, b, now).await?));
    }
    ok(json!(out))
}

async fn add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    crate::api::Body(body): crate::api::Body<Json>,
) -> R {
    may_configure(&p)?;
    may_see(&core, &p)?;
    let now = now_ms();
    let today = lock(&core.model).tz_of(&p.home).local_day(now);
    let b = parse(
        &body,
        today,
        homesm_base::ids::new("eb_"),
        now,
        Some(p.person.clone()),
    )?;
    let (home, b2, by) = (p.home.clone(), b.clone(), p.person.clone());
    let room = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            let n: i64 = tx
                .query_row("SELECT count(*) FROM energy_bill WHERE home = ?1", [&home], |r| {
                    r.get(0)
                })
                .map_err(e)?;
            if n >= MAX_BILLS {
                return Ok(false);
            }
            write(&tx, &home, &b2)?;
            crate::db::record_change(
                &tx,
                Some(&by),
                "energy_bill.added",
                Some(&b2.id),
                None,
                Some(&b2.label()),
            )?;
            tx.commit().map_err(e)?;
            Ok(true)
        })
        .await?;
    if !room {
        return Err(ApiError::conflict(
            "a home keeps at most 500 bills: remove one first",
        ));
    }
    let c = check(&core, &p, &b, now).await?;
    created(b.json(c))
}

/// Enters the bill of a demo's home for the days `from` to `to` as of
/// `added` (demo/past.rs): the home's own figures of these days, its amount
/// and its energy `times` over, as a supplier's meter never says quite the
/// same.
pub(crate) async fn put_past(
    core: &Arc<Core>,
    p: &Principal,
    (from, to): (i64, i64),
    added: i64,
    times: f64,
) -> Result<(), String> {
    let mut b = Bill {
        id: homesm_base::ids::new("eb_"),
        medium: ELECTRICITY.to_owned(),
        from,
        to,
        amount: 0.0,
        energy_kwh: None,
        fixed: None,
        note: None,
        added,
        by: Some(p.person.clone()),
    };
    let own = check(core, p, &b, now_ms()).await.map_err(|e| e.message)?;
    let num = |k: &str| own.get(k).and_then(Json::as_f64);
    let fixed = num("fixed_cost").unwrap_or(0.0);
    let Some(cost) = num("cost") else {
        return Err("a bill: the home has no tariff for its days".into());
    };
    b.amount = round((cost - fixed) * times + fixed, 2);
    b.energy_kwh = num("wh").map(|wh| (wh / 1000.0 * times).round());
    b.fixed = num("fixed_cost").map(|f| round(f, 2));
    let home = p.home.clone();
    core.db.call(move |dbs| write(&dbs.home, &home, &b)).await
}

async fn remove(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_configure(&p)?;
    may_see(&core, &p)?;
    let (home, by) = (p.home.clone(), p.person.clone());
    let gone = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let tx = dbs.home.unchecked_transaction().map_err(e)?;
            let label = read_all(&tx, &home)?
                .into_iter()
                .find(|b| b.id == id)
                .map(|b| b.label());
            let Some(label) = label else { return Ok(false) };
            tx.execute(
                "DELETE FROM energy_bill WHERE home = ?1 AND id = ?2",
                params![home, id],
            )
            .map_err(e)?;
            crate::db::record_change(
                &tx,
                Some(&by),
                "energy_bill.removed",
                Some(&id),
                Some(&label),
                None,
            )?;
            tx.commit().map_err(e)?;
            Ok(true)
        })
        .await?;
    if !gone {
        return Err(ApiError::not_found("bill"));
    }
    no_content()
}

#[cfg(test)]
mod tests;
