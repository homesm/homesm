//! The headline (`GET /energy/headline`, docs/contracts/api.md, "Energy",
//! The headline): today so far in the home's time zone against the usual
//! of its weekday by now (usual.rs), for one sentence and three figures;
//! the change, by the cost when there is a price, else by the energy; on a
//! rise, the named part most above its own usual; and the third figure,
//! always on beside the same a week before. Each figure is the person's
//! own, as `GET /energy` gives them. Worked out when asked, the usual's
//! days read from memory (usual_days.rs) and the third figure kept for its
//! day.

use std::sync::Arc;

use axum::extract::State;
use homesm_base::time::{civil_from_days, format_rfc3339, now_ms};
use serde_json::{Value as Json, json};

use super::usual::{self, DayFigures, PartId, Usual};
use super::{always_on, round};
use crate::api::{ApiError, Auth, Principal, R, ok};
use crate::core::{Core, lock};
use crate::model::Model;

/// Within this share of the usual either way, today is about usual.
pub const ABOUT: f64 = 0.05;
/// The least a part must be above its own usual to be the reason, in Wh.
pub const REASON_WH: f64 = 100.0;
/// ... and the least share of the home's excess over its usual.
pub const REASON_SHARE: f64 = 0.25;
/// The fewest days of rows of the same kind as now's that always on a week
/// before must rest on to be set beside it: a power figure's 5-minute rows
/// are kept 10 days, and the hourly means that stand for older ones read
/// higher, so a week before from them would always say "less".
pub const BEFORE_DAYS: usize = 5;
/// Third figures kept, at most.
const KEPT: usize = 256;

/// The kinds of the parts that heat, cool or make hot water, which are
/// never the reason: a cold or a hot week is nobody's doing, and blaming
/// the heating makes people cold, not thrifty.
const COMFORT_KINDS: &[&str] = &[
    // Heats or cools the home or its water.
    "heat_pump",
    // Sets a room's heating or cooling.
    "thermostat",
    // A radiator's heating.
    "radiator_valve",
    // Cools a room, and often heats it.
    "air_conditioner",
    // The home's hot water: a boiler, an immersion heater.
    "water_heater",
    // Counts the heat the home takes.
    "heat_meter",
];
/// A part with this capability heats or cools, whatever its kind (an
/// electric heater with its own thermostat, a plug of kind `other`).
const COMFORT_CAPABILITY: &str = "thermostat";

pub(super) async fn headline(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    ok(of(&core, &p, now_ms()).await?)
}

/// Whether a part heats, cools or makes hot water.
pub(super) fn comfort(m: &Model, (device, part): &PartId) -> bool {
    m.devices.get(device).is_some_and(|d| {
        COMFORT_KINDS.contains(&d.part_kind(part).as_str())
            || d.part_capability(part, COMFORT_CAPABILITY).is_some()
    })
}

/// `today` against `usual` as a share of it, to 4 decimals; none when the
/// usual is not above 0.
pub(super) fn share(today: f64, usual: f64) -> Option<f64> {
    (usual > 0.0).then(|| round((today - usual) / usual, 4))
}

/// `less`, `about` or `more` by a share.
pub(super) fn direction(x: f64) -> &'static str {
    if x.abs() <= ABOUT {
        "about"
    } else if x < 0.0 {
        "less"
    } else {
        "more"
    }
}

/// The named part whose energy today is the most above its own usual, by
/// at least [`REASON_WH`] and [`REASON_SHARE`] of the home's excess; never
/// one that heats, cools or makes hot water, nor an energy-from-power
/// helper counting such a part.
fn reason(m: &Model, today: &DayFigures, usual: &Usual) -> Option<Json> {
    let excess = today.home.wh() - usual.home.wh();
    let best = today
        .parts
        .iter()
        .filter(|(id, _)| !comfort(m, id) && today.counts.get(*id).is_none_or(|c| !comfort(m, c)))
        .map(|(id, (wh, cost))| {
            let (uwh, ucost) = usual.parts.get(id).copied().unwrap_or((0.0, None));
            (id, wh - uwh, cost.map(|c| c - ucost.unwrap_or(0.0)))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))?;
    let (id, more_wh, more_cost) = best;
    if more_wh < REASON_WH || more_wh < REASON_SHARE * excess {
        return None;
    }
    let mut v = json!({ "device": id.0, "part": id.1, "more_wh": round(more_wh, 1) });
    if let Some(c) = more_cost {
        v["more_cost"] = json!(round(c, 4));
    }
    Some(v)
}

/// Who a third figure was worked out for: the core (its data folder), the
/// home, the person and their rights, and the local day.
type ThirdKey = (String, String, String, String, i64);

/// The third figures worked out, each person's latest. Always on's windows
/// are closed local days, so a figure holds for its day: it is worked out
/// once a day for each person, never on every read of the headline.
static THIRDS: std::sync::Mutex<Vec<(ThirdKey, Json)>> = std::sync::Mutex::new(Vec::new());

