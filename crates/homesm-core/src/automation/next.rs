//! When the home's rules run next, and the runs people leave out
//! (rules.md, "When rules run next"): `GET /automation/next`, and `POST` /
//! `DELETE /automation/rules/{id}/skip`. The engine plans the moments and
//! keeps the skips; the core answers each moment with only the devices the
//! asker may see, and keeps a home's skips in `state.db` (`skips/<home>` of
//! `automation_state`), written through to the disk when one is made or
//! taken back, one change at a time, before the answer: a write that fails
//! is undone in memory and answered `500 internal`.
//!
//! Planning reads every rule of the home under the engines', the model's and
//! the calendars' locks, so one plan of the longest window (48 hours) is
//! kept for each home and asker ([`Plans`]), and each number of hours asked
//! is its slice: at most 30 s, and only while the engine's plan generation
//! stays, which moves when a rule, a skip, a calendar, the forecast a
//! `best_hours` trigger reads, the home's time or a pause changes. An
//! answer from a kept plan leaves out the moments that passed since.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_rules::{self as rules, DocKind, NextRun, Skip, SkipRefused};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{Automation, View, write_skips};
use crate::api::{ApiError, Auth, Body, Limit, Principal};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// The devices one moment names at most.
pub const MAX_DEVICES: usize = 50;
/// A plan of the coming runs is kept this long at most.
pub const PLAN_KEPT_MS: i64 = 30_000;
/// Plans kept at most, of every home together.
pub const MAX_PLANS: usize = 64;

/// A home's coming runs as an asker read them, for the longest window
/// ([`rules::NEXT_MAX_HOURS`]).
struct Plan {
    generation: u64,
    made: i64,
    moments: Vec<NextRun>,
    more: bool,
}

impl Plan {
    /// Its slice from `now` to `to`, and whether there were more: when the
    /// plan was cut at its most moments, its last moment is at or before
    /// `to`, and those cut may be too.
    fn slice(&self, now: i64, to: i64) -> (Vec<NextRun>, bool) {
        let list: Vec<NextRun> = self
            .moments
            .iter()
            .filter(|r| r.at >= now && r.at <= to)
            .cloned()
            .collect();
        let more = self.more && self.moments.last().is_none_or(|r| r.at <= to);
        (list, more)
    }
}

/// The plans kept, by home and asker.
#[derive(Default)]
pub(crate) struct Plans {
    by: HashMap<(String, String), Plan>,
}

impl Plans {
    /// A plan still good at `now`: of this generation, at most 30 s old.
    fn get(&self, key: &(String, String), generation: u64, now: i64) -> Option<&Plan> {
        let p = self.by.get(key)?;
        let fresh = p.generation == generation && p.made <= now && now - p.made <= PLAN_KEPT_MS;
        fresh.then_some(p)
    }

    /// Keeps a plan; those too old go, and the oldest when there are as many
    /// as there may be.
    fn put(&mut self, key: (String, String), plan: Plan) {
        let now = plan.made;
        self.by
            .retain(|_, p| p.made <= now && now - p.made <= PLAN_KEPT_MS);
        if self.by.len() >= MAX_PLANS && !self.by.contains_key(&key) {
            let oldest = self.by.iter().min_by_key(|(_, p)| p.made).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                self.by.remove(&k);
            }
        }
        self.by.insert(key, plan);
    }

    /// A removed home's plans go with it.
    pub(crate) fn forget_home(&mut self, home: &str) {
        self.by.retain(|(h, _), _| h != home);
    }

    /// The plans kept, for a test.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by.len()
    }
}

/// Makes every plan kept older by `by`, as if time had passed.
#[cfg(test)]
pub(crate) fn age_plans(core: &Core, by: i64) {
    for p in lock(&core.auto).plans.by.values_mut() {
        p.made -= by;
    }
}

type R = Result<Response, ApiError>;

pub(super) fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/automation/next", get(next_runs))
        .route("/automation/rules/{id}/skip", post(skip).delete(unskip))
}

#[derive(Deserialize)]
struct NextQuery {
    hours: Option<i64>,
}

/// A moment as the API's `NextRun`, with the devices the asker may see.
fn moment_json(m: &Model, p: &Principal, r: &NextRun) -> Json {
    let devices: Vec<&String> = r
        .devices
        .iter()
        .filter(|d| p.device_right(m, d) >= Right::See)
        .take(MAX_DEVICES)
        .collect();
    let mut j = json!({
        "rule": r.rule,
        "name": r.name,
        "at": format_rfc3339(r.at),
        "trigger": { "index": r.trigger, "id": r.trigger_id, "kind": r.kind.as_str() },
        "devices": devices,
        "skipped": r.skipped,
    });
    if let Some(u) = r.until {
        j["until"] = json!(format_rfc3339(u));
    }
    if let Some(b) = &r.best {
        j["best_hours"] =
            json!({ "pick": b.pick, "device": b.device, "capability": b.capability, "value": b.value });
    }
    j
}

fn skip_json(s: &Skip) -> Json {
    json!({ "rule": s.rule, "at": format_rfc3339(s.at), "by": s.by, "made": format_rfc3339(s.made) })
}

