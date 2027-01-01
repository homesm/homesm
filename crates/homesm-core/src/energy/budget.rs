//! Goals and budgets (docs/contracts/api.md, "Goals and budgets";
//! architecture.md, "Energy"): per home one budget in money and one goal in
//! energy drawn per billing period, set by someone who may configure the
//! home, against what the asker's own `GET /energy` gives as spent, with
//! where the mean day of the last 7 closed days leads by the period's end;
//! and the budget alert, a nudge to the people who turn it on for
//! themselves, checked once an hour with the hourly purge.
//!
//! The budget is a document with a format number in `home.db`
//! (`energy_budget`, by home), in the record of changes as
//! `energy_budget.changed`; each person's alert is a row of
//! `energy_budget_alert`, on or off (`active`), with what was sent in the
//! period, which turning it off and on again keeps: the alert goes at most
//! once a passing. Nothing is held in memory: both are read when asked for,
//! and once an hour.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::{get, put};
use homesm_base::time::{DAY, civil_from_days, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use homesm_words::number;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::tariffs::ELECTRICITY;
use super::{EnergyQuery, figures, round};
use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// The format of the stored budget.
pub const FORMAT: i64 = 1;
/// The highest budget, in the home's currency.
pub const MAX_COST: f64 = 1_000_000.0;
/// The highest goal: 1,000,000 kWh.
pub const MAX_ENERGY_WH: f64 = 1_000_000_000.0;
/// The closed days whose mean day the projection takes.
pub const MEAN_DAYS: i64 = 7;
/// How long the projection is back under before passing again alerts again.
pub const UNDER_FOR: i64 = DAY;
/// The cause of the budget alert.
pub const CAUSE_ID: &str = "energy_budget";
/// The page the alert's "Show me" opens.
const LINK: &str = "/energy";

/// A home's budget and goal (`EnergyBudgetSettings`): each none when null or
/// left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub cost: Option<f64>,
    #[serde(default)]
    pub energy_wh: Option<f64>,
}

impl Settings {
    /// Whether the home has a budget or a goal.
    pub fn is_set(&self) -> bool {
        self.cost.is_some() || self.energy_wh.is_some()
    }

    pub(crate) fn check(&self) -> Result<(), ApiError> {
        if !self.is_set() {
            return Err(ApiError::invalid(
                "/cost",
                "a budget, a goal or both; DELETE /energy/budget removes them",
            ));
        }
        let within = |x: Option<f64>, max: f64| x.is_none_or(|x| x.is_finite() && x > 0.0 && x <= max);
        if !within(self.cost, MAX_COST) {
            return Err(ApiError::invalid("/cost", "more than 0 and at most 1,000,000"));
        }
        if !within(self.energy_wh, MAX_ENERGY_WH) {
            return Err(ApiError::invalid(
                "/energy_wh",
                "more than 0 and at most 1,000,000,000 Wh (1,000,000 kWh)",
            ));
        }
        Ok(())
    }

    /// As one version: the stored document, with its format.
    pub fn version(&self) -> Json {
        let mut v = json!({ "format": FORMAT });
        if let Some(c) = self.cost {
            v["cost"] = json!(c);
        }
        if let Some(e) = self.energy_wh {
            v["energy_wh"] = json!(e);
        }
        v
    }

    /// Reads a stored document; one that cannot be read is none.
    pub fn of(text: &str) -> Settings {
        let Ok(Json::Object(mut o)) = serde_json::from_str::<Json>(text) else {
            return Settings::default();
        };
        o.remove("format");
        serde_json::from_value(Json::Object(o)).unwrap_or_default()
    }
}

