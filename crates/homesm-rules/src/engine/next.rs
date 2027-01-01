//! When rules run next (rules.md, "When rules run next"): the moments the
//! home's rules fire at in the coming hours, from the triggers that can be
//! planned by time (`time`, `sun`, `calendar`, `best_hours`), and the runs
//! a person left out by hand (skips), which a trigger's firing looks at
//! before it starts a run.
//!
//! The plan reads what the triggers themselves read: a time or the sun by
//! the same function that sets their timers, a calendar trigger by the
//! preview's moments, `best_hours` by the same choice from the forecast as
//! it is now. Conditions, a cooldown and the mode are not evaluated.

use std::collections::BTreeMap;

use homesm_base::time::{HOUR, MINUTE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::calendar::STARTUP_MS;
use super::{Engine, Facts};
use crate::calendar::{self as cal, Reader};
use crate::doc::{Do, Document, Pick, Step, Target, When};
use crate::eval::resolve_parts;
use crate::{DocKind, Home};

/// The longest stretch the plan reaches: 48 hours.
pub const NEXT_MAX_HOURS: i64 = 48;
/// The moments the plan gives at most.
pub const NEXT_MAX_MOMENTS: usize = 200;
/// The skips a rule keeps at most.
pub const SKIPS_PER_RULE: usize = 20;
/// The skips a home keeps at most.
pub const SKIPS_PER_HOME: usize = 200;
/// A skip covers the firings of its rule this close to its moment.
pub const SKIP_WITHIN_MS: i64 = MINUTE;
/// The format of the skips the core keeps across a restart.
const SKIPS_FORMAT: u32 = 1;
/// The stretches of a day a `best_hours` trigger is planned for at most:
/// 48 hours reach into three.
const BEST_STRETCHES: usize = 3;

/// Which kind of trigger a moment comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextKind {
    Time,
    Sun,
    Calendar,
    BestHours,
}

impl NextKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NextKind::Time => "time",
            NextKind::Sun => "sun",
            NextKind::Calendar => "calendar",
            NextKind::BestHours => "best_hours",
        }
    }
}

/// What a `best_hours` trigger picks, of which forecast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BestOf {
    pub pick: Pick,
    pub device: String,
    pub capability: String,
    pub value: String,
}

/// A moment a rule fires at (the API's `NextRun`).
#[derive(Debug, Clone, PartialEq)]
pub struct NextRun {
    pub rule: String,
    pub name: String,
    pub at: i64,
    /// `best_hours`: the end of the hours chosen (in a row), or of the hour.
    pub until: Option<i64>,
    /// The trigger's place in the rule's `when`, and its id.
    pub trigger: usize,
    pub trigger_id: String,
    pub kind: NextKind,
    pub best: Option<BestOf>,
    /// Every device the rule's steps command, itself or through the
    /// routines and scenes it runs: the core leaves out those the asker
    /// may not see.
    pub devices: Vec<String>,
    pub skipped: bool,
    /// `best_hours`: the end of the stretch of the day it is chosen in.
    pub stretch_end: Option<i64>,
}

/// One run of a rule left out by hand: its firings within
/// [`SKIP_WITHIN_MS`] of `at`, the moment it names, do not run. A
/// `best_hours` run's skip also names the trigger and the end of its
/// stretch of the day, and holds for that stretch: in a row, none of the
/// trigger's firings there run; one hour at a time, its hour counts as
/// fired, so the stretch has one fewer to choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skip {
    pub rule: String,
    #[serde(with = "super::rfc")]
    pub at: i64,
    /// The person who left it out.
    pub by: String,
    #[serde(with = "super::rfc")]
    pub made: i64,
    /// `best_hours`: the trigger's place in `when`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<usize>,
    /// `best_hours`: the end of the stretch of the day it holds for.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "super::rfc_opt")]
    pub stretch_end: Option<i64>,
}

impl Skip {
    /// When it may go: once its moment has passed, a `best_hours` one once
    /// its stretch has ended.
    fn over_at(&self) -> i64 {
        self.stretch_end.unwrap_or(self.at + SKIP_WITHIN_MS)
    }

