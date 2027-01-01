//! The surplus manager (docs/contracts/api.md, "The surplus manager"): a
//! helper of the type `surplus`, one a home, that switches the home's loads
//! on when the home has power to spare and off when it has none, in their
//! order, with a minimum time on and off, daily minutes by an hour, and the
//! batteries charging first below a level.
//!
//! The decisions are a pure state machine ([`decide`]) over the moment's
//! figures and the helper's [`State`] (each load's minutes today, since when
//! it is on or off, its hold), which `home.db` keeps with the settings
//! (helpers.rs). The helper works it out at each reading of a grid or
//! battery part or of a load, at most once a second, and when its timer
//! falls due ([`refresh`]); its switches go through the command path with
//! the rights of whoever saved it last, the helper as their cause.

use std::collections::HashMap;
use std::sync::Arc;

use homesm_base::time::{MINUTE, SECOND, now_ms, parse_duration};
use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol as proto;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use super::live;
use crate::api::ApiError;
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::helpers::Settings;
use crate::model::Right;

/// The helper's type and capability.
pub const KIND: &str = "surplus";
pub const CAP: &str = "surplus";
/// Loads at most.
pub const MAX_LOADS: usize = 10;
/// A load's power at most, W.
pub const MAX_WATTS: f64 = 20_000.0;
/// The defaults.
pub const MIN_ON: &str = "PT10M";
pub const MIN_OFF: &str = "PT5M";
pub const MARGIN: f64 = 100.0;
pub const DELAY_S: u32 = 60;
/// A daily run waits this long after any other switch.
pub const DAILY_GAP: i64 = SECOND;
/// The helper works the surplus out at most this often.
pub const EVERY: i64 = SECOND;
/// Its state is written at least this often while it changes.
pub const KEEP_EVERY: i64 = 5 * MINUTE;

/// A load's daily minutes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Daily {
    pub minutes: u32,
    pub by: String,
}

/// One load of the helper's `loads`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Load {
    pub device: String,
    pub part: String,
    pub watts: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_off: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<Daily>,
}

/// Why a load is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Surplus,
    Daily,
    #[default]
    Off,
    Held,
    Stale,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Surplus => "surplus",
            Reason::Daily => "daily",
            Reason::Off => "off",
            Reason::Held => "held",
            Reason::Stale => "stale",
        }
    }
}

// ------------------------------------------------------------------ the decisions

/// A load's rules, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rule {
    pub watts: f64,
    pub min_on: i64,
    pub min_off: i64,
    /// Its daily minutes in ms, and the minute of the day by which.
    pub daily: Option<(i64, u32)>,
}

/// What a load is, as the helper keeps it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoadState {
    pub device: String,
    pub part: String,
    /// On, as the load reports it (or as the helper switched it, until it
    /// reports).
    pub on: bool,
    /// Since when it is on or off.
    pub since: i64,
    /// What it ran today, in ms, counted up to `counted_to`, of the local
    /// day `day`.
    pub today_ms: i64,
    pub counted_to: i64,
    pub day: i64,
    /// The state the helper last gave it.
    #[serde(default)]
    pub given: Option<bool>,
    /// Something else switched it: the helper leaves it.
    #[serde(default)]
    pub held: bool,
    /// On for its daily minutes.
    #[serde(default)]
    pub daily: bool,
    /// On, by the helper, for the surplus.
    #[serde(default)]
    pub surplus: bool,
    /// The helper's switch waiting for the load's report: the state it
    /// commanded, and when.
    #[serde(default)]
    pub pending: Option<(bool, i64)>,
    /// A load new to the helper, to be taken as it is at the next decision.
    #[serde(skip)]
    pub fresh: bool,
}

/// How long the helper waits for a load to report what it commanded.
pub const CONFIRM_MS: i64 = 30 * SECOND;