/// A home's budget and goal as stored; none when it has none.
pub(crate) fn read(home: &Connection, subject: &str) -> Result<Settings, String> {
    let doc: Option<String> = home
        .query_row("SELECT doc FROM energy_budget WHERE home = ?1", [subject], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(doc.map_or_else(Settings::default, |d| Settings::of(&d)))
}

/// A home's budget and goal as one version (`change.schema.json`'s
/// `energy_budget`): neither while it has none.
pub fn snap(home: &Connection, subject: &str) -> Option<Json> {
    read(home, subject).ok().map(|s| s.version())
}

// ------------------------------------------------------------------ the projection

/// A billing period: the query of `GET /energy` for it, its bounds, and
/// whether it is a billing cycle rather than a calendar month.
pub(crate) struct Period {
    pub q: EnergyQuery,
    pub from: i64,
    pub to: i64,
    pub cycle: bool,
}

/// The billing period that holds `at`: the home's electricity billing cycle,
/// from the local midnight of its tariffs' billing day (`billing_day`, on a
/// month's last day in a month shorter than it) to the next cycle's; the
/// calendar month without one, as a billing day of 1 gives it: `GET
/// /energy`'s `period=billing`, whose arithmetic (periods.rs) gives the
/// bounds here too. The home's Energy device takes its period from here too.
pub(crate) fn billing(tz: &TimeZone, billing_day: Option<u32>, at: i64) -> Period {
    let day = billing_day.unwrap_or(1);
    let p = super::periods::holding(tz, super::periods::Kind::Billing(day), at);
    Period {
        q: EnergyQuery {
            period: Some("billing".into()),
            at: Some(format_rfc3339(at)),
            ..Default::default()
        },
        from: p.from,
        to: p.to,
        cycle: day > 1,
    }
}

/// What the budget reads of a home's tariffs (its own, else the
/// installation's default, as `GET /energy` takes them): its electricity's
/// billing day, and the local day each medium's first tariff holds from (none:
/// from the start), by medium, for the media with tariffs.
fn tariffs_of(m: &Model, home: &str) -> (Option<u32>, BTreeMap<&'static str, Option<i64>>) {
    let Some((t, _)) = m.tariffs.of(home) else {
        return (None, BTreeMap::new());
    };
    let day = t.media.get(ELECTRICITY).and_then(|x| x.billing_day);
    let firsts = t
        .media
        .iter()
        .filter_map(|(k, x)| x.tariffs.first().map(|f| (*k, f.valid_from)))
        .collect();
    (day, firsts)
}

/// What is left of a period at a moment: today (a local day), the share of
/// it still to come, and the whole days after it to the period's end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rest {
    pub today: i64,
    pub share: f64,
    pub days: i64,
}

impl Rest {
    /// At `now`, of a period that ends at `to`, in a home's time zone.
    pub fn at(tz: &TimeZone, now: i64, to: i64) -> Rest {
        let today = tz.local_day(now);
        let (start, next) = (tz.at_day_time(today, 0), tz.at_day_time(today + 1, 0));
        let share = ((next - now) as f64 / (next - start).max(1) as f64).clamp(0.0, 1.0);
        let days = (tz.local_day(to - 1) - today).max(0);
        Rest { today, share, days }
    }

    /// The local days of the period from today on, today included.
    pub fn days_left(&self) -> i64 {
        self.days + 1
    }
}

/// The mean day of the closed days measured: what a day uses (its energy,
/// or its energy's cost), and its standing charge, which today's spent holds
/// already.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Mean {
    pub used: f64,
    pub standing: f64,
}

/// Where the pace leads by the period's end: `spent` and, for each day
/// left, the mean day, today counting the share of it still to come.
pub fn ahead(spent: f64, mean: Mean, rest: Rest) -> f64 {
    spent + rest.share * mean.used + rest.days as f64 * (mean.used + mean.standing)
}

/// What a budget or a goal stands at (`EnergyBudgetLine`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub limit: f64,
    pub spent: Option<f64>,
    pub left: Option<f64>,
    pub projected: Option<f64>,
    /// The local day the projection passes the limit on.
    pub pass_on: Option<i64>,
    pub on_track: Option<bool>,
}

