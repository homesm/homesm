//! The weekly line and the monthly letter (docs/contracts/api.md, "The
//! weekly line and the monthly letter"; architecture.md, "Energy").
//!
//! **The facts** (`GET /energy/digest`, [`facts`]): a week (Monday to
//! Sunday) or a calendar month of the home's time zone, for one person, as
//! `GET /energy` gives them to that person (the devices they may see; a part
//! in a room given to someone else in the totals only): its energy and cost
//! against its usual (the sum of its days', usual.rs), a month also against
//! the same month a year before, the days the home was away, the two named
//! parts that changed it the most, always on at its end (always_on.rs) and
//! for a month one suggestion. Worked out when asked; nothing is kept. Each
//! distinct day's figures are read once per person ([`usual::Memo`]): a
//! month and the 6 weeks before it are 73 days, each one `GET /energy` of a
//! closed day, beside the month's own and the month a year before.
//!
//! **Sending** ([`next_due`], [`due`] on the shared timer,
//! `commands::deadlines`): each Monday at [`WEEK_AT`] and on the 1st at
//! [`MONTH_AT`] home time, for the week or month before, to each person of
//! the home whose switch is on (by default those who live there but Young
//! ones): the line to their notifications only, the letter to their outside
//! channels too, in their language (digest_words.rs). `state.db`
//! (`energy_digest_sent`) keeps the last period sent per home and kind,
//! saved before anything goes: a start the same local day sends what the
//! hub missed, a later day skips it, and none goes twice. Each person's
//! switches are `home.db`'s `energy_digest`, a row once they chose.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use homesm_base::time::{MINUTE, civil_from_days, days_from_civil, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::headline::{comfort, direction, share};
use super::usual::{self, Memo, PartId, Usual};
use super::{EnergyQuery, always_on, digest_words, figures, first_hour, first_stored_hour, gather, round};
use crate::api::{ApiError, Auth, Body, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::model::Model;
use crate::presence::modes;

/// When the weekly line goes, home time: Monday at 08:00.
pub const WEEK_AT: u32 = 8 * 3600;
/// When the monthly letter goes, home time: the 1st at 09:00.
pub const MONTH_AT: u32 = 9 * 3600;
/// The least change of a part against its own usual, for each day of the
/// period that has begun, that makes it a reason.
pub const REASON_WH_A_DAY: f64 = 100.0;
/// Reasons, at most.
pub const REASONS: usize = 2;
/// The least power of a part that a suggestion names.
pub const SUGGEST_W: f64 = 5.0;
/// The cause of the line and the letter.
pub const CAUSE_ID: &str = "energy_digest";
/// After a failure, the timer tries again after this.
const RETRY_MS: i64 = MINUTE;
/// A year, in hours, as always on counts it.
const YEAR_HOURS: f64 = 8_760.0;
/// Before this the clock was never set (2026-01-01): nothing is due.
const CLOCK_FLOOR_MS: i64 = crate::chat::todo::CLOCK_FLOOR_MS;

/// A week or a month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Week,
    Month,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Week, Kind::Month];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Week => "week",
            Kind::Month => "month",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Its time of day, home time, in seconds since midnight.
    fn at(self) -> u32 {
        match self {
            Kind::Week => WEEK_AT,
            Kind::Month => MONTH_AT,
        }
    }
}

// ------------------------------------------------------------------ the periods

/// The period of `kind` that holds `t`: its start and its end.
pub(crate) fn period(tz: &TimeZone, kind: Kind, t: i64) -> (i64, i64) {
    (
        crate::helpers::period_start(tz, kind.as_str(), t),
        crate::helpers::period_next(tz, kind.as_str(), t),
    )
}

/// The last period of `kind` that has ended by `now`.
fn last_closed(tz: &TimeZone, kind: Kind, now: i64) -> (i64, i64) {
    period(tz, kind, period(tz, kind, now).0 - 1)
}

/// The moment the line or letter of the period that ends at `end` (a local
/// midnight) goes: that local day at the kind's time.
fn slot(tz: &TimeZone, kind: Kind, end: i64) -> i64 {
    tz.at_day_time(tz.local_day(end), kind.at())
}

