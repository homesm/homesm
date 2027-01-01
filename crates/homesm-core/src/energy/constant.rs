//! Constant power (docs/contracts/api.md, "Energy"): an estimate that says
//! a part draws its `watts` all the time, on or off (a router, a NAS, a
//! doorbell's transformer), and the load helper, a device of its own for
//! something HomeSM cannot see (a fridge, a boiler's pump). Both are counted
//! as estimated energy, each hour since their device was added up to now,
//! never as measured; neither has a value of its own. A change of either
//! makes the home's day documents again from the day its device was added
//! ([`redo_days`], energy/days.rs).

use serde_json::{Map, Value as Json};

use super::roles::{PartRef, Role};
use super::{Counted, How, MAX_WATTS, first_hour, has, meter_of};
use crate::api::ApiError;
use crate::model::{DeviceRec, Estimate, Model};
use homesm_base::time::HOUR;

/// The helper type of a load (helpers.rs).
pub const LOAD: &str = "load";
/// A load helper's one part.
pub const LOAD_PART: &str = "main";

/// Whether a part may take a constant estimate: a part of a home's own
/// device (not a helper, a list or another home's) that measures neither
/// power nor energy (no energy meter, no power, no charger's energy). It
/// needs no `onoff`.
pub fn can_take(d: &DeviceRec, part: &str) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE | super::device::MODULE
    ) && d.part(part).is_some()
        && !has(d, part, "energy_meter")
        && !has(d, part, "power_measurement")
        && meter_of(d, part).is_none()
}

/// The constant estimate of `PATCH /devices/{id}`'s `estimate` object `o`,
/// whose `watts` is checked already: none when it is not constant. It
/// refuses `off_watts` beside `constant`, and a part that measures.
pub(super) fn check(
    d: &DeviceRec,
    part: &str,
    o: &Map<String, Json>,
    watts: f64,
) -> Result<Option<Estimate>, ApiError> {
    let field = format!("/parts/{part}/estimate");
    let constant = match o.get("constant") {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(_) => return Err(ApiError::invalid(format!("{field}/constant"), "true or false")),
    };
    if !constant {
        return Ok(None);
    }
    if o.get("off_watts").is_some_and(|x| !x.is_null()) {
        return Err(ApiError::invalid(
            format!("{field}/off_watts"),
            "a part that draws its power all the time has no power when off",
        ));
    }
    if !can_take(d, part) {
        return Err(ApiError::invalid(
            field,
            "only a part that measures neither power nor energy takes a constant estimate",
        ));
    }
    Ok(Some(Estimate {
        watts,
        off_watts: None,
        constant: true,
    }))
}

/// A part's constant estimate's watts, when it has one it may take.
pub(crate) fn estimate_watts(d: &DeviceRec, part: &str) -> Option<f64> {
    d.parts
        .get(part)
        .and_then(|o| o.estimate)
        .filter(|e| e.constant && can_take(d, part))
        .map(|e| e.watts)
}

/// A load helper's watts: its settings' `watts`, when it is one.
pub(crate) fn load_watts(d: &DeviceRec) -> Option<f64> {
    let h = d.helper.as_ref().filter(|_| d.module == crate::helpers::MODULE)?;
    if h.get("type").and_then(Json::as_str) != Some(LOAD) {
        return None;
    }
    h.get("watts")
        .and_then(Json::as_f64)
        .filter(|w| w.is_finite() && *w > 0.0 && *w <= MAX_WATTS)
}

/// A part that draws `watts` all the time, as `/energy` counts it: a
/// consumer, under the meter its own settings name (`parent`), listed when
/// the person sees its device (`visible`).
pub(super) fn counted(
    d: &DeviceRec,
    part: &str,
    watts: f64,
    visible: bool,
    parent: Option<PartRef>,
) -> Counted {
    Counted {
        device: d.id.clone(),
        part: part.to_owned(),
        value: None,
        out: None,
        how: How::Constant { watts },
        counts: None,
        since: d.added,
        role: Role::Consumer,
        source: None,
        parent,
        replaces: None,
        visible,
        net: false,
        until_meter: None,
        from_hour: None,
        until_hour: None,
        replaced_at: None,
    }
}

/// The hours of a period `from` to `to` as statistics are kept, the whole
/// hours of UTC from the first at or after `from` while they start before
/// `to` (in a home whose day begins on a half hour, the hour across
/// midnight is the day's it starts in, as a meter's row is), each with the
/// share of it after `since`, when the device was added, and before `now`;
/// hours with none are left out.
pub(super) fn shares(since: i64, from: i64, to: i64, now: i64) -> Vec<(i64, f64)> {
    let mut out = Vec::new();
    let mut hour = first_hour(from);
    while hour < to && hour < now {
        let span = ((hour + HOUR).min(now) - hour.max(since)).max(0) as f64 / HOUR as f64;
        if span > 0.0 {
            out.push((hour, span));
        }
        hour += HOUR;
    }
    out
}

/// The energy of `watts` drawn all the time in each hour of the period
/// ([`shares`]).
pub(super) fn hours(watts: f64, since: i64, from: i64, to: i64, now: i64) -> Vec<(i64, f64)> {
    shares(since, from, to, now)
        .into_iter()
        .map(|(hour, span)| (hour, watts * span))
        .collect()
}

/// What a device's constant power rests on: each part's constant estimate
/// it may take and a load helper's watts, in a fixed order.
fn drawn(d: &DeviceRec) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = d
        .parts
        .keys()
        .filter_map(|p| estimate_watts(d, p).map(|w| (p.clone(), w.to_bits())))
        .collect();
    if let Some(w) = load_watts(d) {
        v.push((LOAD_PART.to_owned(), w.to_bits()));
    }
    v.sort();
    v
}

/// The homes and the first local days whose day documents (energy/days.rs)
/// a device's change of constant power makes count otherwise, from `before`
/// (none: just added) to `after` (none: removed): its home's days from the
/// day its device was added, as constant power counts from then; both
/// homes' when it moves. None when its constant power is as it was.
pub(crate) fn redo_days(
    m: &Model,
    before: Option<&DeviceRec>,
    after: Option<&DeviceRec>,
) -> Vec<(String, i64)> {
    let day = |d: &DeviceRec| (d.home.clone(), m.tz_of(&d.home).local_day(d.added));
    let counts = |d: &&DeviceRec| !drawn(d).is_empty();
    match (before, after) {
        (Some(b), Some(a)) if b.home != a.home => [b, a].into_iter().filter(counts).map(day).collect(),
        (Some(b), Some(a)) if drawn(b) == drawn(a) => Vec::new(),
        (b, a) => {
            let any = b.into_iter().chain(a).any(|d| !drawn(d).is_empty());
            a.or(b).filter(|_| any).map(day).into_iter().collect()
        }
    }
}

#[cfg(test)]
#[path = "constant_tests.rs"]
mod tests;
