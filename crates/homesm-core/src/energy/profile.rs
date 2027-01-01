//! `GET /energy/profile`: the home's power over one local day in 5-minute
//! slots per stream (docs/contracts/api.md, "Energy", Power profile). From
//! the 5-minute rows, with what waits in the history, while the day's rows
//! are kept; from the profile stored with the closed day once they are
//! gone (days.rs). Each stream to those who may have it, never `403`.

use std::sync::Arc;

use axum::extract::{Query, State};
use homesm_base::time::{MINUTE, civil_from_days, days_from_civil, days_in_month, format_rfc3339, now_ms};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{How, days, gather, periods};
use crate::api::{ApiError, Auth, Principal, R, ok};
use crate::core::{Core, lock};
use crate::model::Model;

/// A slot.
const FIVE: i64 = 5 * MINUTE;

#[derive(Deserialize, Default)]
pub(crate) struct ProfileQuery {
    pub(crate) day: Option<String>,
}

/// A local day `YYYY-MM-DD` as days since 1970, when it is a real date.
pub(crate) fn parse_day(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<u32>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    ((1..=12).contains(&m) && (1..=days_in_month(i64::from(y), m)).contains(&d))
        .then(|| days_from_civil(i64::from(y), m, d))
}

/// A local day as `YYYY-MM-DD`.
pub(crate) fn day_text(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The streams `p` may have of their home's profile, by its roles (as
/// `GET /energy` gives the home's figures, Decision 25): every one to
/// someone who may see a grid part; in a home without one, `home` to
/// someone who may see a home part, or, with neither, every measured part;
/// `estimated` to someone who may see every estimated part.
fn allowed(m: &Model, p: &Principal) -> Vec<&'static str> {
    let all = gather(m, p, None).counted;
    let sees = |c: &super::Counted| c.visible;
    let of = |r: super::roles::Role| all.iter().filter(move |c| c.role == r);
    if of(super::roles::Role::Grid).any(sees) {
        return vec!["grid", "solar", "battery", "home", "estimated"];
    }
    let mut out = Vec::new();
    let grid = of(super::roles::Role::Grid).next().is_some();
    let homes = of(super::roles::Role::Home).next().is_some();
    if !grid
        && ((homes && of(super::roles::Role::Home).any(sees))
            || (!homes && all.iter().filter(|c| c.how == How::Meter).all(sees)))
    {
        out.push("home");
    }
    if all.iter().filter(|c| c.how.estimated()).all(sees) {
        out.push("estimated");
    }
    out
}

async fn profile(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<ProfileQuery>) -> R {
    ok(answer(&core, &p, q.day.as_deref(), now_ms()).await?)
}

/// `GET /energy/profile`'s answer for `p` at `now`.
pub(crate) async fn answer(
    core: &Arc<Core>,
    p: &Principal,
    day: Option<&str>,
    now: i64,
) -> Result<Json, ApiError> {
    let (tz, allowed) = {
        let m = lock(&core.model);
        (m.tz_of(&p.home).clone(), allowed(&m, p))
    };
    let today = tz.local_day(now);
    let day = match day {
        None => today,
        Some(s) => parse_day(s)
            .filter(|d| *d <= today)
            .ok_or_else(|| ApiError::invalid("/day", "a local day, YYYY-MM-DD, at most today"))?,
    };
    let (start, end) = (periods::midnight(&tz, day), periods::midnight(&tz, day + 1));
    let n = usize::try_from((end - start) / FIVE).unwrap_or(0);
    let as_of = now.min(end);
    // Stored once the day's 5-minute rows are gone, made from them before.
    let stored = if start < crate::history::five_min_kept_from(now) {
        let (path, home) = (core.cfg.data_dir.join("stats.db"), p.home.clone());
        tokio::task::spawn_blocking(move || {
            crate::db::open_read(&path).and_then(|c| days::profile_of(&c, &home, day))
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .unwrap_or_else(|e| {
            tracing::warn!("energy: a day's stored profile could not be read: {e}");
            None
        })
        .filter(|s| s.start == start)
    } else {
        None
    };
    let streams = match stored {
        Some(s) => s.streams,
        None if allowed.is_empty() => Default::default(),
        None => {
            let (c, home) = (core.clone(), p.home.clone());
            core.db
                .call(move |dbs| days::profile_now(&c, dbs, &home, day, now))
                .await?
                .streams
        }
    };
    let mut out = serde_json::Map::new();
    for (name, list) in streams {
        if !allowed.contains(&name.as_str()) {
            continue;
        }
        let list: Vec<Json> = (0..n)
            .map(|j| {
                let t = start + j as i64 * FIVE;
                list.get(j)
                    .copied()
                    .flatten()
                    .filter(|_| t + FIVE <= as_of)
                    .map_or(Json::Null, |w| json!(super::round(f64::from(w), 1)))
            })
            .collect();
        out.insert(name, Json::Array(list));
    }
    Ok(json!({
        "day": day_text(day),
        "start": format_rfc3339(start),
        "end": format_rfc3339(end),
        "slot_minutes": 5,
        "slots": n,
        "streams": out,
        "as_of": format_rfc3339(as_of),
    }))
}

pub(super) fn routes() -> axum::Router<Arc<Core>> {
    axum::Router::new()
        .route("/energy/profile", axum::routing::get(profile))
        .route("/energy/export", axum::routing::get(super::export::export))
}