/// A load's state as the helper decides by it: what it commanded while it
/// waits for the report, else what the load reports.
fn on_now(ls: &LoadState) -> bool {
    ls.pending.map_or(ls.on, |p| p.0)
}

/// The helper's state.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct State {
    pub loads: Vec<LoadState>,
    /// The helper's last switch.
    #[serde(default)]
    pub last_switch: i64,
    /// Since when the surplus covers the next load, and since when the home
    /// draws.
    #[serde(default)]
    pub above_since: Option<i64>,
    #[serde(default)]
    pub below_since: Option<i64>,
    /// The surplus and reason of each load's last switch, for its entry in
    /// the activity log.
    #[serde(default)]
    pub switched: Vec<(String, String, f64, Reason)>,
    /// When it was worked out last and written last.
    #[serde(skip)]
    pub worked: i64,
    #[serde(skip)]
    pub kept: i64,
}

/// The moment's figures.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Moment {
    pub t: i64,
    /// The local day, its start, and the next one's.
    pub day: i64,
    pub midnight: i64,
    pub next_midnight: i64,
    /// The surplus now, W; none while the figures are stale or there is no
    /// grid part.
    pub surplus: Option<f64>,
    /// Each load's `on` as it reports it.
    pub reported: Vec<Option<bool>>,
    /// Each load's `by` today, as an instant.
    pub by: Vec<Option<i64>>,
    /// When the grid was read last: a second switch on waits for a reading
    /// newer than the last switch.
    pub grid_at: Option<i64>,
}

/// What the helper decides at a moment: at most one switch, each load's
/// reason, how many it runs, and when it must look again.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decision {
    pub switch: Option<(usize, bool, Reason)>,
    pub reasons: Vec<Reason>,
    pub active: usize,
    pub due: Option<i64>,
    /// A load's hold or daily run began or ended: worth writing.
    pub changed: bool,
}