impl Line {
    /// Whether the projection passes the limit; none without one.
    pub fn over(&self) -> Option<bool> {
        self.projected.map(|p| p > self.limit)
    }
}

/// The one projection of a budget or a goal, for every reader: `GET
/// /energy/budget`, the budget alert, and the home's Energy device's budget
/// left and its projection. `spent` is none while there is no figure (no
/// cost), `mean` while no closed day was measured.
pub fn project(limit: f64, spent: Option<f64>, mean: Option<Mean>, rest: Rest) -> Line {
    let mut l = Line {
        limit,
        spent,
        left: spent.map(|s| limit - s),
        projected: None,
        pass_on: None,
        on_track: None,
    };
    let (Some(s), Some(m)) = (spent, mean) else {
        return l;
    };
    let projected = ahead(s, m, rest);
    l.projected = Some(projected);
    l.on_track = Some(projected <= limit);
    if s <= limit && projected > limit {
        let tonight = s + rest.share * m.used;
        let per_day = m.used + m.standing;
        l.pass_on = if tonight > limit {
            Some(rest.today)
        } else if per_day > 0.0 {
            let days = ((limit - tonight) / per_day).floor() as i64 + 1;
            Some(rest.today + days.min(rest.days))
        } else {
            None
        };
    }
    l
}

/// The fields of a day of electricity (`GET /energy`'s `days`) that say it
/// had energy.
const DAY_ENERGY: [&str; 8] = [
    "measured_wh",
    "estimated_wh",
    "drawn_wh",
    "returned_wh",
    "produced_wh",
    "charged_wh",
    "discharged_wh",
    "home_wh",
];
/// Those of a day of gas, water or heat (`media`).
const MEDIUM_ENERGY: [&str; 2] = ["volume_l", "wh"];

/// Whether an answer of `GET /energy` has the home's grid part (`grid`).
fn has_grid(a: &Json) -> bool {
    a.get("grid").is_some_and(Json::is_object)
}

/// What a day or a period used, measured and estimated together.
fn used_wh(x: &Json) -> f64 {
    x["measured_wh"].as_f64().unwrap_or(0.0) + x["estimated_wh"].as_f64().unwrap_or(0.0)
}

/// The goal's energy of a period: drawn from the grid where the answer has
/// a grid part (`grid.drawn_wh`), else the home's use.
fn drawn_wh(a: &Json) -> f64 {
    if has_grid(a) {
        a["grid"]["drawn_wh"].as_f64().unwrap_or(0.0)
    } else {
        used_wh(a)
    }
}

/// The goal's energy of one of an answer's days, as [`drawn_wh`].
fn day_drawn_wh(a: &Json, d: &Json) -> f64 {
    if has_grid(a) {
        d["drawn_wh"].as_f64().unwrap_or(0.0)
    } else {
        used_wh(d)
    }
}

/// The day of a medium's (or the answer's own) `days` that starts at `start`.
fn day_at<'a>(x: &'a Json, start: &str) -> Option<&'a Json> {
    x["days"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["start"].as_str() == Some(start))
}