    /// Whether it leaves out a firing.
    fn covers(&self, f: &Firing) -> bool {
        if let (Some(t), Some(end), Some((row, f_end))) = (self.trigger, self.stretch_end, f.best)
            && t == f.trigger
        {
            // A best_hours trigger's own firings, by its stretch.
            return if row { f_end == end } else { self.at == f.moment };
        }
        (self.at - f.moment).abs() <= SKIP_WITHIN_MS
    }
}

/// A firing of a rule's trigger, for the skips that may leave it out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Firing {
    /// The trigger's place in `when`.
    pub trigger: usize,
    /// When it fires, as planned.
    pub moment: i64,
    /// `best_hours`: whether in a row, and the end of its stretch.
    pub best: Option<(bool, i64)>,
}

/// Why a skip was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipRefused {
    /// No such rule.
    NotFound,
    /// The time is none of the rule's moments of the next 48 hours.
    NoMoment,
    /// The rule has [`SKIPS_PER_RULE`] already.
    RuleFull,
    /// The home has [`SKIPS_PER_HOME`] already.
    HomeFull,
}

/// The skips of a home's rules, by rule.
#[derive(Debug, Default)]
pub(crate) struct Skips {
    by_rule: BTreeMap<String, Vec<Skip>>,
}

impl Skips {
    fn count(&self) -> usize {
        self.by_rule.values().map(Vec::len).sum()
    }

    /// The rule's skip that leaves a firing out, the nearest first.
    fn covering(&self, rule: &str, f: &Firing) -> Option<&Skip> {
        self.by_rule
            .get(rule)?
            .iter()
            .filter(|s| s.covers(f))
            .min_by_key(|s| (s.at - f.moment).abs())
    }

    /// The rule's skip nearest `at`, within [`SKIP_WITHIN_MS`]; of two as
    /// near, the earlier.
    fn nearest(&self, rule: &str, at: i64) -> Option<usize> {
        self.by_rule
            .get(rule)?
            .iter()
            .enumerate()
            .filter(|(_, s)| (s.at - at).abs() <= SKIP_WITHIN_MS)
            .min_by_key(|(_, s)| ((s.at - at).abs(), s.at))
            .map(|(k, _)| k)
    }