/// The decisions at `now` for the loads' `rules` (in their order) and the
/// helper's `delay` (ms), from its state `st`, which they change.
pub fn decide(rules: &[Rule], delay: i64, st: &mut State, now: &Moment) -> Decision {
    let t = now.t;
    let mut d = Decision::default();
    let mut due: Vec<i64> = vec![now.next_midnight];
    st.loads.truncate(rules.len());
    while st.loads.len() < rules.len() {
        st.loads.push(LoadState {
            fresh: true,
            ..LoadState::default()
        });
    }
    for (i, ls) in st.loads.iter_mut().enumerate().filter(|(_, l)| l.fresh) {
        let on = now.reported.get(i).copied().flatten().unwrap_or(false);
        // A load the helper has not switched yet is past its minimum
        // times; one already on is the person's until it is off.
        let rest = rules.get(i).map_or(0, |r| r.min_on.max(r.min_off));
        *ls = LoadState {
            device: std::mem::take(&mut ls.device),
            part: std::mem::take(&mut ls.part),
            on,
            since: t - rest,
            held: on,
            counted_to: t,
            day: now.day,
            ..LoadState::default()
        };
    }
    // Minutes today, a new day, and what each load reports.
    for (i, ls) in st.loads.iter_mut().enumerate() {
        if ls.day != now.day {
            ls.today_ms = if ls.on {
                t - now.midnight.max(ls.counted_to)
            } else {
                0
            };
            // At midnight a hold ends, a load on handed back on, and a
            // daily run ends with its day.
            if ls.held || ls.daily {
                d.changed = true;
            }
            if ls.held && ls.on {
                ls.given = Some(true);
            }
            ls.held = false;
            ls.daily = false;
            ls.surplus = ls.on;
            ls.day = now.day;
        } else if ls.on {
            ls.today_ms += (t - ls.counted_to).max(0);
        }
        ls.counted_to = t;
        let reported = now.reported.get(i).copied().flatten();
        match (ls.pending, reported) {
            // What the helper commanded, confirmed.
            (Some((want, _)), Some(r)) if r == want => {
                ls.pending = None;
                if r != ls.on {
                    ls.on = r;
                    ls.since = t;
                }
            }
            // Still waiting for the report.
            (Some((_, sent)), _) if t - sent < CONFIRM_MS => {}
            // No report of it in time: the switch failed, no hold; a report
            // of something else after that holds it.
            (Some(_), r) => {
                ls.pending = None;
                if let Some(r) = r
                    && r != ls.on
                {
                    ls.on = r;
                    ls.since = t;
                    ls.held = true;
                    ls.daily = false;
                    ls.surplus = false;
                }
                d.changed = true;
            }
            (None, Some(r)) if r != ls.on => {
                ls.on = r;
                ls.since = t;
                if ls.held && (ls.given == Some(r) || (ls.given.is_none() && !r)) {
                    // Handed back as it is: on, a load on the surplus.
                    ls.held = false;
                    ls.surplus = r;
                } else if !ls.held {
                    ls.held = true;
                    ls.daily = false;
                    ls.surplus = false;
                }
                d.changed = true;
            }
            _ => {}
        }
    }
    let past = |since: i64, ms: i64| t - since >= ms;
    // Daily minutes: from the latest moment that leaves what it lacks
    // before `by`, on whatever the surplus.
    for (i, r) in rules.iter().enumerate() {
        let Some((want, _)) = r.daily else { continue };
        let by = now.by.get(i).copied().flatten().unwrap_or(now.next_midnight);
        let Some(ls) = st.loads.get_mut(i) else { continue };
        let need = want - ls.today_ms;
        if ls.daily && need <= 0 {
            ls.daily = false;
            ls.surplus = ls.on;
            d.changed = true;
        }
        if ls.held || need <= 0 {
            continue;
        }
        let latest = by - need;
        if ls.daily {
            due.push(t + need);
        } else if t < latest {
            due.push(latest);
        } else if t < by {
            if on_now(ls) {
                ls.daily = true;
                ls.surplus = false;
                d.changed = true;
            } else if d.switch.is_none() && past(ls.since, r.min_off) && past(st.last_switch, DAILY_GAP) {
                d.switch = Some((i, true, Reason::Daily));
            } else {
                due.push((ls.since + r.min_off).max(st.last_switch + DAILY_GAP));
            }
        }
    }
    // The surplus: the next load on, the last off.
    let free = |ls: &LoadState, r: &Rule| !on_now(ls) && !ls.held && !ls.daily && past(ls.since, r.min_off);
    let next = st.loads.iter().zip(rules).position(|(ls, r)| free(ls, r));
    let last_on = |st: &State| {
        st.loads
            .iter()
            .zip(rules)
            .enumerate()
            .rev()
            .find(|(_, (ls, _))| on_now(ls) && ls.surplus && !ls.held && !ls.daily)
            .map(|(i, (ls, r))| (i, ls.since + r.min_on))
    };
    let after_switch = st.last_switch + delay;
    match now.surplus {
        Some(x) => {
            match next.and_then(|n| rules.get(n).map(|r| (n, r))) {
                Some((n, r)) if x >= r.watts => {
                    let since = *st.above_since.get_or_insert(t);
                    let at = (since + delay).max(after_switch);
                    // A switch on waits for a grid reading after the last
                    // switch, so the meters show it first.
                    let fresh = st.last_switch == 0 || now.grid_at.is_none_or(|g| g > st.last_switch);
                    if t >= at && fresh && d.switch.is_none() {
                        d.switch = Some((n, true, Reason::Surplus));
                    } else {
                        due.push(at);
                    }
                }
                _ => st.above_since = None,
            }
            if x < 0.0 {
                let since = *st.below_since.get_or_insert(t);
                if let Some((i, may)) = last_on(st) {
                    let at = (since + delay).max(after_switch).max(may);
                    if t >= at && d.switch.is_none() {
                        d.switch = Some((i, false, Reason::Off));
                    } else {
                        due.push(at);
                    }
                }
            } else {
                st.below_since = None;
            }
        }
        // Stale: nothing on for the surplus, those on off one at a time.
        None => {
            st.above_since = None;
            st.below_since = None;
            if let Some((i, may)) = last_on(st) {
                let at = after_switch.max(may);
                if t >= at && d.switch.is_none() {
                    d.switch = Some((i, false, Reason::Stale));
                } else {
                    due.push(at);
                }
            }
        }
    }
    // Each load waiting on its min_off with the surplus there.
    for (ls, r) in st.loads.iter().zip(rules) {
        if let Some((_, sent)) = ls.pending {
            due.push(sent + CONFIRM_MS);
        }
        if !on_now(ls) && !past(ls.since, r.min_off) {
            due.push(ls.since + r.min_off);
        }
    }
    if let Some((i, on, why)) = d.switch
        && let Some(ls) = st.loads.get_mut(i)
    {
        // Its report is awaited; what the load reports stays its `on`.
        ls.pending = Some((on, t));
        ls.since = t;
        ls.given = Some(on);
        ls.daily = on && why == Reason::Daily;
        ls.surplus = on && why == Reason::Surplus;
        st.last_switch = t;
        d.changed = true;
        due.push(t + DAILY_GAP);
        due.push(t + delay);
    }
    let stale = now.surplus.is_none();
    d.reasons = st
        .loads
        .iter()
        .map(|ls| match ls {
            x if x.held => Reason::Held,
            x if x.daily => Reason::Daily,
            _ if stale => Reason::Stale,
            x if on_now(x) => Reason::Surplus,
            _ => Reason::Off,
        })
        .collect();
    d.active = st
        .loads
        .iter()
        .filter(|ls| on_now(ls) && !ls.held && (ls.surplus || ls.daily))
        .count();
    d.due = due.into_iter().filter(|x| *x > t).min();
    d
}