/// The mean day of the closed days `days` (each its local day and its
/// start) of an answer of `GET /energy` for them, as the bill counts a day.
/// A day counts when any medium had energy. Its money, while the answer
/// gives costs, is as the answer's net `cost` is: electricity's day cost
/// less that day's export credit (`credit`), with each medium's day cost
/// (`media`); the days before a counted medium's first tariff (`firsts`, by
/// medium), which no tariff priced, are left out of it. Its standing charge
/// is electricity's and each medium's `fixed_cost` a day charged, with the
/// capacity fee's share. Its energy is the goal's ([`day_drawn_wh`]). What
/// is read is read by name, so that what the answer gains is followed. How
/// many days counted, and the money and energy means; none with none.
fn mean_day(
    a: &Json,
    days: &[(i64, String)],
    firsts: &BTreeMap<&'static str, Option<i64>>,
) -> (usize, Option<Mean>, Option<Mean>) {
    let media = a["media"].as_object();
    let counted: Vec<&str> = std::iter::once(ELECTRICITY)
        .chain(media.into_iter().flat_map(|m| m.keys().map(String::as_str)))
        .collect();
    // A medium's tariffs price a day from their first's day; a medium without
    // tariffs prices none and leaves no day out.
    let from = |medium: &str, day: i64| firsts.get(medium).is_some_and(|f| f.is_none_or(|f| day >= f));
    let priced = |day: i64| {
        counted
            .iter()
            .all(|m| firsts.get(*m).is_none_or(|f| f.is_none_or(|f| day >= f)))
    };
    let (mut n, mut wh, mut k, mut money) = (0usize, 0.0, 0usize, 0.0);
    for (day, start) in days {
        let e = day_at(a, start).unwrap_or(&Json::Null);
        let of_media: Vec<&Json> = media
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(|x| day_at(x, start))
            .collect();
        let energy = DAY_ENERGY
            .iter()
            .any(|f| e[*f].as_f64().is_some_and(|x| x != 0.0))
            || of_media.iter().any(|x| {
                MEDIUM_ENERGY
                    .iter()
                    .any(|f| x[*f].as_f64().is_some_and(|v| v > 0.0))
            });
        if !energy {
            continue;
        }
        n += 1;
        wh += day_drawn_wh(a, e);
        if priced(*day) {
            k += 1;
            money += e["cost"].as_f64().unwrap_or(0.0) - e["credit"].as_f64().unwrap_or(0.0)
                + of_media.iter().filter_map(|x| x["cost"].as_f64()).sum::<f64>();
        }
    }
    if n == 0 {
        return (0, None, None);
    }
    // A standing charge a day: of the days it holds (`days_charged`), else of
    // the days its medium's tariffs priced.
    let charged = |medium: &str| days.iter().filter(|(d, _)| from(medium, *d)).count() as f64;
    let per_day = |x: &Json, medium: &str| {
        let f = x["fixed_cost"].as_f64().unwrap_or(0.0);
        let c = x["days_charged"].as_f64().unwrap_or_else(|| charged(medium));
        if c > 0.0 { f / c } else { 0.0 }
    };
    let mut standing = per_day(a, ELECTRICITY);
    for (medium, x) in media.into_iter().flatten() {
        standing += per_day(x, medium);
    }
    if let Some(fee) = a["capacity"]["fee"].as_f64()
        && charged(ELECTRICITY) > 0.0
    {
        standing += fee / charged(ELECTRICITY);
    }
    let money = (a.get("currency").is_some() && k > 0).then(|| Mean {
        used: money / k as f64,
        standing,
    });
    (
        n,
        money,
        Some(Mean {
            used: wh / n as f64,
            standing: 0.0,
        }),
    )
}

/// What a home's budget and goal stand at for one person (`EnergyBudget`),
/// from their own figures.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub from: i64,
    pub to: i64,
    /// The period is a billing cycle, not a calendar month.
    pub cycle: bool,
    pub rest: Rest,
    /// How many of the last closed days were measured; none while neither a
    /// budget nor a goal is set, when no figure is read.
    pub measured: Option<usize>,
    pub currency: Option<String>,
    pub budget: Option<Line>,
    pub goal: Option<Line>,
    /// Where the pace leads the period's cost and energy, whichever of the
    /// two is set: the alert says money beside energy.
    pub cost_ahead: Option<f64>,
    pub energy_ahead: Option<f64>,
}