/// The coming runs of `p`'s home for `hours` (1 to 48) from `now`, as `p`
/// reads them, and whether there were more: the slice of the plan of 48
/// hours kept for the home and `p` while it holds, else of one worked out
/// now and kept; the moments past `now` left out. Each names every device
/// its rule commands: the caller keeps those `p` may see. The caller holds
/// the automation's lock, then the model's. Tonight's plan reads them here
/// too (energy/plan.rs).
pub(crate) fn coming(
    core: &Core,
    a: &mut Automation,
    m: &Model,
    p: &Principal,
    hours: i64,
    now: i64,
) -> (Vec<NextRun>, bool) {
    let asker = rules::Reader::person(p.person.clone());
    let key = (p.home.clone(), p.person.clone());
    let to = now + hours.clamp(1, rules::NEXT_MAX_HOURS) * HOUR;
    let Some(e) = a.engine(&p.home) else {
        return (Vec::new(), false);
    };
    let generation = e.plan_generation();
    if let Some(kept) = a.plans.get(&key, generation, now) {
        return kept.slice(now, to);
    }
    let view = View {
        m,
        core,
        home: &p.home,
        savers: None,
        causes: None,
    };
    let (moments, more) = e.next_runs(&view, now, rules::NEXT_MAX_HOURS, &asker);
    let plan = Plan {
        generation,
        made: now,
        moments,
        more,
    };
    let answer = plan.slice(now, to);
    a.plans.put(key, plan);
    answer
}

/// The runs of `p`'s home that have begun and not ended at `now`
/// ([`rules::Engine::running_runs`]), for tonight's plan: few, so worked
/// out when asked. Each names every device its rule commands, as
/// [`coming`]'s do. The caller holds the automation's lock, then the model's.
pub(crate) fn running(core: &Core, a: &Automation, m: &Model, p: &Principal, now: i64) -> Vec<NextRun> {
    a.engine(&p.home).map_or_else(Vec::new, |e| {
        let view = View {
            m,
            core,
            home: &p.home,
            savers: None,
            causes: None,
        };
        e.running_runs(&view, now)
    })
}

async fn next_runs(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<NextQuery>) -> R {
    let hours = q.hours.unwrap_or(24);
    if !(1..=rules::NEXT_MAX_HOURS).contains(&hours) {
        return Err(ApiError::invalid("/hours", "1 to 48 hours"));
    }
    let now = now_ms();
    let j = {
        let mut a = lock(&core.auto);
        let m = lock(&core.model);
        let (list, more) = coming(&core, &mut a, &m, &p, hours, now);
        json!({
            "from": format_rfc3339(now),
            "to": format_rfc3339(now + hours * homesm_base::time::HOUR),
            "moments": list.iter().map(|r| moment_json(&m, &p, r)).collect::<Vec<_>>(),
            "more": more,
        })
    };
    Ok(axum::Json(j).into_response())
}

/// Whether `p` may leave a rule's run out and take that back: the right a
/// run by hand needs (`POST /automation/{type}/{id}/run`).
pub(crate) fn may_skip(p: &Principal) -> bool {
    p.rights.widest() >= Right::Control
}

/// The right a run by hand needs (`POST /automation/{type}/{id}/run`).
fn may_run(p: &Principal) -> Result<(), ApiError> {
    if !may_skip(p) {
        return Err(ApiError::forbidden("you may not leave out a rule's runs"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipBody {
    at: String,
}

async fn skip(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<SkipBody>,
) -> R {
    may_run(&p)?;
    let at = parse_rfc3339(&b.at).ok_or_else(|| ApiError::invalid("/at", "an instant (RFC 3339)"))?;
    let asker = rules::Reader::person(p.person.clone());
    // One change of the skips at a time, each on the disk before the next.
    let gate = lock(&core.auto).skip_writes.clone();
    let _turn = gate.lock().await;
    let made = super::with_existing_then(&core, &p.home, |e, h, now| {
        e.add_skip(h, now, &id, at, &p.person, &asker)
    })
    .unwrap_or(Err(SkipRefused::NotFound));
    let (s, new) = match made {
        Ok(x) => x,
        Err(SkipRefused::NotFound) => return Err(ApiError::not_found("rule")),
        Err(SkipRefused::NoMoment) => {
            return Err(ApiError::invalid(
                "/at",
                "the rule does not fire then in the next 48 hours",
            ));
        }
        Err(SkipRefused::RuleFull) => {
            return Err(ApiError::limit_reached(
                Limit::Skips,
                format!("a rule has at most {} runs left out", rules::SKIPS_PER_RULE),
            ));
        }
        Err(SkipRefused::HomeFull) => {
            return Err(ApiError::limit_reached(
                Limit::Skips,
                format!("a home has at most {} runs left out", rules::SKIPS_PER_HOME),
            ));
        }
    };
    // Answered once it is on the disk, so that a restart keeps it.
    if new && let Err(err) = write_skips(&core, &p.home).await {
        let at = s.at;
        super::with_existing(&core, &p.home, |e, h, now| {
            e.remove_skip(h, now, &id, at);
        });
        return Err(ApiError::internal(format!(
            "the run left out could not be kept: {err}"
        )));
    }
    let status = if new { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, axum::Json(skip_json(&s))).into_response())
}

#[derive(Deserialize)]
struct UnskipQuery {
    at: Option<String>,
}

async fn unskip(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<UnskipQuery>,
) -> R {
    may_run(&p)?;
    let at =
        q.at.as_deref()
            .and_then(parse_rfc3339)
            .ok_or_else(|| ApiError::invalid("/at", "an instant (RFC 3339)"))?;
    let gate = lock(&core.auto).skip_writes.clone();
    let _turn = gate.lock().await;
    let removed = super::with_existing_then(&core, &p.home, |e, h, now| {
        e.get(DocKind::Rule, &id)
            .is_some()
            .then(|| e.remove_skip(h, now, &id, at))
    })
    .flatten()
    .ok_or_else(|| ApiError::not_found("rule"))?;
    let Some(gone) = removed else {
        return Err(ApiError::not_found("skip"));
    };
    if let Err(err) = write_skips(&core, &p.home).await {
        super::with_existing(&core, &p.home, |e, h, now| e.put_skip(h, now, gone));
        return Err(ApiError::internal(format!(
            "the run left out could not be taken back: {err}"
        )));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests;