/// When the first grid or battery part read now turns stale: its last
/// reading and [`live::STALE_AFTER`].
pub fn stale_due(parts: &[live::PartNow], now: i64) -> Option<i64> {
    parts
        .iter()
        .filter(|p| matches!(p.role, Some(live::Role::Grid | live::Role::Battery)) && !p.stale)
        .filter_map(|p| p.at)
        .map(|at| at + i64::try_from(live::STALE_AFTER.as_millis()).unwrap_or(60_000))
        .filter(|x| *x > now)
        .min()
}

/// The surplus of a moment: the power returned to the grid, plus the
/// batteries' charge while their level is at or above `battery_min` (their
/// discharge always counts), less `margin`; none while a grid or battery
/// figure is stale, or with no grid part.
pub fn surplus_of(s: &live::Snapshot, battery_min: f64, margin: f64) -> Option<f64> {
    let grid = s.grid.as_ref().filter(|g| !g.stale)?;
    let battery = match &s.battery {
        Some(b) if b.stale => return None,
        // Below its level, or with no level unless the minimum is 0, its
        // charge is not surplus.
        Some(b) if b.w < 0.0 && s.level.map_or(battery_min > 0.0, |l| l < battery_min) => 0.0,
        Some(b) => -b.w,
        None => 0.0,
    };
    Some(-grid.w + battery - margin)
}

// ------------------------------------------------------------------ the settings

fn invalid(at: &str, msg: &str) -> ApiError {
    ApiError::invalid(at, msg)
}

/// The settings with every default written.
pub fn normalise(s: &mut Settings) {
    for l in s.loads.iter_mut().flatten() {
        l.min_on.get_or_insert_with(|| MIN_ON.to_owned());
        l.min_off.get_or_insert_with(|| MIN_OFF.to_owned());
    }
    s.battery_min.get_or_insert(0.0);
    s.margin.get_or_insert(MARGIN);
    s.delay.get_or_insert(DELAY_S);
}