/// A home's budget and goal for `p` at `now`, from `GET /energy`'s answers
/// for `p`: of the period so far, and of the last closed days.
pub(crate) async fn standing(
    core: &Arc<Core>,
    p: &Principal,
    set: Settings,
    now: i64,
) -> Result<Standing, ApiError> {
    let (tz, (day, firsts)) = {
        let m = lock(&core.model);
        (m.tz_of(&p.home).clone(), tariffs_of(&m, &p.home))
    };
    let Period { q, from, to, cycle } = billing(&tz, day, now);
    let rest = Rest::at(&tz, now, to);
    let mut st = Standing {
        from,
        to,
        cycle,
        rest,
        measured: None,
        currency: None,
        budget: None,
        goal: None,
        cost_ahead: None,
        energy_ahead: None,
    };
    if !set.is_set() {
        // No figure is read, but the currency a budget would be in is said.
        st.currency = currency_of(&lock(&core.model), &p.home);
        return Ok(st);
    }
    let period = figures(core, p, &q, now).await?;
    let first = rest.today - MEAN_DAYS;
    let midnight = |d: i64| format_rfc3339(tz.at_day_time(d, 0));
    let closed = EnergyQuery {
        from: Some(midnight(first)),
        to: Some(midnight(rest.today)),
        ..Default::default()
    };
    let days = figures(core, p, &closed, now).await?;
    let starts: Vec<(i64, String)> = (first..rest.today).map(|d| (d, midnight(d))).collect();
    let (n, cost_day, energy_day) = mean_day(&days, &starts, &firsts);
    let spent_wh = drawn_wh(&period);
    let spent_cost = period["cost"].as_f64();
    st.measured = Some(n);
    st.currency = period["currency"].as_str().map(str::to_owned);
    st.budget = set.cost.map(|l| project(l, spent_cost, cost_day, rest));
    st.goal = set
        .energy_wh
        .map(|l| project(l, Some(spent_wh), energy_day, rest));
    st.cost_ahead = spent_cost.zip(cost_day).map(|(s, m)| ahead(s, m, rest));
    st.energy_ahead = energy_day.map(|m| ahead(spent_wh, m, rest));
    Ok(st)
}

/// The home's currency, where `GET /energy` takes it: its electricity
/// tariffs' (its own, else the installation's default, tariffs.rs); none
/// while it has none.
fn currency_of(m: &Model, home: &str) -> Option<String> {
    let (t, _) = m.tariffs.of(home)?;
    (!t.of(super::tariffs::ELECTRICITY).is_empty()).then(|| t.currency.clone())
}

/// A local day as a date (`2026-11-27`).
fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn line_json(l: Option<Line>, digits: i32) -> Json {
    let Some(l) = l else { return Json::Null };
    let r = |x: Option<f64>| x.map(|x| round(x, digits));
    json!({
        "limit": l.limit,
        "spent": r(l.spent),
        "left": r(l.left),
        "projected": r(l.projected),
        "pass_on": l.pass_on.map(date),
        "on_track": l.on_track,
    })
}

impl Standing {
    /// As the API answers it, with whether the asker turned the alert on.
    pub fn json(&self, alert: bool) -> Json {
        let mut v = json!({
            "from": format_rfc3339(self.from),
            "to": format_rfc3339(self.to),
            "days_left": self.rest.days_left(),
            "budget": line_json(self.budget, 4),
            "goal": line_json(self.goal, 1),
            "alert": alert,
        });
        if let Some(n) = self.measured {
            v["days_measured"] = json!(n);
        }
        if let Some(c) = &self.currency {
            v["currency"] = json!(c);
        }
        v
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route(
            "/energy/budget",
            get(get_budget).put(put_budget).delete(delete_budget),
        )
        .route("/energy/budget/alert", put(put_alert))
}

/// Whether a person turned the home's budget alert on for themselves.
fn alert_on(home: &Connection, h: &str, person: &str) -> Result<bool, String> {
    home.query_row(
        "SELECT 1 FROM energy_budget_alert WHERE home = ?1 AND person = ?2 AND active = 1",
        params![h, person],
        |_| Ok(()),
    )
    .optional()
    .map(|x| x.is_some())
    .map_err(|e| e.to_string())
}

/// The answer of `GET /energy/budget` for `p` at `now`.
async fn answer(core: &Arc<Core>, p: &Principal, now: i64) -> Result<Json, ApiError> {
    let (home, person) = (p.home.clone(), p.person.clone());
    let (set, alert) = core
        .db
        .call(move |dbs| Ok((read(&dbs.home, &home)?, alert_on(&dbs.home, &home, &person)?)))
        .await?;
    Ok(standing(core, p, set, now).await?.json(alert))
}

fn need_configure(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only someone who may configure the home sets its budget and goal",
        ))
    }
}