/// The latest moment one of `kind` was due by `now`, and the start of the
/// period it is of.
pub(crate) fn last_slot(tz: &TimeZone, kind: Kind, now: i64) -> (i64, i64) {
    let current = period(tz, kind, now).0;
    let s = slot(tz, kind, current);
    if s <= now {
        return (s, period(tz, kind, current - 1).0);
    }
    let before = period(tz, kind, current - 1).0;
    (slot(tz, kind, before), period(tz, kind, before - 1).0)
}

/// The first moment after `now` one of `kind` is due.
fn next_slot(tz: &TimeZone, kind: Kind, now: i64) -> i64 {
    let (current, next) = period(tz, kind, now);
    let s = slot(tz, kind, current);
    if s > now { s } else { slot(tz, kind, next) }
}

/// When one of `kind` is next due in a home whose last period of the kind
/// sent began at `sent`: the moment the last was due, while its period was
/// not sent and it is still that local day (the core started after the hub
/// was off at its time); else the next moment. A day missed is skipped.
pub(crate) fn due_at(tz: &TimeZone, kind: Kind, sent: Option<i64>, now: i64) -> i64 {
    let (s, start) = last_slot(tz, kind, now);
    if sent.is_none_or(|x| x < start) && tz.local_day(s) == tz.local_day(now) {
        s
    } else {
        next_slot(tz, kind, now)
    }
}

/// A local day as `YYYY-MM-DD`.
fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

// ------------------------------------------------------------------ the facts

/// What `GET /energy/digest` is asked.
#[derive(Deserialize, Default)]
struct DigestQuery {
    period: Option<String>,
    at: Option<String>,
}

async fn get_digest(State(core): St, Auth(p): Auth, Query(q): Query<DigestQuery>) -> R {
    let kind = q
        .period
        .as_deref()
        .and_then(Kind::parse)
        .ok_or_else(|| ApiError::invalid("/period", "week or month"))?;
    let now = now_ms();
    let at =
        q.at.as_deref()
            .map(|a| super::instant("/at", a))
            .transpose()?
            .map(|a| a.min(now));
    ok(facts(&core, &p, kind, at, now).await?)
}

/// A change against a figure as the headline has it: each a share of the
/// other's, the direction by the cost when it has a share (`priced`), else
/// by the energy; with neither, about while the energy is 0.
fn change_of(wh: f64, cost: Option<f64>, other_wh: f64, other_cost: Option<f64>, priced: bool) -> Json {
    let energy = share(wh, other_wh);
    let mut c = json!({ "energy": energy });
    let mut by = energy;
    if priced {
        let x = cost.zip(other_cost).and_then(|(a, b)| share(a, b));
        c["cost"] = json!(x);
        by = x.or(energy);
    }
    c["direction"] = json!(match by {
        Some(x) => direction(x),
        None if wh <= 0.0 => "about",
        None => "more",
    });
    c
}

/// An answer's energy, measured and estimated together.
fn wh_of(v: &Json) -> f64 {
    v["measured_wh"].as_f64().unwrap_or(0.0) + v["estimated_wh"].as_f64().unwrap_or(0.0)
}

fn id_of(v: &Json) -> Option<PartId> {
    Some((v["device"].as_str()?.to_owned(), v["part"].as_str()?.to_owned()))
}

/// The parts never named: those that heat, cool or make hot water, and an
/// energy-from-power helper counting one (`counts`).
fn never(m: &Model, counts: &BTreeMap<PartId, PartId>, id: &PartId) -> bool {
    comfort(m, id) || counts.get(id).is_some_and(|c| comfort(m, c))
}

/// For each part counted for `p` that is an energy-from-power helper, the
/// part it counts.
fn counts_of(m: &Model, p: &Principal) -> BTreeMap<PartId, PartId> {
    gather(m, p, None)
        .counted
        .into_iter()
        // The parts the person sees (the others are in the structure too).
        .filter(|c| c.visible)
        .filter_map(|c| Some(((c.device, c.part), c.counts?)))
        .collect()
}