/// A duration of a minute to a day.
fn minutes_ms(s: Option<&str>, default: &str) -> Option<i64> {
    parse_duration(s.unwrap_or(default)).filter(|ms| (MINUTE..=24 * 60 * MINUTE).contains(ms))
}

/// `HH:MM` as minutes of the day, `24:00` the day's end.
fn by_minutes(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (m < 60 && (h < 24 || (h == 24 && m == 0))).then_some(h * 60 + m)
}

/// The loads' rules of checked settings.
pub fn rules_of(s: &Settings) -> Vec<Rule> {
    s.loads
        .iter()
        .flatten()
        .map(|l| Rule {
            watts: l.watts,
            min_on: minutes_ms(l.min_on.as_deref(), MIN_ON).unwrap_or(10 * MINUTE),
            min_off: minutes_ms(l.min_off.as_deref(), MIN_OFF).unwrap_or(5 * MINUTE),
            daily: l
                .daily
                .as_ref()
                .and_then(|d| Some((i64::from(d.minutes) * MINUTE, by_minutes(&d.by)?))),
        })
        .collect()
}

/// Checks a surplus manager's settings in `home` (`own_id` the helper's own
/// when it is changed): one a home, 1 to 10 loads of the home taking
/// `onoff`, each once, with their figures in range. Answers its main part's
/// capability.
pub fn check(
    core: &Core,
    home: &str,
    s: &Settings,
    own_id: Option<&str>,
) -> Result<Vec<proto::PartCapability>, ApiError> {
    {
        let h = lock(&core.helpers);
        let m = lock(&core.model);
        let other = h
            .settings
            .iter()
            .any(|(id, x)| x.kind == KIND && Some(id.as_str()) != own_id && m.device_home(id) == Some(home));
        if other {
            return Err(ApiError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "a home has one surplus manager",
            ));
        }
    }
    let loads = s.loads.as_deref().unwrap_or(&[]);
    if loads.is_empty() || loads.len() > MAX_LOADS {
        return Err(invalid("/loads", "1 to 10 loads"));
    }
    let m = lock(&core.model);
    for (i, l) in loads.iter().enumerate() {
        let at = |k: &str| format!("/loads/{i}{k}");
        let takes = m
            .devices
            .get(&l.device)
            .filter(|d| d.home == home)
            .is_some_and(|d| d.part_capability(&l.part, "onoff").is_some());
        if !takes {
            return Err(invalid(&at(""), "a part of the home that takes onoff"));
        }
        if loads[..i]
            .iter()
            .any(|x| x.device == l.device && x.part == l.part)
        {
            return Err(invalid(&at(""), "a load listed once"));
        }
        if !(l.watts.is_finite() && (1.0..=MAX_WATTS).contains(&l.watts)) {
            return Err(invalid(&at("/watts"), "1 to 20000 watts"));
        }
        if minutes_ms(l.min_on.as_deref(), MIN_ON).is_none() {
            return Err(invalid(&at("/min_on"), "a minute to 24 hours"));
        }
        if minutes_ms(l.min_off.as_deref(), MIN_OFF).is_none() {
            return Err(invalid(&at("/min_off"), "a minute to 24 hours"));
        }
        if let Some(d) = &l.daily {
            let by =
                by_minutes(&d.by).ok_or_else(|| invalid(&at("/daily/by"), "HH:MM, 24:00 the day's end"))?;
            if !(1..=1440).contains(&d.minutes) || d.minutes > by {
                return Err(invalid(
                    &at("/daily/minutes"),
                    "1 to 1440 minutes, which fit between midnight and by",
                ));
            }
        }
    }
    if !s.battery_min.unwrap_or(0.0).is_finite() || !(0.0..=100.0).contains(&s.battery_min.unwrap_or(0.0)) {
        return Err(invalid("/battery_min", "0 to 100 %"));
    }
    if !(0.0..=5000.0).contains(&s.margin.unwrap_or(MARGIN)) {
        return Err(invalid("/margin", "0 to 5000 watts"));
    }
    if !(10..=600).contains(&s.delay.unwrap_or(DELAY_S)) {
        return Err(invalid("/delay", "10 to 600 seconds"));
    }
    Ok(vec![
        proto::PartCapability::new(CAP).with_values(&["power", "active"]),
    ])
}