/// Stores a home's budget and goal, or removes them, with the change in the
/// record; nothing when they stay as they are. Only while the home stands,
/// checked in the same call on the database thread, where its removal or
/// its move away forgets its budget: a change that raced them brings
/// nothing back (`404 not_found`).
async fn store(core: &Core, p: &Principal, set: Settings) -> Result<(), ApiError> {
    let (home, by) = (p.home.clone(), p.person.clone());
    let stood = core
        .db
        .call(move |dbs| {
            let stands = dbs
                .home
                .query_row(
                    "SELECT 1 FROM place WHERE id = ?1 AND type = 'home' AND parent IS NULL",
                    [&home],
                    |_| Ok(()),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .is_some();
            if !stands {
                return Ok(false);
            }
            let before = snap(&dbs.home, &home);
            if before.as_ref() == Some(&set.version()) {
                return Ok(true);
            }
            if set.is_set() {
                dbs.home.execute(
                    "INSERT OR REPLACE INTO energy_budget (home, doc) VALUES (?1, ?2)",
                    params![home, set.version().to_string()],
                )
            } else {
                dbs.home
                    .execute("DELETE FROM energy_budget WHERE home = ?1", params![home])
            }
            .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "energy_budget.changed", &home, before)?;
            Ok(true)
        })
        .await?;
    if stood {
        // The Energy device reads it again (energy/device.rs).
        super::device::budget_changed(core, &p.home);
        Ok(())
    } else {
        Err(ApiError::not_found("home"))
    }
}

async fn get_budget(State(core): St, Auth(p): Auth) -> R {
    ok(answer(&core, &p, now_ms()).await?)
}

async fn put_budget(State(core): St, Auth(p): Auth, Body(set): Body<Settings>) -> R {
    need_configure(&p)?;
    set.check()?;
    store(&core, &p, set).await?;
    ok(answer(&core, &p, now_ms()).await?)
}