    /// A `best_hours` trigger's hours left out: (start, end of its stretch).
    pub(crate) fn hours_of(&self, rule: &str, trigger: usize) -> Vec<(i64, i64)> {
        self.by_rule
            .get(rule)
            .map(|l| {
                l.iter()
                    .filter(|s| s.trigger == Some(trigger))
                    .filter_map(|s| Some((s.at, s.stretch_end?)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A removed rule's skips go with it; true when it had any.
    pub(crate) fn forget(&mut self, rule: &str) -> bool {
        self.by_rule.remove(rule).is_some()
    }
}

#[derive(Serialize, Deserialize)]
struct SavedSkips {
    format: u32,
    skips: Vec<Skip>,
}

impl Engine {
    /// A number that moves whenever what the coming runs read changes: a
    /// rule saved, checked again or removed, a skip, a calendar, the
    /// forecast a `best_hours` trigger reads, the home's time, a pause. A
    /// plan worked out at one number holds while it stays.
    pub fn plan_generation(&self) -> u64 {
        self.plan_gen
    }

    pub(crate) fn plan_changed(&mut self) {
        self.plan_gen = self.plan_gen.wrapping_add(1);
    }

    /// When the home's rules that are on and check fire from `now` for
    /// `hours` (1 to 48), at most 200 moments, the earliest first, and
    /// whether there were more. A calendar trigger's moments are read at
    /// the lower of the levels of the rule's saver and `asker`.
    pub fn next_runs(&self, home: &dyn Home, now: i64, hours: i64, asker: &Reader) -> (Vec<NextRun>, bool) {
        let to = now + hours.clamp(1, NEXT_MAX_HOURS) * HOUR;
        let order = |a: &NextRun, b: &NextRun| {
            a.at.cmp(&b.at)
                .then_with(|| a.rule.cmp(&b.rule))
                .then(a.trigger.cmp(&b.trigger))
        };
        let mut out: Vec<NextRun> = Vec::new();
        let rules: Vec<&String> = self
            .docs
            .keys()
            .filter(|(k, _)| *k == DocKind::Rule)
            .map(|(_, id)| id)
            .collect();
        for id in rules {
            out.extend(self.rule_next_runs(home, now, to, id, asker));
            // Kept to what can still be given, so that a home of many
            // rules holds no more than twice the answer at once.
            if out.len() > 2 * NEXT_MAX_MOMENTS {
                out.sort_by(order);
                out.truncate(NEXT_MAX_MOMENTS + 1);
            }
        }
        out.sort_by(order);
        let more = out.len() > NEXT_MAX_MOMENTS;
        out.truncate(NEXT_MAX_MOMENTS);
        (out, more)
    }

    /// The `best_hours` runs of the home's rules that are on and check that
    /// have begun and not ended at `now`: each hour, or the hours in a row,
    /// that a trigger counts as fired (one that began before the rule was
    /// saved or the core started counts too) whose end is still to come,
    /// and that no skip left out; as a moment of [`Engine::next_runs`],
    /// `at` its start and `until` its end, the earliest first. None while
    /// the home's rules are paused.
    pub fn running_runs(&self, home: &dyn Home, now: i64) -> Vec<NextRun> {
        if self.paused.is_some() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for ((kind, rule), e) in &self.docs {
            if *kind != DocKind::Rule || crate::breaks(&e.problems) {
                continue;
            }
            let Some(Document::Rule(r)) = e.doc.as_deref() else {
                continue;
            };
            if !r.enabled {
                continue;
            }
            let mut devices: Option<Vec<String>> = None;
            for (i, t) in r.when.iter().enumerate() {
                let When::BestHours {
                    device,
                    capability,
                    value,
                    pick,
                    hours,
                    in_a_row,
                    ..
                } = &t.what
                else {
                    continue;
                };
                let row = in_a_row.unwrap_or(false);
                let len = if row { i64::from(*hours) } else { 1 } * HOUR;
                let fired = e.trig.get(i).map(|s| s.best_fired.clone()).unwrap_or_default();
                for start in fired {
                    if start > now || start + len <= now {
                        continue;
                    }
                    let stretch_end = self.best_choice(home, start, &t.what, &[]).map(|c| c.period_end);
                    let firing = Firing {
                        trigger: i,
                        moment: start,
                        best: stretch_end.map(|end| (row, end)),
                    };
                    if self.skips.covering(rule, &firing).is_some() {
                        continue;
                    }
                    let devices = devices.get_or_insert_with(|| self.commanded_devices(home, rule));
                    out.push(NextRun {
                        rule: rule.clone(),
                        name: r.name.clone(),
                        at: start,
                        until: Some(start + len),
                        trigger: i,
                        trigger_id: t.id.clone(),
                        kind: NextKind::BestHours,
                        best: Some(BestOf {
                            pick: *pick,
                            device: device.clone(),
                            capability: capability.clone(),
                            value: value.clone(),
                        }),
                        devices: devices.clone(),
                        skipped: false,
                        stretch_end,
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            a.at.cmp(&b.at)
                .then_with(|| a.rule.cmp(&b.rule))
                .then(a.trigger.cmp(&b.trigger))
        });
        out
    }

    /// One rule's moments from `now` to `to`, at most 201: none for a rule
    /// that is off, does not check, or while the home's rules are paused.
    fn rule_next_runs(&self, home: &dyn Home, now: i64, to: i64, rule: &str, asker: &Reader) -> Vec<NextRun> {
        if self.paused.is_some() {
            return Vec::new();
        }
        let Some(e) = self.docs.get(&(DocKind::Rule, rule.to_owned())) else {
            return Vec::new();
        };
        if crate::breaks(&e.problems) {
            return Vec::new();
        }
        let Some(doc) = e.doc.clone() else {
            return Vec::new();
        };
        let Document::Rule(r) = doc.as_ref() else {
            return Vec::new();
        };
        if !r.enabled {
            return Vec::new();
        }
        let cap = NEXT_MAX_MOMENTS + 1;
        // (trigger, at, until, the end of a best_hours stretch)
        let mut found: Vec<(usize, i64, Option<i64>, Option<i64>)> = Vec::new();
        for (i, t) in r.when.iter().enumerate() {
            match &t.what {
                When::Time { .. } | When::Sun { .. } => {
                    let mut after = now;
                    while found.len() < cap {
                        let Some(next) = self.next_trigger_time(home, after, &t.what) else {
                            break;
                        };
                        if next <= after || next > to {
                            break;
                        }
                        found.push((i, next, None, None));
                        after = next;
                    }
                }
                When::BestHours { in_a_row, .. } => {
                    let row = in_a_row.unwrap_or(false);
                    let fired = self.best_counted(rule, i, row);
                    for (at, until, end) in self.best_moments(home, now, to, &t.what, &fired) {
                        found.push((i, at, Some(until), Some(end)));
                    }
                    // An hour left out, one at a time, stays among them.
                    if !row {
                        for (at, end) in self.skips.hours_of(rule, i) {
                            found.push((i, at, Some(at + HOUR), Some(end)));
                        }
                    }
                }
                _ => {}
            }
        }
        if r.when.iter().any(|t| matches!(t.what, When::Calendar(_))) {
            let saver = self.reader_of(DocKind::Rule, rule);
            let (moments, _) = self.moments_to(home, now, to, &doc, rule, &saver, asker);
            for (tid, p, _) in moments {
                if let Some(i) = r.when.iter().position(|t| t.id == tid) {
                    found.push((i, p.at, None, None));
                }
            }
        }
        found.retain(|(_, at, _, _)| *at >= now && *at <= to);
        found.sort_by_key(|(i, at, _, _)| (*at, *i));
        found.truncate(cap);
        if found.is_empty() {
            return Vec::new();
        }
        let devices = self.commanded_devices(home, rule);
        found
            .into_iter()
            .filter_map(|(i, at, until, stretch_end)| {
                let t = r.when.get(i)?;
                let (kind, best) = match &t.what {
                    When::Time { .. } => (NextKind::Time, None),
                    When::Sun { .. } => (NextKind::Sun, None),
                    When::Calendar(_) => (NextKind::Calendar, None),
                    When::BestHours {
                        device,
                        capability,
                        value,
                        pick,
                        ..
                    } => (
                        NextKind::BestHours,
                        Some(BestOf {
                            pick: *pick,
                            device: device.clone(),
                            capability: capability.clone(),
                            value: value.clone(),
                        }),
                    ),
                    _ => return None,
                };
                let row = matches!(
                    t.what,
                    When::BestHours {
                        in_a_row: Some(true),
                        ..
                    }
                );
                let firing = Firing {
                    trigger: i,
                    moment: at,
                    best: stretch_end.map(|end| (row, end)),
                };
                Some(NextRun {
                    rule: rule.to_owned(),
                    name: r.name.clone(),
                    at,
                    until,
                    trigger: i,
                    trigger_id: t.id.clone(),
                    kind,
                    best,
                    devices: devices.clone(),
                    skipped: self.skips.covering(rule, &firing).is_some(),
                    stretch_end,
                })
            })
            .collect()
    }

    /// A `best_hours` trigger's moments from `now` to `to`: (start, end,
    /// the end of its stretch) of each hour, or of each window in a row,
    /// chosen in the stretches of the day the time reaches, from the forecast
    /// as it is now. `fired` are the starts it counts as fired.
    fn best_moments(
        &self,
        home: &dyn Home,
        now: i64,
        to: i64,
        w: &When,
        fired: &[i64],
    ) -> Vec<(i64, i64, i64)> {
        let mut out = Vec::new();
        let mut after = now;
        for _ in 0..BEST_STRETCHES {
            let Some(c) = self.best_choice(home, after, w, fired) else {
                break;
            };
            for (start, _) in &c.picks {
                if *start >= now && *start <= to {
                    out.push((*start, start + c.hours * HOUR, c.period_end));
                }
            }
            if c.period_end >= to || c.period_end <= after {
                break;
            }
            after = c.period_end;
        }
        out
    }

    /// Every device a rule's steps command, itself or through the routines
    /// and scenes it runs: its `command` steps' targets (every part of a
    /// kind in a place as it is now) and the players of a `say`, each once.
    /// A step that is turned off commands nothing; "the part that fired" is
    /// not known before the trigger fires.
    fn commanded_devices(&self, home: &dyn Home, rule: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo = vec![(DocKind::Rule, rule.to_owned())];
        let mut seen: Vec<(DocKind, String)> = Vec::new();
        let add = |target: &Target, capability: &str, out: &mut Vec<String>| {
            if matches!(target, Target::Trigger { .. } | Target::Blank { .. }) {
                return;
            }
            for (device, _) in resolve_parts(home, target, None, capability).unwrap_or_default() {
                if !out.contains(&device) {
                    out.push(device);
                }
            }
        };
        while let Some(k) = todo.pop() {
            if seen.contains(&k) || seen.len() > self.limits.documents {
                continue;
            }
            let Some(doc) = self.docs.get(&k).and_then(|e| e.doc.clone()) else {
                seen.push(k);
                continue;
            };
            match doc.as_ref() {
                Document::Scene(s) => {
                    for x in &s.settings {
                        add(&x.target, &x.capability, &mut out);
                    }
                }
                d => walk_on(d.steps(), &mut |s: &Step| match &s.what {
                    Do::Command {
                        target, capability, ..
                    } => add(target, capability, &mut out),
                    Do::Say { on, .. } => {
                        for p in on {
                            add(p, "media_playback", &mut out);
                        }
                    }
                    Do::RunRoutine { routine, .. } => todo.push((DocKind::Routine, routine.clone())),
                    Do::ApplyScene { scene, .. } => todo.push((DocKind::Scene, scene.clone())),
                    _ => {}
                }),
            }
            seen.push(k);
        }
        out
    }

    // --- skips

    /// Leaves out the rule's run at its moment of the next 48 hours nearest
    /// `at`, within a minute (of two as near, the earlier), as `asker` reads
    /// them, for `by`. Gives the skip, stored at that moment, and whether it
    /// is new: a skip that leaves that moment out already is given as it is.
    pub fn add_skip(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        at: i64,
        by: &str,
        asker: &Reader,
    ) -> Result<(Skip, bool), SkipRefused> {
        self.prune_skips(now);
        if self.get(DocKind::Rule, rule).is_none() {
            return Err(SkipRefused::NotFound);
        }
        let moments = self.rule_next_runs(home, now, now + NEXT_MAX_HOURS * HOUR, rule, asker);
        let Some(m) = moments
            .iter()
            .filter(|m| (m.at - at).abs() <= SKIP_WITHIN_MS)
            .min_by_key(|m| ((m.at - at).abs(), m.at))
        else {
            return Err(SkipRefused::NoMoment);
        };
        if let Some(s) = self.skips.covering(rule, &self.firing_of(rule, m)) {
            return Ok((s.clone(), false));
        }
        if self.skips.by_rule.get(rule).map_or(0, Vec::len) >= SKIPS_PER_RULE {
            return Err(SkipRefused::RuleFull);
        }
        if self.skips.count() >= SKIPS_PER_HOME {
            return Err(SkipRefused::HomeFull);
        }
        let skip = Skip {
            rule: rule.to_owned(),
            at: m.at,
            by: by.to_owned(),
            made: now,
            trigger: m.stretch_end.map(|_| m.trigger),
            stretch_end: m.stretch_end,
        };
        self.put_skip(home, now, skip.clone());
        Ok((skip, true))
    }

    /// Takes back the rule's skip that leaves out its moment of the next 48
    /// hours nearest `at`, within a minute (of two as near, the earlier), as
    /// the coming runs give them now, read at the rule's saver's levels: a
    /// `best_hours` run's skip holds for its stretch wherever the forecast
    /// moved the run, so it is found at the run's new moment. Else the skip
    /// nearest `at`, within a minute (of two as near, the earlier). Gives
    /// it; none when it has none there.
    pub fn remove_skip(&mut self, home: &dyn Home, now: i64, rule: &str, at: i64) -> Option<Skip> {
        let k = self.skip_of(home, now, rule, at)?;
        let list = self.skips.by_rule.get_mut(rule)?;
        let gone = list.remove(k);
        if list.is_empty() {
            self.skips.by_rule.remove(rule);
        }
        self.plan_changed();
        self.rearm_best(home, now, rule);
        Some(gone)
    }

    /// The place in the rule's skips of the one [`Engine::remove_skip`] takes
    /// back.
    fn skip_of(&self, home: &dyn Home, now: i64, rule: &str, at: i64) -> Option<usize> {
        let saver = self.reader_of(DocKind::Rule, rule);
        let moments = self.rule_next_runs(home, now, now + NEXT_MAX_HOURS * HOUR, rule, &saver);
        let planned = moments
            .iter()
            .filter(|m| (m.at - at).abs() <= SKIP_WITHIN_MS)
            .min_by_key(|m| ((m.at - at).abs(), m.at));
        if let Some(m) = planned
            && let Some(s) = self.skips.covering(rule, &self.firing_of(rule, m))
        {
            return self.skips.by_rule.get(rule)?.iter().position(|x| x == s);
        }
        self.skips.nearest(rule, at)
    }

    /// Keeps a skip: a new one, or one put back as it was (a write that
    /// failed is undone). Its rule's `best_hours` triggers are planned again.
    pub fn put_skip(&mut self, home: &dyn Home, now: i64, skip: Skip) {
        let rule = skip.rule.clone();
        let list = self.skips.by_rule.entry(rule.clone()).or_default();
        if !list.contains(&skip) {
            list.push(skip);
            list.sort_by_key(|s| s.at);
        }
        self.plan_changed();
        self.rearm_best(home, now, &rule);
    }

    /// A rule's `best_hours` triggers look again, after its skips changed.
    fn rearm_best(&mut self, home: &dyn Home, now: i64, rule: &str) {
        let Some(Document::Rule(r)) = self.get(DocKind::Rule, rule) else {
            return;
        };
        let best: Vec<u8> = r
            .when
            .iter()
            .enumerate()
            .filter(|(_, t)| matches!(t.what, When::BestHours { .. }))
            .map(|(i, _)| i as u8)
            .collect();
        for i in best {
            if self.trig_state(rule, i).is_some() {
                self.best_rearm(home, now, rule, i);
            }
        }
    }

    /// A planned moment as a firing, for the skips that may leave it out.
    fn firing_of(&self, rule: &str, m: &NextRun) -> Firing {
        Firing {
            trigger: m.trigger,
            moment: m.at,
            best: m.stretch_end.map(|end| (self.in_a_row(rule, m.trigger), end)),
        }
    }

    /// Whether a rule's trigger is `best_hours` in a row.
    fn in_a_row(&self, rule: &str, trigger: usize) -> bool {
        match self.get(DocKind::Rule, rule) {
            Some(Document::Rule(r)) => matches!(
                r.when.get(trigger).map(|t| &t.what),
                Some(When::BestHours {
                    in_a_row: Some(true),
                    ..
                })
            ),
            _ => false,
        }
    }

    /// The starts a `best_hours` trigger counts as fired in its choice: those
    /// it fired for and, one hour at a time, the hours left out of it.
    pub(crate) fn best_counted(&self, rule: &str, trigger: usize, in_a_row: bool) -> Vec<i64> {
        let mut out = self
            .docs
            .get(&(DocKind::Rule, rule.to_owned()))
            .and_then(|e| e.trig.get(trigger))
            .map(|s| s.best_fired.clone())
            .unwrap_or_default();
        if !in_a_row {
            for (start, _) in self.skips.hours_of(rule, trigger) {
                if !out.contains(&start) {
                    out.push(start);
                }
            }
        }
        out
    }

    /// Every skip of the home's rules, by rule and moment.
    pub fn skips(&self) -> Vec<Skip> {
        self.skips.by_rule.values().flatten().cloned().collect()
    }

    /// What the core keeps across a restart: the skips, with their format.
    pub fn save_skips(&self) -> Value {
        serde_json::to_value(SavedSkips {
            format: SKIPS_FORMAT,
            skips: self.skips(),
        })
        .unwrap_or(Value::Null)
    }

    /// Gives back what [`Engine::save_skips`] kept, once the documents are
    /// loaded: a skip of a rule that is no longer there goes, and so does
    /// one whose moment (or stretch) has passed beyond what a start can
    /// still catch up. Within the limits, the earliest kept.
    pub fn restore_skips(&mut self, home: &dyn Home, saved: &Value, now: i64) {
        let Ok(saved) = serde_json::from_value::<SavedSkips>(saved.clone()) else {
            return;
        };
        if saved.format != SKIPS_FORMAT {
            return;
        }
        let mut skips = saved.skips;
        skips.sort_by_key(|s| s.at);
        let mut rules: Vec<String> = Vec::new();
        for s in skips {
            let full = self
                .skips
                .by_rule
                .get(&s.rule)
                .is_some_and(|l| l.len() >= SKIPS_PER_RULE || l.iter().any(|x| x.at == s.at));
            if s.over_at() + cal::MAX_CATCH_UP_MS < now
                || self.get(DocKind::Rule, &s.rule).is_none()
                || full
                || self.skips.count() >= SKIPS_PER_HOME
            {
                continue;
            }
            if !rules.contains(&s.rule) {
                rules.push(s.rule.clone());
            }
            self.skips.by_rule.entry(s.rule.clone()).or_default().push(s);
        }
        self.plan_changed();
        for r in rules {
            self.rearm_best(home, now, &r);
        }
    }

    /// A trigger fires the rule: when a skip leaves the firing out, the run
    /// is kept as a trace `ignored` that says who left it out. A firing that
    /// would start no run (the rule is off or does not check, or the home's
    /// rules are paused) is left to say why itself.
    pub(crate) fn skip_firing(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        f: &Firing,
        facts: &Facts,
    ) -> bool {
        if self.paused.is_some() {
            return false;
        }
        let Some(e) = self.docs.get(&(DocKind::Rule, rule.to_owned())) else {
            return false;
        };
        let on =
            !crate::breaks(&e.problems) && matches!(e.doc.as_deref(), Some(Document::Rule(r)) if r.enabled);
        if !on {
            return false;
        }
        let Some(s) = self.skips.covering(rule, f).cloned() else {
            return false;
        };
        let name = home.person(&s.by).map_or_else(|| s.by.clone(), |p| p.name);
        let mut facts = facts.clone();
        facts.extra.insert("skipped_by".into(), json!(s.by));
        self.ignored(
            now,
            DocKind::Rule,
            rule,
            &facts,
            None,
            &format!("skipped by {name}"),
        );
        true
    }

    /// Skips whose moment has passed go, a `best_hours` one once its stretch
    /// has ended. While the core has just started a calendar moment that
    /// passed while it was stopped may still be caught up, so its skip stays
    /// as long as that can be.
    pub(crate) fn prune_skips(&mut self, now: i64) {
        if self.skips.by_rule.is_empty() {
            return;
        }
        let starting = self.cal.started.is_some_and(|s| now - s <= STARTUP_MS);
        let grace = if starting { cal::MAX_CATCH_UP_MS } else { 0 };
        let before = self.skips.count();
        self.skips.by_rule.retain(|_, list| {
            list.retain(|s| s.over_at() + grace >= now);
            !list.is_empty()
        });
        if self.skips.count() != before {
            self.plan_changed();
        }
    }
}

/// Calls `f` for every step that is on, and the steps inside it.
fn walk_on<'a>(steps: &'a [Step], f: &mut impl FnMut(&'a Step)) {
    for s in steps {
        if s.enabled == Some(false) {
            continue;
        }
        f(s);
        match &s.what {
            Do::If { branches, otherwise } => {
                for b in branches {
                    walk_on(&b.then, f);
                }
                if let Some(e) = otherwise {
                    walk_on(e, f);
                }
            }
            Do::Repeat { steps, .. } => walk_on(steps, f),
            Do::Parallel { branches, .. } => {
                for b in branches {
                    walk_on(b, f);
                }
            }
            _ => {}
        }
        for (_, e) in s.what.inner_lists() {
            walk_on(e, f);
        }
    }
}