/// The third figure: always on now beside the same figure a week before,
/// at the same local clock time, the one before only when it rests on as
/// much of the same kind of rows ([`BEFORE_DAYS`]); kept for the local day
/// `day`. The sun share takes its place in a home with solar, as `kind`
/// `sun_share`.
async fn third(core: &Arc<Core>, p: &Principal, day: i64, at: i64, now: i64) -> Result<Json, ApiError> {
    let key: ThirdKey = (
        core.cfg.data_dir.display().to_string(),
        p.home.clone(),
        p.person.clone(),
        serde_json::to_string(&p.rights).unwrap_or_default(),
        day,
    );
    if let Some((_, v)) = lock(&THIRDS).iter().find(|(k, _)| *k == key) {
        return Ok(v.clone());
    }
    let (figure, basis) = always_on::figure(core, p, now, now).await?;
    let (before, was_basis) = always_on::figure(core, p, at, now).await?;
    let watts = figure["watts"].as_f64();
    let alike =
        was_basis.source == basis.source && was_basis.method == basis.method && was_basis.days >= BEFORE_DAYS;
    let was = before["watts"].as_f64().filter(|_| alike);
    let change = watts.zip(was).and_then(|(w, b)| share(w, b));
    let v = json!({
        "kind": "always_on",
        "watts": watts,
        "estimated": figure["estimated_watts"].as_f64().is_some_and(|e| e > 0.0),
        "before": was,
        "at": format_rfc3339(at),
        "change": change,
    });
    let mut kept = lock(&THIRDS);
    // The same person's figure of another day is stale.
    kept.retain(|(k, _)| (&k.0, &k.1, &k.2, &k.3) != (&key.0, &key.1, &key.2, &key.3));
    if kept.len() >= KEPT {
        kept.remove(0);
    }
    kept.push((key, v.clone()));
    Ok(v)
}

/// The day's `YYYY-MM-DD`.
fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The headline `p` is given at `now`.
pub(super) async fn of(core: &Arc<Core>, p: &Principal, now: i64) -> Result<Json, ApiError> {
    let tz = lock(&core.model).tz_of(&p.home).clone();
    let day = tz.local_day(now);
    let clock = usual::clock_of(&tz, now);
    // Today so far and its usual, their spans read at once.
    let (found, mut today) = usual::of_day_and(
        core,
        p,
        &tz,
        (day, Some(clock), now),
        &mut usual::Memo::default(),
        &[(day, Some(now))],
    )
    .await?;
    let today = today.pop().unwrap_or_default();
    let week_before = usual::moment(&tz, day - 7, Some(clock));
    let mut v = json!({
        "day": format_rfc3339(tz.at_day_time(day, 0)),
        // Day 0, 1 January 1970, was a Thursday.
        "weekday": (day + 3).rem_euclid(7) + 1,
        "until": format_rfc3339(now),
        "measured_wh": round(today.home.measured_wh, 1),
        "estimated_wh": round(today.home.estimated_wh, 1),
        "usual": null,
        "third": third(core, p, day, week_before, now).await?,
    });
    // An energy alert that reached the person takes the sentence.
    if let Some(a) = super::alerts::headline_alert(core, p) {
        v["alert"] = a;
    }
    let priced = today.currency.as_ref().zip(today.home.cost);
    if let Some((currency, cost)) = priced {
        v["cost"] = json!(round(cost, 4));
        v["currency"] = json!(currency);
    }
    let Some(u) = found.usual else {
        // With no part to rest on, nothing is compared, ever.
        if !found.nothing {
            v["known_from"] = json!(date(usual::known_from(day, &found.kept)));
        }
        return Ok(v);
    };
    let mut usual_v = json!({
        "measured_wh": round(u.home.measured_wh, 1),
        "estimated_wh": round(u.home.estimated_wh, 1),
        "days": u.days,
    });
    let energy = share(today.home.wh(), u.home.wh());
    let mut change = json!({ "energy": energy });
    let mut by = energy;
    if priced.is_some() {
        let cost = today.home.cost.zip(u.home.cost).and_then(|(t, c)| share(t, c));
        if let Some(c) = u.home.cost {
            usual_v["cost"] = json!(round(c, 4));
        }
        change["cost"] = json!(cost);
        by = cost.or(energy);
    }
    let dir = match by {
        Some(x) => direction(x),
        None if today.home.wh() <= 0.0 => "about",
        None => "more",
    };
    change["direction"] = json!(dir);
    v["usual"] = usual_v;
    v["change"] = change;
    let named = if dir == "more" {
        reason(&lock(&core.model), &today, &u)
    } else {
        None
    };
    if let Some(r) = named {
        v["reason"] = r;
    }
    Ok(v)
}