async fn delete_budget(State(core): St, Auth(p): Auth) -> R {
    need_configure(&p)?;
    store(&core, &p, Settings::default()).await?;
    no_content()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AlertSwitch {
    on: bool,
}

async fn put_alert(State(core): St, Auth(p): Auth, Body(b): Body<AlertSwitch>) -> R {
    let (home, person) = (p.home.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            // Off keeps the row, with what was sent in the period.
            dbs.home
                .execute(
                    "INSERT INTO energy_budget_alert (home, person, active) VALUES (?1, ?2, ?3)
                 ON CONFLICT (home, person) DO UPDATE SET active = ?3",
                    params![home, person, b.on],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    ok(answer(&core, &p, now_ms()).await?)
}

// ------------------------------------------------------------------ the budget alert

/// What one alert sent in the period: when it went, and since when the
/// projection is back under after it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
struct Mark {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    under: Option<i64>,
}

impl Mark {
    /// Whether the alert goes now, the projection over or under; none
    /// without a projection, which changes nothing. It goes the first time
    /// the projection passes in the period, and again only when it passes
    /// after being back under for [`UNDER_FOR`].
    fn step(&mut self, over: Option<bool>, now: i64) -> bool {
        let Some(over) = over else { return false };
        match (over, self.sent, self.under) {
            (true, None, _) => {
                *self = Mark {
                    sent: Some(now),
                    under: None,
                };
                true
            }
            (true, Some(_), Some(u)) if now - u >= UNDER_FOR => {
                *self = Mark {
                    sent: Some(now),
                    under: None,
                };
                true
            }
            (true, Some(_), _) => {
                self.under = None;
                false
            }
            (false, Some(_), None) => {
                self.under = Some(now);
                false
            }
            (false, _, _) => false,
        }
    }
}

/// What a person's alert sent in a period (`energy_budget_alert.state`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
struct Sent {
    /// The period's start.
    period: i64,
    #[serde(default)]
    budget: Mark,
    #[serde(default)]
    goal: Mark,
}

/// A home's budget and goal with a person who turned its alert on, and what
/// it sent them.
type Asked = (String, String, String, Option<String>);

/// Checks every home's budget and goal for the people who turned the alert
/// on, each from their own figures, and tells those whose projection
/// passed. Once an hour, with the hourly purge (lib.rs); never in safe mode
/// or a demo.
pub async fn check(core: &Arc<Core>, now: i64) {
    if core.is_safe_mode() || core.is_demo() {
        return;
    }
    let rows: Result<Vec<Asked>, String> = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT b.home, b.doc, a.person, a.state FROM energy_budget b
                     JOIN energy_budget_alert a ON a.home = b.home AND a.active = 1
                     ORDER BY b.home, a.person",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<Asked>, _>>()
                .map_err(|e| e.to_string())?;
            Ok(rows)
        })
        .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("energy budgets: {e}");
            return;
        }
    };
    for (home, doc, person, state) in rows {
        // A home with energy off is not checked (energy/switch.rs).
        if !super::switch::on(core, &home) {
            continue;
        }
        let Some(p) = crate::pictures::asker(&lock(&core.model), &home, &person) else {
            continue;
        };
        let st = match standing(core, &p, Settings::of(&doc), now).await {
            Ok(st) => st,
            Err(e) => {
                tracing::info!("energy budget of {home} for {person}: {}", e.message);
                continue;
            }
        };
        let was = state
            .and_then(|s| serde_json::from_str::<Sent>(&s).ok())
            .filter(|s| s.period == st.from)
            .unwrap_or(Sent {
                period: st.from,
                ..Default::default()
            });
        let mut sent = was;
        let budget = sent.budget.step(st.budget.and_then(|l| l.over()), now);
        let goal = sent.goal.step(st.goal.and_then(|l| l.over()), now);
        // Saved before it goes: a write that fails sends nothing, so the
        // next hour does not send it again.
        if sent != was {
            let text = serde_json::to_string(&sent).unwrap_or_default();
            let (h, who) = (home.clone(), person.clone());
            let r = core
                .db
                .call(move |dbs| {
                    dbs.home
                        .execute(
                            "UPDATE energy_budget_alert SET state = ?1 WHERE home = ?2 AND person = ?3",
                            params![text, h, who],
                        )
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
                .await;
            if let Err(e) = r {
                tracing::warn!("energy budget of {home} for {person}: not saved, not sent: {e}");
                continue;
            }
        }
        if budget || goal {
            tell(core, &home, &person, &st, budget, goal, now);
        }
    }
}

/// Checks the budgets now, beside the hourly purge (lib.rs).
pub fn hour_closed(core: &Arc<Core>) -> bool {
    if !super::switch::any(core) {
        return false;
    }
    let core = core.clone();
    tokio::spawn(async move { check(&core, now_ms()).await });
    true
}

/// Tells one person that the pace passes the budget, the goal or both, in
/// their language, with money beside energy; quietly during quiet hours.
fn tell(core: &Arc<Core>, home: &str, person: &str, st: &Standing, budget: bool, goal: bool, now: i64) {
    let (lang, month) = {
        let m = lock(&core.model);
        let (_, month, _) = civil_from_days(m.tz_of(home).local_day(st.from));
        (m.locale_of(person), month)
    };
    let w = words(&lang);
    let text = message(&lang, &w, month, st, budget, goal);
    let importance = if crate::quiet::silences(core, home, now) {
        "low"
    } else {
        "normal"
    };
    let show = homesm_rules::NotifyAction {
        id: "show".into(),
        label: w.show.into(),
        link: Some(LINK.into()),
    };
    crate::automation::notify_one(
        core,
        home,
        person,
        Some(w.title),
        &text,
        importance,
        std::slice::from_ref(&show),
        &Cause::new(CauseBy::System, CAUSE_ID),
        now,
    );
}

homesm_words::words! {
    /// The alert's words in one language. `{…}` is filled in by [`message`]:
    /// `{period}` is the period as the budget's sentences name it, `{in}` as
    /// the goal's do, each a month's (`{month}` its name) or a billing cycle's.
    struct Words: "budget." {
        title,
        show,
        /// The budget passed: `{period}`, `{cost}`, `{energy}`, `{over}`, `{limit}`.
        budget,
        /// The goal passed, with money: `{in}`, `{energy}`, `{cost}`, `{over}`, `{limit}`.
        goal_money,
        /// The goal passed, in a home with no cost: `{in}`, `{energy}`, `{over}`, `{limit}`.
        goal,
        /// Both passed: those of the budget, and `{over_goal}`, `{goal}`.
        both,
        /// A calendar month as `{period}` and as `{in}`: `{month}` its name.
        month,
        in_month,
        /// A billing cycle as `{period}` and as `{in}`.
        cycle,
        in_cycle,
    }
}

fn words(lang: &str) -> Words {
    Words::of(lang)
}

/// Money in a currency, whole from 10 on: "EUR 92" in English, "92 EUR" in
/// the others.
fn money(lang: &str, currency: &str, x: f64) -> String {
    let n = number(lang, x, if x.abs() >= 10.0 { 0 } else { 2 });
    homesm_words::money(lang, currency, &n)
}

/// Energy in kWh, whole from 10 kWh on.
fn kwh(lang: &str, wh: f64) -> String {
    let k = wh / 1000.0;
    format!("{} kWh", number(lang, k, if k.abs() >= 10.0 { 0 } else { 1 }))
}

/// The alert's sentence: the budget passed, the goal or both.
fn message(lang: &str, w: &Words, month: u32, st: &Standing, budget: bool, goal: bool) -> String {
    let currency = st.currency.as_deref().unwrap_or_default();
    let name = homesm_words::month(lang, month);
    let (period, within) = if st.cycle {
        (w.cycle, w.in_cycle)
    } else {
        (w.month, w.in_month)
    };
    let cost = st.cost_ahead.map(|c| money(lang, currency, c));
    let energy = st.energy_ahead.map(|e| kwh(lang, e)).unwrap_or_default();
    let fill = |t: &str| {
        t.replace("{period}", period)
            .replace("{in}", within)
            .replace("{month}", name)
            .replace("{energy}", &energy)
    };
    let b = st.budget.filter(|_| budget);
    let g = st.goal.filter(|_| goal);
    let over = |l: &Line| l.projected.unwrap_or(l.limit) - l.limit;
    match (b, g) {
        (Some(b), Some(g)) => fill(w.both)
            .replace("{cost}", &cost.unwrap_or_default())
            .replace("{over_goal}", &kwh(lang, over(&g)))
            .replace("{goal}", &kwh(lang, g.limit))
            .replace("{over}", &money(lang, currency, over(&b)))
            .replace("{limit}", &money(lang, currency, b.limit)),
        (Some(b), None) => fill(w.budget)
            .replace("{cost}", &cost.unwrap_or_default())
            .replace("{over}", &money(lang, currency, over(&b)))
            .replace("{limit}", &money(lang, currency, b.limit)),
        (None, Some(g)) => {
            let t = match &cost {
                Some(c) if !currency.is_empty() => fill(w.goal_money).replace("{cost}", c),
                _ => fill(w.goal),
            };
            t.replace("{over}", &kwh(lang, over(&g)))
                .replace("{limit}", &kwh(lang, g.limit))
        }
        (None, None) => String::new(),
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