/// The helper's parts: `main` with the surplus and the loads on, and a part
/// `load_<n>` per load with its `on` and reason.
pub fn parts(s: &Settings, main: Vec<proto::PartCapability>, name: &str) -> Vec<proto::Part> {
    let mut out = vec![proto::Part::new("main", main).label(name.to_owned())];
    for i in 0..s.loads.as_ref().map_or(0, Vec::len).min(MAX_LOADS) {
        out.push(proto::Part::new(
            format!("load_{}", i + 1),
            vec![
                proto::PartCapability::new("onoff").with_values(&["on"]),
                proto::PartCapability::new(CAP).with_values(&["reason"]),
            ],
        ));
    }
    out
}

/// The state kept for the loads that stay when the settings change, each
/// matched by device and part whatever its place; a new load starts afresh.
pub fn kept_for(old: &State, s: &Settings) -> State {
    let loads = s
        .loads
        .iter()
        .flatten()
        .map(|l| {
            old.loads
                .iter()
                .find(|x| x.device == l.device && x.part == l.part)
                .cloned()
                .unwrap_or_else(|| LoadState {
                    device: l.device.clone(),
                    part: l.part.clone(),
                    fresh: true,
                    ..LoadState::default()
                })
        })
        .collect();
    State {
        loads,
        last_switch: old.last_switch,
        ..State::default()
    }
}

// ------------------------------------------------------------------ the helper as it runs