/// The parts that changed the period the most against their own usual: the
/// two that fell the most with `less`, else the two that rose the most, each
/// by at least [`REASON_WH_A_DAY`] for each of `days`; only those the
/// period's answer or the usual's days name (`parts`), never one of
/// [`never`].
fn reasons(
    m: &Model,
    counts: &BTreeMap<PartId, PartId>,
    answer: &Json,
    u: &Usual,
    less: bool,
    days: usize,
) -> Vec<Json> {
    let now: BTreeMap<PartId, (f64, Option<f64>)> = answer["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| Some((id_of(x)?, (x["wh"].as_f64().unwrap_or(0.0), x["cost"].as_f64()))))
        .collect();
    let priced = answer["currency"].is_string();
    let least = REASON_WH_A_DAY * days as f64;
    let ids: BTreeSet<&PartId> = now.keys().chain(u.parts.keys()).collect();
    let mut found: Vec<(f64, &PartId, Json)> = ids
        .into_iter()
        .filter(|id| !never(m, counts, id))
        .filter_map(|id| {
            let (wh, cost) = now.get(id).copied().unwrap_or((0.0, None));
            let (uwh, ucost) = u.parts.get(id).copied().unwrap_or((0.0, None));
            let change = wh - uwh;
            let fits = if less { -change >= least } else { change >= least };
            if !fits {
                return None;
            }
            let mut v =
                json!({ "device": id.0, "part": id.1, "wh": round(wh, 1), "usual_wh": round(uwh, 1) });
            if priced {
                v["cost_change"] = json!(round(cost.unwrap_or(0.0) - ucost.unwrap_or(0.0), 4));
            }
            Some((change.abs(), id, v))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    found.into_iter().take(REASONS).map(|x| x.2).collect()
}

/// Always on as the digest gives it: the figure, whether some of it is
/// estimated, its yearly cost, and the largest part it names.
fn always_on_of(a: &Json) -> Json {
    let mut v = json!({
        "watts": a["watts"].as_f64(),
        "estimated": a["estimated_watts"].as_f64().is_some_and(|e| e > 0.0),
    });
    if let Some(c) = a["year_cost"].as_f64() {
        v["year_cost"] = json!(c);
    }
    if let Some(x) = a["parts"].as_array().and_then(|p| p.first()) {
        let watts = x["watts"].as_f64().unwrap_or(0.0);
        let mut part = json!({ "device": x["device"], "part": x["part"], "watts": watts, "how": x["how"],
            "estimated": x["estimated"].as_bool().unwrap_or(false) });
        if let Some(price) = a["price"].as_f64() {
            part["year_cost"] = json!(round(round(watts * YEAR_HOURS, 0) / 1000.0 * price, 2));
        }
        v["part"] = part;
    }
    v
}

/// The month's suggestion from always on's parts (the largest first): the
/// one with the most power when off by its estimate, else the largest, each
/// at least [`SUGGEST_W`] and never one of [`never`]; null when none fits.
fn suggestion(m: &Model, counts: &BTreeMap<PartId, PartId>, a: &Json) -> Json {
    let parts: Vec<&Json> = a["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["watts"].as_f64().is_some_and(|w| w >= SUGGEST_W))
        .filter(|x| id_of(x).is_some_and(|id| !never(m, counts, &id)))
        .collect();
    let pick = parts
        .iter()
        .find(|x| x["how"] == "off_watts")
        .map(|x| ("off_power", *x))
        .or_else(|| parts.first().map(|x| ("always_on", *x)));
    let Some((key, x)) = pick else {
        return Json::Null;
    };
    let watts = x["watts"].as_f64().unwrap_or(0.0);
    let year_wh = round(watts * YEAR_HOURS, 0);
    let mut v =
        json!({ "key": key, "device": x["device"], "part": x["part"], "watts": watts, "year_wh": year_wh });
    if let Some(price) = a["price"].as_f64() {
        v["year_cost"] = json!(round(year_wh / 1000.0 * price, 2));
    }
    v
}

/// The same calendar month a year before the month from `from`, against
/// this one (`wh`, `cost`), as `GET /energy`'s `compare=last_year` gives
/// it: null when the person's counting began after it began (the first
/// hourly row of any part counted for them, none of a part with rows), or
/// nothing was counted then.
async fn last_year(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    from: i64,
    (wh, cost, priced): (f64, Option<f64>, bool),
    now: i64,
) -> Result<Json, ApiError> {
    let c = tz.civil(from);
    let start = tz.at_day_time(days_from_civil(c.year - 1, c.month, 1), 0);
    let values = usual::row_values(core, p);
    let first = core
        .db
        .call(move |dbs| {
            let mut best: Option<i64> = None;
            for v in values {
                if let Some(s) = first_stored_hour(&dbs.stats, v)? {
                    best = Some(best.map_or(s, |b| b.min(s)));
                }
            }
            Ok(best)
        })
        .await?;
    if first.is_none_or(|f| f > first_hour(start)) {
        return Ok(Json::Null);
    }
    // The month with `compare=last_year`: its compared
    // answer, the same local dates a year before, worked out as the month is.
    let q = EnergyQuery {
        period: Some("month".into()),
        at: Some(format_rfc3339(from)),
        compare: Some("last_year".into()),
        ..EnergyQuery::default()
    };
    let asked = figures(core, p, &q, now).await?;
    let a = &asked["compare"];
    let then = wh_of(a);
    if then <= 0.0 {
        return Ok(Json::Null);
    }
    let then_cost = a["energy_cost"].as_f64();
    let mut v = json!({
        "from": a["from"], "to": a["to"],
        "measured_wh": a["measured_wh"], "estimated_wh": a["estimated_wh"],
        "change": change_of(wh, cost, then, then_cost, priced),
    });
    if priced && let Some(x) = then_cost {
        v["cost"] = json!(x);
    }
    Ok(v)
}

/// How many local days of `from` to `as_of` (each cut to it) the home spent
/// at least half of in Holiday or Away.
async fn away_days(
    core: &Arc<Core>,
    home: &str,
    tz: &TimeZone,
    from: i64,
    as_of: i64,
) -> Result<usize, ApiError> {
    if as_of <= from {
        return Ok(0);
    }
    let h = home.to_owned();
    let changes = core.db.call(move |dbs| modes::read(dbs, &h, from, as_of)).await?;
    Ok((tz.local_day(from)..=tz.local_day(as_of - 1))
        .filter(|d| {
            let (a, b) = (
                tz.at_day_time(*d, 0).max(from),
                tz.at_day_time(d + 1, 0).min(as_of),
            );
            modes::away_share(&changes, a, b) >= usual::AWAY
        })
        .count())
}

/// The digest `p` is given at `now` for the period of `kind` that holds
/// `at` (none: the last that has ended).
pub(crate) async fn facts(
    core: &Arc<Core>,
    p: &Principal,
    kind: Kind,
    at: Option<i64>,
    now: i64,
) -> Result<Json, ApiError> {
    let tz = lock(&core.model).tz_of(&p.home).clone();
    let (from, to) = match at {
        Some(a) => period(&tz, kind, a.min(now)),
        None => last_closed(&tz, kind, now),
    };
    let as_of = to.min(now);
    let q = EnergyQuery {
        period: Some(kind.as_str().into()),
        at: Some(format_rfc3339(from)),
        ..EnergyQuery::default()
    };
    let answer = figures(core, p, &q, now).await?;
    let wh = wh_of(&answer);
    let cost = answer["energy_cost"].as_f64();
    let priced = answer["currency"].is_string() && cost.is_some();
    let mut memo = Memo::default();
    let found = usual::of_period_with(core, p, &tz, (from, to), now, &mut memo).await?;
    let ao = always_on::figure(core, p, as_of, now).await?.0;
    let mut v = json!({
        "period": kind.as_str(),
        "from": format_rfc3339(from),
        "to": format_rfc3339(to),
        "as_of": format_rfc3339(as_of),
        "measured_wh": answer["measured_wh"],
        "estimated_wh": answer["estimated_wh"],
        "usual": null,
        "away_days": away_days(core, &p.home, &tz, from, as_of).await?,
        "reasons": [],
        "always_on": always_on_of(&ao),
    });
    if priced {
        v["cost"] = json!(cost);
        v["currency"] = answer["currency"].clone();
    }
    if let Some(f) = answer["fixed_cost"].as_f64() {
        v["fixed_cost"] = json!(f);
    }
    let (m_counts, begun) = {
        let m = lock(&core.model);
        let begun = (tz.local_day(from)..=tz.local_day(as_of - 1)).count();
        (counts_of(&m, p), begun)
    };
    if let Some(u) = &found {
        let mut usual_v = json!({
            "measured_wh": round(u.home.measured_wh, 1),
            "estimated_wh": round(u.home.estimated_wh, 1),
            "days": u.days,
        });
        if priced && let Some(c) = u.home.cost {
            usual_v["cost"] = json!(round(c, 4));
        }
        let change = change_of(wh, cost, u.home.wh(), u.home.cost, priced);
        let less = change["direction"] == "less";
        v["usual"] = usual_v;
        v["change"] = change;
        v["reasons"] = json!(reasons(&lock(&core.model), &m_counts, &answer, u, less, begun));
    }
    if kind == Kind::Month {
        if to <= now {
            v["last_year"] = last_year(core, p, &tz, from, (wh, cost, priced), now).await?;
        }
        v["suggestion"] = suggestion(&lock(&core.model), &m_counts, &ao);
    }
    Ok(v)
}

// ------------------------------------------------------------------ each person's switches

/// Whether a person gets both by default: they live in the home and are no
/// Young one (the people the protective alerts reach).
fn by_default(m: &Model, home: &str, person: &str) -> bool {
    crate::presence::lives_here(m, home, person) && !crate::calendars::kids::is_child(m, home, person)
}

/// A person's own switches, weekly and monthly; none while they never chose.
fn chosen(home: &Connection, h: &str, person: &str) -> Result<Option<(bool, bool)>, String> {
    home.query_row(
        "SELECT weekly, monthly FROM energy_digest WHERE home = ?1 AND person = ?2",
        params![h, person],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The asker's switches as `GET /energy/digest/mine` gives them.
async fn mine(core: &Core, p: &Principal) -> Result<(bool, bool), ApiError> {
    let on = by_default(&lock(&core.model), &p.home, &p.person);
    let (h, person) = (p.home.clone(), p.person.clone());
    let c = core.db.call(move |dbs| chosen(&dbs.home, &h, &person)).await?;
    Ok(c.unwrap_or((on, on)))
}

fn mine_json((weekly, monthly): (bool, bool)) -> Json {
    json!({ "weekly": weekly, "monthly": monthly })
}

async fn get_mine(State(core): St, Auth(p): Auth) -> R {
    ok(mine_json(mine(&core, &p).await?))
}

/// What `PUT /energy/digest/mine` changes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Switches {
    #[serde(default)]
    weekly: Option<bool>,
    #[serde(default)]
    monthly: Option<bool>,
}

async fn put_mine(State(core): St, Auth(p): Auth, Body(b): Body<Switches>) -> R {
    if b.weekly.is_none() && b.monthly.is_none() {
        return Err(ApiError::invalid("/weekly", "weekly, monthly or both"));
    }
    if !lock(&core.model).people.contains_key(&p.person) {
        return Err(ApiError::forbidden(
            "only a person turns the weekly line and the monthly letter on or off for themselves",
        ));
    }
    let (w, m) = mine(&core, &p).await?;
    let now = (b.weekly.unwrap_or(w), b.monthly.unwrap_or(m));
    let (h, person) = (p.home.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO energy_digest (home, person, weekly, monthly) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (home, person) DO UPDATE SET weekly = ?3, monthly = ?4",
                    params![h, person, now.0, now.1],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    ok(mine_json(now))
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/digest", get(get_digest))
        .route("/energy/digest/mine", get(get_mine).put(put_mine))
}

// ------------------------------------------------------------------ the timer

/// What the timer knows, on the core: the last period sent for each home
/// and kind, as `state.db` keeps it, read once after the start.
#[derive(Debug, Default)]
pub struct Timer {
    looked: bool,
    sent: BTreeMap<(String, Kind), i64>,
    running: bool,
    retry: Option<i64>,
}

/// When the timer is next needed at `now`: at once before it read what was
/// sent; none while it runs, or while the clock was never set; else the
/// earliest moment one is due in any home.
fn next_at(core: &Core, t: &Timer, now: i64) -> Option<i64> {
    if t.running {
        return None;
    }
    if let Some(r) = t.retry {
        return Some(r);
    }
    if now < CLOCK_FLOOR_MS {
        return None;
    }
    let m = lock(&core.model);
    // Only the homes with energy on; with none, nothing is due, not even
    // the first look (energy/switch.rs).
    if !m.energy.any() {
        return None;
    }
    if !t.looked {
        return Some(now);
    }
    m.homes()
        .iter()
        .filter(|h| m.energy.on(&h.id))
        .flat_map(|h| Kind::ALL.map(|k| (h.id.as_str(), k)))
        .map(|(h, k)| due_at(m.tz_of(h), k, t.sent.get(&(h.to_owned(), k)).copied(), now))
        .min()
}

/// The next of the timer's moments; none in safe mode or a demo.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() || core.is_demo() {
        return None;
    }
    next_at(core, &lock(&core.energy_digest), now_ms())
}

/// On every wake of the deadlines' task: when one is due, it is sent in a
/// task of its own, and the timer set again after it.
pub fn due(core: &Arc<Core>) {
    if core.is_safe_mode() || core.is_demo() {
        return;
    }
    let now = now_ms();
    {
        let mut t = lock(&core.energy_digest);
        if next_at(core, &t, now).is_none_or(|x| x > now) {
            return;
        }
        t.running = true;
        t.retry = None;
    }
    let core = core.clone();
    tokio::spawn(async move {
        let r = run_due(&core, now).await;
        {
            let mut t = lock(&core.energy_digest);
            t.running = false;
            t.retry = r.as_ref().err().map(|_| now_ms() + RETRY_MS);
        }
        if let Err(e) = r {
            tracing::warn!("energy digest: tried again in a minute: {e}");
        }
        core.wake.notify_one();
    });
}

/// Sends what is due at `now`: reads what was sent once, then for each
/// home and kind due, saves its period as sent and sends it to its people.
pub(crate) async fn run_due(core: &Arc<Core>, now: i64) -> Result<(), String> {
    if !lock(&core.energy_digest).looked {
        let rows: Vec<(String, String, i64)> = core
            .db
            .call(|dbs| {
                let mut st = dbs
                    .state
                    .prepare("SELECT home, kind, start FROM energy_digest_sent")
                    .map_err(|e| e.to_string())?;
                let rows = st
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                Ok(rows)
            })
            .await?;
        let mut t = lock(&core.energy_digest);
        for (h, k, s) in rows {
            if let Some(k) = Kind::parse(&k) {
                t.sent.insert((h, k), s);
            }
        }
        t.looked = true;
    }
    let due: Vec<(String, Kind, i64)> = {
        let t = lock(&core.energy_digest);
        let m = lock(&core.model);
        let mut out = Vec::new();
        for h in m.homes().into_iter().filter(|h| m.energy.on(&h.id)) {
            let tz = m.tz_of(&h.id);
            for k in Kind::ALL {
                let sent = t.sent.get(&(h.id.clone(), k)).copied();
                if due_at(tz, k, sent, now) <= now {
                    out.push((h.id.clone(), k, last_slot(tz, k, now).1));
                }
            }
        }
        out
    };
    for (home, kind, start) in due {
        // Saved before anything goes: a write that fails sends nothing.
        let (h, k) = (home.clone(), kind.as_str());
        core.db
            .call(move |dbs| {
                dbs.state
                    .execute(
                        "INSERT OR REPLACE INTO energy_digest_sent (home, kind, start) VALUES (?1, ?2, ?3)",
                        params![h, k, start],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await?;
        lock(&core.energy_digest).sent.insert((home.clone(), kind), start);
        send(core, &home, kind, start, now).await;
    }
    Ok(())
}

/// The people of `home` whose switch of `kind` is on, each as they ask.
async fn recipients(core: &Arc<Core>, home: &str, kind: Kind) -> Result<Vec<Principal>, String> {
    let h = home.to_owned();
    let chosen: BTreeMap<String, (bool, bool)> = core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT person, weekly, monthly FROM energy_digest WHERE home = ?1")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![h], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
                .map_err(|e| e.to_string())?
                .collect::<Result<BTreeMap<_, _>, _>>()
                .map_err(|e| e.to_string())?;
            Ok(rows)
        })
        .await?;
    let m = lock(&core.model);
    Ok(m.people
        .keys()
        .filter(|person| match chosen.get(*person) {
            Some((weekly, monthly)) => match kind {
                Kind::Week => *weekly,
                Kind::Month => *monthly,
            },
            None => by_default(&m, home, person),
        })
        .filter_map(|person| crate::pictures::asker(&m, home, person))
        .collect())
}

/// Sends the period of `kind` from `start` to each of the home's people
/// whose switch is on, from their own figures; nothing to one whose figures
/// count no energy and have no usual.
async fn send(core: &Arc<Core>, home: &str, kind: Kind, start: i64, now: i64) {
    let people = match recipients(core, home, kind).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("energy digest of {home}: {e}");
            return;
        }
    };
    for p in people {
        let d = match facts(core, &p, kind, Some(start), now).await {
            Ok(d) => d,
            Err(e) => {
                tracing::info!("energy digest of {home} for {}: {}", p.person, e.message);
                continue;
            }
        };
        if d["usual"].is_null() && wh_of(&d) <= 0.0 {
            continue;
        }
        tell(core, home, &p.person, kind, &d, now);
    }
}

/// A part's name as the person knows it: its device's, with the part's own
/// where the device has several.
fn name(m: &Model, device: &str, part: &str) -> String {
    let Some(d) = m.devices.get(device) else {
        return device.to_owned();
    };
    if d.info.parts.len() <= 1 {
        return d.name.clone();
    }
    let own = d
        .parts
        .get(part)
        .and_then(|o| o.name.clone())
        .or_else(|| d.part(part).and_then(|x| x.label.clone()));
    match own {
        Some(n) if n.to_lowercase().contains(&d.name.to_lowercase()) => n,
        Some(n) => format!("{} · {n}", d.name),
        None if part == "main" => d.name.clone(),
        None => format!("{} · {part}", d.name),
    }
}

/// The page the button opens: the Energy page on the period.
fn link(kind: Kind, day: i64) -> String {
    format!("/energy?period={}&day={}", kind.as_str(), date(day))
}

/// Tells one person their line or letter, in their language.
fn tell(core: &Arc<Core>, home: &str, person: &str, kind: Kind, d: &Json, now: i64) {
    let (lang, title, text, day) = {
        let m = lock(&core.model);
        let tz = m.tz_of(home);
        let from = d["from"]
            .as_str()
            .and_then(homesm_base::time::parse_rfc3339)
            .unwrap_or(now);
        let day = tz.local_day(from);
        let lang = m.locale_of(person);
        let (y, mo, _) = civil_from_days(day);
        let named = |device: &str, part: &str| name(&m, device, part);
        let (title, text) = match kind {
            Kind::Week => (None, digest_words::line(&lang, d)),
            Kind::Month => {
                let (t, body) = digest_words::letter(&lang, d, (y, mo), &named);
                (Some(t), body)
            }
        };
        (lang, title, text, day)
    };
    let show = homesm_rules::NotifyAction {
        id: "show".into(),
        label: digest_words::words(&lang).show.into(),
        link: Some(link(kind, day)),
    };
    let cause = Cause::new(CauseBy::System, CAUSE_ID);
    match kind {
        // Kept in HomeSM, never on the channels: no push, so no quiet hours.
        Kind::Week => {
            crate::automation::keep_one(
                core,
                home,
                person,
                None,
                &text,
                "low",
                std::slice::from_ref(&show),
                &cause,
                now,
            );
        }
        Kind::Month => {
            let importance = if crate::quiet::silences(core, home, now) {
                "low"
            } else {
                "normal"
            };
            crate::automation::notify_one(
                core,
                home,
                person,
                title.as_deref(),
                &text,
                importance,
                std::slice::from_ref(&show),
                &cause,
                now,
            );
        }
    }
}

#[cfg(test)]
pub(crate) fn sent_of(core: &Core, home: &str, kind: Kind) -> Option<i64> {
    lock(&core.energy_digest)
        .sent
        .get(&(home.to_owned(), kind))
        .copied()
}

#[cfg(test)]
pub(crate) fn restart(core: &Core) {
    *lock(&core.energy_digest) = Timer::default();
}

#[cfg(test)]
pub(crate) fn next_at_for(core: &Core, now: i64) -> Option<i64> {
    next_at(core, &lock(&core.energy_digest), now)
}