/// Works the helper `id` out now: its surplus, its loads' reasons, at most
/// one switch, its values and its next timer.
pub fn refresh(core: &Arc<Core>, id: &str) {
    let now = now_ms();
    let Some(s) = lock(&core.helpers).settings.get(id).cloned() else {
        return;
    };
    // With energy off in its home it does nothing: its loads stay as they
    // are, and it looks again at the first reading once energy is on
    // (energy/switch.rs).
    if !super::switch::on(core, &core.home_of_device(id)) {
        return;
    }
    // At most once a second; the timer looks again.
    let worked = lock(&core.helpers).surplus.get(id).map_or(0, |x| x.worked);
    if now - worked < EVERY {
        lock(&core.helpers).due.insert(id.to_owned(), worked + EVERY);
        core.helpers_wake.notify_one();
        return;
    }
    let home = core.home_of_device(id);
    let snap = live::snapshot(core, &home);
    // While a demo's story is told there is nothing to spare: its clock
    // jumps from one evening to the next, and no load runs in between.
    let surplus = if core.makes_past() {
        Some(0.0)
    } else {
        surplus_of(&snap, s.battery_min.unwrap_or(0.0), s.margin.unwrap_or(MARGIN))
    };
    let loads: Vec<Load> = s.loads.clone().unwrap_or_default();
    let tz = core.device_time_zone(id);
    let day = tz.local_day(now);
    let rules = rules_of(&s);
    let (reported, parts): (Vec<Option<bool>>, Vec<(String, String)>) = {
        let m = lock(&core.model);
        let reported = loads
            .iter()
            .map(|l| {
                m.values
                    .get(&(
                        l.device.clone(),
                        l.part.clone(),
                        "onoff".to_owned(),
                        "on".to_owned(),
                    ))
                    .and_then(|v| v.data.as_bool())
            })
            .collect();
        let mut parts: Vec<(String, String)> = snap
            .parts
            .iter()
            .filter(|p| matches!(p.role, Some(live::Role::Grid | live::Role::Battery)))
            .map(|p| (p.device.clone(), p.part.clone()))
            .collect();
        parts.extend(loads.iter().map(|l| (l.device.clone(), l.part.clone())));
        (reported, parts)
    };
    let moment = Moment {
        t: now,
        day,
        midnight: tz.at_day_time(day, 0),
        next_midnight: tz.at_day_time(day + 1, 0),
        surplus,
        reported,
        by: rules
            .iter()
            .map(|r| r.daily.map(|(_, by)| tz.at_day_time(day, by * 60)))
            .collect(),
        grid_at: snap
            .parts
            .iter()
            .filter(|p| p.role == Some(live::Role::Grid))
            .filter_map(|p| p.at)
            .max(),
    };
    // It looks again when a grid or battery part it reads turns stale.
    let stale_at = stale_due(&snap.parts, now);
    let delay = i64::from(s.delay.unwrap_or(DELAY_S)) * SECOND;
    let (decision, st) = {
        let mut h = lock(&core.helpers);
        for p in &parts {
            let ids = h.surplus_parts.entry(p.clone()).or_default();
            if !ids.iter().any(|x| x == id) && ids.len() < 4 {
                ids.push(id.to_owned());
            }
        }
        let st = h.surplus.entry(id.to_owned()).or_default();
        for (ls, l) in st.loads.iter_mut().zip(&loads) {
            ls.device.clone_from(&l.device);
            ls.part.clone_from(&l.part);
        }
        let mut d = decide(&rules, delay, st, &moment);
        for (ls, l) in st.loads.iter_mut().zip(&loads) {
            ls.device.clone_from(&l.device);
            ls.part.clone_from(&l.part);
        }
        st.worked = now;
        if let Some((i, _, why)) = d.switch
            && let Some(l) = loads.get(i)
        {
            // The reason after it: `off`, or `stale` after stale figures.
            let w = surplus.unwrap_or(0.0);
            st.switched.retain(|x| !(x.0 == l.device && x.1 == l.part));
            st.switched.push((l.device.clone(), l.part.clone(), w, why));
            if st.switched.len() > MAX_LOADS {
                st.switched.remove(0);
            }
        }
        if d.changed || now - st.kept >= KEEP_EVERY {
            st.kept = now;
        } else {
            d.changed = false;
        }
        let st = st.clone();
        match d.due.into_iter().chain(stale_at).min() {
            Some(at) => {
                h.due.insert(id.to_owned(), at);
            }
            None => {
                h.due.remove(id);
            }
        }
        (d, st)
    };
    core.helpers_wake.notify_one();
    // Its values.
    let mid = lock(&core.model).devices.get(id).map(|d| d.module_device.clone());
    if let Some(mid) = mid {
        let reading = |part: &str, cap: &str, value: &str, data: Data| {
            let q = if data.is_null() {
                homesm_base::Quality::Unknown
            } else {
                homesm_base::Quality::Fresh
            };
            proto::Reading::new(mid.clone(), part, cap, value, data)
                .quality(q)
                .at(now)
        };
        let mut list = vec![
            reading(
                "main",
                CAP,
                "power",
                surplus.map_or(Data::Null, |x| Data::Number(x.round())),
            ),
            reading("main", CAP, "active", Data::Number(decision.active as f64)),
        ];
        for (i, r) in decision.reasons.iter().enumerate() {
            let part = format!("load_{}", i + 1);
            let on = st.loads.get(i).map_or(Data::Null, |l| Data::Bool(l.on));
            list.push(reading(&part, "onoff", "on", on));
            list.push(reading(&part, CAP, "reason", Data::Text(r.as_str().to_owned())));
        }
        let changed: Vec<proto::Reading> = {
            let m = lock(&core.model);
            list.into_iter()
                .filter(|r| {
                    m.values
                        .get(&(
                            id.to_owned(),
                            r.part.clone(),
                            r.capability.clone(),
                            r.value.clone(),
                        ))
                        .is_none_or(|v| v.data != r.data)
                })
                .collect()
        };
        if !changed.is_empty() {
            core.module_readings(crate::helpers::MODULE, changed);
        }
    }
    if decision.changed {
        keep(core, id, &st);
    }
    if let Some((i, on, _)) = decision.switch
        && let Some(l) = loads.get(i)
    {
        switch(core, id, &home, s.saved_by.as_deref(), l, on);
    }
}

/// Writes the helper's state to `home.db`, beside its settings, through
/// the database's one queue, so the writes keep their order.
fn keep(core: &Arc<Core>, id: &str, st: &State) {
    let (id, text) = (id.to_owned(), serde_json::to_string(st).unwrap_or_default());
    core.db.post(move |dbs| {
        if let Err(e) = dbs.home.execute(
            "UPDATE helper SET state = ?1 WHERE device = ?2",
            rusqlite::params![text, id],
        ) {
            tracing::warn!("surplus manager: its state was not written: {e}");
        }
    });
}

/// Switches a load through the command path, with the rights of whoever
/// saved the helper last, the helper as the cause.
fn switch(core: &Arc<Core>, id: &str, home: &str, saved_by: Option<&str>, l: &Load, on: bool) {
    let who = {
        let m = lock(&core.model);
        let p = saved_by.and_then(|p| super::device::as_person(&m, home, p));
        match p {
            Some(p) if p.device_right(&m, &l.device) >= Right::Control => Who {
                person: Some(p.person.clone()),
                rights: p.rights.clone(),
                ..Who::home(home)
            },
            _ => {
                drop(m);
                core.activity(
                    "command",
                    Some(&l.device),
                    Some(&l.part),
                    Some("onoff"),
                    Some(if on { "turn_on" } else { "turn_off" }),
                    Some(&json!({ "error": "the person who saved the surplus manager may not control it" })),
                    Some("failed"),
                    Some(&Cause::new(CauseBy::Device, id)),
                    None,
                );
                return;
            }
        }
    };
    let (core, l, id) = (core.clone(), l.clone(), id.to_owned());
    tokio::spawn(async move {
        let r = crate::commands::command(
            &core,
            &who,
            &l.device,
            &l.part,
            "onoff",
            if on { "turn_on" } else { "turn_off" },
            &Map::new(),
            10_000,
            Cause::new(CauseBy::Device, id),
            None,
        )
        .await;
        if let Err(e) = r {
            tracing::info!("surplus manager: {} was not switched: {}", l.device, e.message);
        }
    });
}

/// The activity entry's `surplus` of a command the helper sent: the
/// surplus then and the load's reason after it.
pub fn op_data(core: &Core, cause: &Cause, device: Option<&str>, part: Option<&str>) -> Option<Json> {
    if cause.by != CauseBy::Device {
        return None;
    }
    let id = cause.id.as_deref()?;
    let h = lock(&core.helpers);
    let st = h.surplus.get(id)?;
    let (_, _, w, why) = st
        .switched
        .iter()
        .rev()
        .find(|x| Some(x.0.as_str()) == device && Some(x.1.as_str()) == part)?;
    Some(json!({ "w": w.round(), "reason": why.as_str() }))
}

/// The helpers worked out again for readings of `keys`' parts.
pub fn watching(core: &Core, keys: &[crate::model::ValueKey]) -> Vec<String> {
    let h = lock(&core.helpers);
    if h.surplus_parts.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for k in keys {
        if let Some(ids) = h.surplus_parts.get(&(k.0.clone(), k.1.clone())) {
            out.extend(ids.iter().cloned());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A helper gone: what it kept goes.
pub fn forget(h: &mut crate::helpers::Helpers, id: &str) {
    h.surplus.remove(id);
    for ids in h.surplus_parts.values_mut() {
        ids.retain(|x| x != id);
    }
    h.surplus_parts.retain(|_, ids| !ids.is_empty());
}

/// For the helpers' map of who follows which part.
pub type Watched = HashMap<(String, String), Vec<String>>;

#[cfg(test)]
#[path = "surplus_tests.rs"]
mod tests;
