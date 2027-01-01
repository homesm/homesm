//! The past of a demo's home that its devices would have written: a year of
//! energy, and ten days of readings, states, presence and modes, as the
//! story's file of it says (`demo/past.json`, [`format`]). Called once, when
//! every moment of the story is told and the clock stands at now.
//!
//! The simulated household of the crate `homesm-house` stands behind it, the
//! same the simulated module goes by from now on: its counters are exact
//! sums, so a meter's past is what the module says now less what the
//! household used since, and nothing jumps where the past ends.
//!
//! - What the devices said while the story was told is deleted first
//!   ([`history::past::clear`]): the past takes its place.
//! - Rows of hours that ended are written as rows; the hour that runs goes
//!   through the history itself, whose summaries go on from it.
//! - What a device says now stays: its past leads to it.

mod format;
mod numbers;
mod passing;
mod sleep;
mod states;
mod times;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use homesm_base::catalogue::ValueDef;
use homesm_base::time::{DAY, HOUR, MINUTE, SECOND};
use homesm_base::{Cause, CauseBy, Data};
use homesm_house::{House, Kind, Params, Sums, What, Who};
use homesm_rules::{HomeMode, PresenceChange};
use serde_json::{Value as Json, json};

use self::format::{File, Home, Keep, Like, Meter, Number, Of, Track};
use self::numbers::{Days, Series};
use self::sleep::Slept;
use self::states::{By, Change, Ends, Made};
use self::times::Household;
use super::days::{self, Kind as DayKind};
use crate::core::{Core, lock};
use crate::history::past::{Past, Values};
use crate::history::{self, OnInput, StatKind, StatRow, TotalRule};
use crate::model::ValueNames;

const FIVE: i64 = 5 * MINUTE;
/// How long before now a reading begins to be led to what it is now.
const LED: f64 = (5 * HOUR) as f64;
/// Points of a counter's readings, beside its statistics.
const COUNTED_EVERY: i64 = 15 * MINUTE;

/// Readings of a number, oldest first: when, and what.
type Points = Vec<(i64, f64)>;

/// What the story says of the past, and what it was told with.
pub(super) struct Told<'a> {
    /// The file `past` of `story.json` names, read; none when it names none.
    pub doc: Option<&'a Json>,
    /// The story's folder.
    pub folder: &'a Path,
    /// What the story's entries kept, by name, as the API answered it.
    pub names: &'a HashMap<String, Json>,
    /// The simulated module's devices, by the id its home file gives them:
    /// the core's ids, which stay when a device is replaced.
    pub devices: &'a HashMap<String, String>,
    /// The moment the home is made: the past ends here.
    pub now: i64,
    /// The households, worked out once for all that asks.
    pub houses: Houses,
}

/// A household by its kind and its home: a year of days, worked out once.
#[derive(Default)]
pub(super) struct Houses(Mutex<HashMap<(String, String), Arc<House>>>);

impl Told<'_> {
    /// The id of what the story kept under a name, or the id itself.
    fn id(&self, name: &str) -> String {
        self.names
            .get(name)
            .and_then(|v| v["id"].as_str())
            .unwrap_or(name)
            .to_owned()
    }

    fn device(&self, of: &str) -> Result<String, String> {
        let Some(id) = of.strip_prefix("sim:") else {
            return self
                .names
                .get(of)
                .and_then(|v| v["id"].as_str())
                .map(str::to_owned)
                .ok_or_else(|| format!("the story kept nothing under {of:?}"));
        };
        self.devices
            .get(id)
            .cloned()
            .ok_or_else(|| format!("the simulated home has no device {id}"))
    }
}

/// A value the past is written for.
#[derive(Clone)]
struct Value {
    id: i64,
    key: ValueNames,
    def: &'static ValueDef,
    /// What it says now, and when it said so.
    now: Data,
    at: i64,
    /// The states it has, for one of a few.
    options: Vec<String>,
    /// Whether it has an activity entry when it changes.
    happens: bool,
    /// A counter's rule.
    rule: Option<TotalRule>,
    /// Whether its time on is counted, for an estimate of what it uses.
    timed: bool,
}

impl Value {
    /// A state as the history keeps it.
    fn state(&self, d: &Data) -> Option<i64> {
        match d {
            Data::Bool(b) => Some(i64::from(*b)),
            Data::Text(s) => Some(self.options.iter().position(|o| o == s).map_or(-1, |i| i as i64)),
            _ => None,
        }
    }

    fn stat(&self) -> Option<StatKind> {
        match self.rule {
            Some(r) => Some(StatKind::Total(r)),
            None => (self.def.statistics.as_deref() == Some("measurement")).then_some(StatKind::Measurement),
        }
    }

    fn round(&self, v: f64) -> f64 {
        let k = 10f64.powi(self.def.decimals.unwrap_or(1).min(6) as i32);
        (v * k).round() / k
    }
}

/// Someone whose presence is written.
struct Someone {
    id: String,
    name: String,
    who: Who,
    at_home: bool,
    /// Whether the home has them asleep, and what the story made of it.
    asleep: bool,
    slept: Vec<Slept>,
    /// The device the log names, and its part.
    by: Option<String>,
    sources: Vec<Value>,
}

/// A home with everything its past needs, ready to be worked out away from
/// the model.
struct Work {
    home: String,
    plan: Home,
    kind: Kind,
    house: Arc<House>,
    /// The family's house, whose plan the cabin and the studio go by.
    family: Arc<House>,
    days: Vec<(i64, DayKind)>,
    values: HashMap<Of, Value>,
    people: Vec<Someone>,
    mode: Option<HomeMode>,
    charger: Option<(String, String)>,
    /// The ids of the story's people by their kept names.
    names: HashMap<String, String>,
    /// The states the file does not name: what they are, and what the story
    /// made of them.
    loose: Vec<Value>,
    /// What the story made of the devices at its moments, by their value.
    made: HashMap<i64, Vec<Made>>,
    /// The modes the story put the home in, and whether their entry is there.
    made_modes: Vec<(i64, HomeMode, bool)>,
    first_day: i64,
    long_day: i64,
    /// Since when the home is there.
    since: i64,
    now: i64,
}

/// What the house counted up to each hour of the year and each 5 minutes of
/// the last days: worked out once for all of a home's counters.
struct Counted {
    first: i64,
    hours: Vec<Sums>,
    from: i64,
    fives: Vec<Sums>,
}

impl Counted {
    fn of(house: &House, first: i64, open: i64, now: i64) -> Counted {
        let from = history::five_min_kept_from(now).max(first);
        let every = |from: i64, len: i64| {
            let times = (from..=open).step_by(len as usize);
            times.map(|t| house.sums(t)).collect()
        };
        Counted {
            first,
            hours: every(first, HOUR),
            from,
            fives: every(from, FIVE),
        }
    }

    fn at(&self, t: i64) -> Option<&Sums> {
        let look = |from: i64, len: i64, all: &'_ [Sums]| -> Option<usize> {
            let i = usize::try_from((t - from).div_euclid(len)).ok()?;
            ((t - from).rem_euclid(len) == 0 && i < all.len()).then_some(i)
        };
        match look(self.first, HOUR, &self.hours) {
            Some(i) => self.hours.get(i),
            None => self.fives.get(look(self.from, FIVE, &self.fives)?),
        }
    }
}

/// What follows the rows of a home, once they are written.
#[derive(Default)]
struct Tail {
    /// The points of the hour that runs, oldest first.
    numbers: Vec<(i64, Points, Option<StatKind>)>,
    on_times: Vec<(i64, Vec<(i64, OnInput)>)>,
    /// Since when values are what they are now.
    since: Vec<(ValueNames, i64)>,
    people: Vec<(String, i64)>,
    /// Since when they sleep; none: they are up.
    asleep: Vec<(String, Option<i64>)>,
    mode: Option<i64>,
    rows: usize,
}

/// Whether the story's file of the past can be read, before anything is made.
pub(super) fn check(doc: &serde_json::Value) -> Result<(), String> {
    format::read(doc).map(|_| ())
}

/// What the story left of the simulated devices that their own plans have
/// otherwise at this moment, for the module to keep it for its time
/// ([`super::maker::world`]): a lamp a rule lit half an hour ago is still lit
/// when the home is shown, and the past ends with it.
pub(super) async fn left(core: &Arc<Core>, told: &Told<'_>) -> Result<Vec<Json>, String> {
    let works = gather(core, told, false).await?;
    let mut out = Vec::new();
    for w in &works {
        let all = w
            .left()
            .map_err(|e| format!("{}: the past: {}: {e}", told.folder.display(), w.home))?;
        let m = lock(&core.model);
        for ((device, part, capability, value), to, until) in all {
            let sim = m.devices.get(&device).filter(|d| d.module == super::MODULE);
            if let Some(d) = sim.filter(|_| part == "main") {
                out.push(json!({
                    "device": d.module_device, "capability": capability, "value": value,
                    "to": to, "for_ms": until - w.now,
                }));
            }
        }
    }
    Ok(out)
}

/// Every home of the file with what the story made of its devices. What the
/// devices said while the story was told goes from the files; what someone or
/// something of the story made of them stays. `says`: what is missing is said.
async fn gather(core: &Arc<Core>, told: &Told<'_>, says: bool) -> Result<Vec<Work>, String> {
    let Some(doc) = told.doc else {
        return Ok(Vec::new());
    };
    let failed = |e: String| format!("{}: the past: {e}", told.folder.display());
    let file = format::read(doc).map_err(failed)?;
    let mut works = prepare(core, told, file, says).map_err(failed)?;
    let now = works.first().map_or(told.now, |w| w.now);
    let all: Values = works
        .iter()
        .flat_map(Work::all)
        .chain(rest(core, &works, says))
        .collect();
    let ids: HashSet<i64> = all.iter().map(|v| v.0).collect();
    let groups = |w: &Work| -> Vec<ValueNames> {
        let of = w.plan.states.iter().filter(|t| !t.any.is_empty());
        of.filter_map(|t| w.values.get(&t.of).map(|v| v.key.clone()))
            .collect()
    };
    let worked_out: Vec<ValueNames> = works.iter().flat_map(groups).collect();
    lock(&core.history).forget_before(&ids, now);
    core.flush(false).await;
    let kept = core
        .db
        .call(move |dbs| history::past::clear(dbs, &all, &worked_out, now))
        .await?;
    for (t, key, is, by) in kept.changes {
        for w in &mut works {
            if let Some(v) = w.values.values().chain(&w.loose).find(|v| v.key == key) {
                let made = Made {
                    t,
                    ends: w.ends(&key, &is, &by),
                    is: is.clone(),
                    by: by.clone(),
                };
                w.made.entry(v.id).or_default().push(made);
            }
        }
    }
    for (t, home, mode, named) in kept.modes {
        for w in works.iter_mut().filter(|w| w.home == home) {
            w.made_modes.extend(HomeMode::parse(&mode).map(|m| (t, m, named)));
        }
    }
    for (t, home, person, asleep, cause) in kept.sleeps {
        for w in works.iter_mut().filter(|w| w.home == home) {
            if let Some(p) = w.people.iter_mut().find(|p| p.id == person) {
                p.slept.push(Slept {
                    t,
                    asleep,
                    cause: cause.clone(),
                });
            }
        }
    }
    Ok(works)
}

/// Writes the past.
pub(super) async fn write(core: &Arc<Core>, told: &Told<'_>) -> Result<(), String> {
    if told.doc.is_none() {
        return Ok(());
    }
    let began = std::time::Instant::now();
    let failed = |e: String| format!("{}: the past: {e}", told.folder.display());
    let works = gather(core, told, true).await?;
    let now = works.first().map_or(told.now, |w| w.now);
    let mut rows = 0;
    let mut after = Vec::new();
    for w in works {
        after.push((w.home.clone(), w.plan.hunt.clone(), w.plan.bills.clone()));
        let home = w.home.clone();
        let tail = core
            .db
            .call(move |dbs| w.write(dbs))
            .await
            .map_err(|e| failed(format!("{home}: {e}")))?;
        rows += tail.rows;
        follow(core, &home, tail).await?;
    }
    core.flush(false).await;
    crate::helpers::read_stretches_again(core);
    let written = began.elapsed();
    crate::energy::past::settle(core, now).await?;
    for (home, hunt, bills) in after {
        money(core, told, &home, hunt, &bills)
            .await
            .map_err(|e| failed(format!("{home}: {e}")))?;
    }
    lock(&core.history).order_recent();
    tracing::info!(
        "the demo's past was written: {rows} rows in {:.1} s, its days and months of energy in {:.1} s",
        written.as_secs_f64(),
        (began.elapsed() - written).as_secs_f64()
    );
    Ok(())
}

/// The home's power hunt and its bills, which are made from the figures the
/// past gave it.
async fn money(
    core: &Arc<Core>,
    told: &Told<'_>,
    home: &str,
    hunt: Option<format::Hunt>,
    bills: &[format::Bill],
) -> Result<(), String> {
    let zone = core.home_time_zone(home);
    let today = zone.local_day(told.now);
    let asker = |name: &str| {
        crate::pictures::asker(&lock(&core.model), home, &told.id(name))
            .ok_or_else(|| format!("{name:?} has nothing to say here"))
    };
    if let Some(h) = hunt {
        let at = times::seconds(&h.time).ok_or_else(|| format!("{:?} is no time of the day", h.time))?;
        let joined = h.joined.iter().map(|w| told.id(w)).collect();
        let started = zone.at_day_time(today - h.days, at as u32);
        crate::energy::hunt::put_past(core, &asker(&h.by)?, started, joined).await?;
    }
    for b in bills {
        let (year, month, _) = homesm_base::time::civil_from_days(today);
        let first = |back: i64| {
            let n = year * 12 + i64::from(month) - 1 - back;
            homesm_base::time::days_from_civil(n.div_euclid(12), (n.rem_euclid(12) + 1) as u32, 1)
        };
        let days = (first(b.month), first(b.month - 1) - 1);
        let added = zone.at_day_time(days.1 + b.entered, 20 * 3600).min(told.now);
        crate::energy::bills::put_past(core, &asker(&b.by)?, days, added, b.times).await?;
    }
    Ok(())
}

/// The hour that runs, through the history itself, and since when things
/// are what they are.
async fn follow(core: &Arc<Core>, home: &str, tail: Tail) -> Result<(), String> {
    {
        let mut h = lock(&core.history);
        for (value, points, stat) in tail.numbers {
            // Readings since the past was worked out opened periods of now,
            // which the past would be older than.
            h.drop_running(value);
            for (t, v) in points {
                h.number(value, t, Some(v), stat);
            }
        }
        for (value, inputs) in tail.on_times {
            h.forget_on_times(&[value]);
            for (t, input) in inputs {
                h.on_time(value, t, input);
            }
        }
    }
    {
        let mut m = lock(&core.model);
        let mut dirty = lock(&core.dirty);
        for (key, t) in tail.since {
            if let Some(v) = m.values.get_mut(&key) {
                v.since = t;
                v.at = v.at.max(t);
            }
            dirty.extend(m.value_ids.get(&key));
        }
    }
    crate::presence::past::since(core, home, &tail.people, &tail.asleep, tail.mode).await?;
    core.flush(false).await;
    Ok(())
}

/// Everything the past needs of the core, read at once.
fn prepare(core: &Arc<Core>, told: &Told<'_>, file: File, says: bool) -> Result<Vec<Work>, String> {
    let now = homesm_base::time::now_ms().max(told.now);
    let main = told.id(crate::model::FIRST_HOME);
    let made = made_at(core, told.now);
    let house = |kind: Kind, home: &str| {
        let mut p = Params::of(kind, made);
        p.zone = core.home_time_zone(home);
        let key = (format!("{kind:?} {}", p.made), home.to_owned());
        // Each of its numbers reads the same days.
        let new = || Arc::new(House::new(p).holding(file.long_days as usize + 1));
        lock(&told.houses.0).entry(key).or_insert_with(new).clone()
    };
    let family = house(Kind::Family, &main);
    // The household goes by the days off its crate knows, as the module
    // that shows it does: they have to be those the home knows.
    let zone = family.params().zone.clone();
    let today = zone.local_day(told.now);
    let other = (today - homesm_house::DAYS_BEHIND..=today + 40)
        .filter(|d| {
            let (plan, kind) = (
                family.plan(zone.at_day_time(*d, 12 * 3600)),
                days::kind(core, &main, *d),
            );
            plan.free == kind.work || plan.school != kind.school
        })
        .count();
    if other > 0 && says {
        tracing::warn!("{other} days of the demo's household are no such days in the home's own calendar");
    }
    let (days, long) = (file.days, file.long_days);
    let names: HashMap<String, String> = told.names.keys().map(|n| (n.clone(), told.id(n))).collect();
    let mut out = Vec::new();
    for mut h in file.homes {
        let home = told.id(&h.home);
        let kind = Kind::named(&h.house).ok_or_else(|| format!("{:?} is no kind of household", h.house))?;
        let zone = core.home_time_zone(&home);
        let today = zone.local_day(now);
        let there = h.days.unwrap_or(i64::MAX).clamp(1, homesm_house::DAYS_BEHIND);
        let of_home: Vec<(i64, DayKind)> = (today - there..=today)
            .map(|d| (d, days::kind(core, &home, d)))
            .collect();
        let mut values = HashMap::new();
        let mut missing = Vec::new();
        let wanted = h
            .meters
            .iter()
            .map(|m| &m.of)
            .chain(h.numbers.iter().map(|n| &n.of))
            .chain(h.states.iter().map(|t| &t.of));
        for of in wanted {
            match value(core, told, of)? {
                Some(v) => {
                    if values.insert(of.clone(), v).is_some() {
                        return Err(format!("{of:?} stands twice in the file"));
                    }
                }
                None => missing.push(format!("{} {}.{}", of.device, of.capability, of.value)),
            }
            // A blind that has a position moves to it.
            if of.value == POSITION {
                let of = moving(of);
                if let Some(v) = value(core, told, &of)? {
                    values.insert(of, v);
                }
            }
        }
        for (of, v) in unnamed(core, &home, &values, &h.others) {
            let like = h
                .others
                .iter()
                .find(|o| o.value == format!("{}.{}", of.capability, of.value));
            if let Some(o) = like {
                h.numbers.push(Number {
                    of: of.clone(),
                    every: o.every,
                    keep: Keep::Short,
                    like: o.like.clone(),
                    noise: o.noise,
                    min: o.min,
                    max: o.max,
                });
                values.insert(of, v);
            }
        }
        let mut people = Vec::new();
        for p in &h.people {
            let id = told.id(&p.person);
            let who = Who::named(&p.who).ok_or_else(|| format!("{:?} is nobody of the household", p.who))?;
            let mut sources = Vec::new();
            for of in &p.sources {
                match value(core, told, of)? {
                    Some(v) => sources.push(v),
                    None => missing.push(format!("{} {}.{}", of.device, of.capability, of.value)),
                }
            }
            let by = p.by.as_deref().map(|d| told.device(d)).transpose()?;
            let m = lock(&core.model);
            let Some(person) = m.people.get(&id) else {
                return Err(format!("{:?} is nobody the story made", p.person));
            };
            // Someone whose presence the home does not follow has none.
            let state = m.presence.home(&home).and_then(|hp| hp.state.get(&id));
            let known = |s: &&crate::presence::PersonState| s.state != crate::presence::Where::Unknown;
            let Some(state) = state.filter(known) else {
                missing.push(format!("the presence of {}", p.person));
                continue;
            };
            people.push(Someone {
                name: person.name.clone(),
                who,
                by,
                at_home: state.state == crate::presence::Where::Home,
                asleep: state.asleep_since.is_some(),
                slept: Vec::new(),
                sources,
                id,
            });
        }
        if !missing.is_empty() && says {
            tracing::warn!("the past of {home} leaves out: {}", missing.join(", "));
        }
        let charger = match &h.charger {
            Some(c) => Some((told.device(&c.device)?, told.device(&c.car)?)),
            None => None,
        };
        let mode = lock(&core.model)
            .presence
            .home(&home)
            .and_then(|hp| hp.house.mode.as_ref().map(|m| m.mode));
        out.push(Work {
            house: house(kind, &home),
            family: family.clone(),
            kind,
            days: of_home,
            values,
            people,
            mode: mode.filter(|_| h.modes),
            charger,
            names: names.clone(),
            loose: Vec::new(),
            made: HashMap::new(),
            made_modes: Vec::new(),
            first_day: today - days.min(there),
            long_day: today - long.min(there),
            since: now - there * DAY,
            now,
            plan: h,
            home,
        });
    }
    let named: HashSet<i64> = out.iter().flat_map(Work::all).map(|v| v.0).collect();
    for w in &mut out {
        w.loose = loose(core, &w.home, &named);
    }
    Ok(out)
}

const POSITION: &str = "position";

/// The name a value's chances go by.
fn named(of: &Of) -> String {
    format!("{} {}.{}", of.device, of.capability, of.value)
}

/// The value that says how a blind moves, of the one that says where it is.
fn moving(of: &Of) -> Of {
    Of {
        value: "moving".into(),
        ..of.clone()
    }
}

/// A value as the core knows it; none when the device never said it.
fn value(core: &Core, told: &Told<'_>, of: &Of) -> Result<Option<Value>, String> {
    let key: ValueNames = (
        told.device(&of.device)?,
        of.part.clone(),
        of.capability.clone(),
        of.value.clone(),
    );
    if history::kept(&key.2, &key.3).is_none() {
        return Err(format!(
            "{}.{} is no value history keeps",
            of.capability, of.value
        ));
    }
    Ok(known(&lock(&core.model), &key))
}

/// Whether a device is one of those a story's home is made of: a simulated
/// one, or one that is worked out of them.
fn told_of(d: &crate::model::DeviceRec) -> bool {
    [super::MODULE, crate::helpers::MODULE].contains(&d.module.as_str())
}

/// The numbers of a home's simulated devices `others` tells of, which the
/// file does not name itself.
fn unnamed(
    core: &Core,
    home: &str,
    named: &HashMap<Of, Value>,
    others: &[format::Other],
) -> Vec<(Of, Value)> {
    if others.is_empty() {
        return Vec::new();
    }
    let has: HashSet<i64> = named.values().map(|v| v.id).collect();
    let m = lock(&core.model);
    let mut out: Vec<(Of, Value)> = m
        .values
        .keys()
        .filter(|k| {
            others
                .iter()
                .any(|o| o.value.split_once('.') == Some((&k.2, &k.3)))
        })
        .filter_map(|k| {
            let d = m
                .devices
                .get(&k.0)
                .filter(|d| d.home == home && d.module == super::MODULE)?;
            let v = known(&m, k).filter(|v| !has.contains(&v.id) && v.now.as_f64().is_some())?;
            let of = Of {
                device: format!("sim:{}", d.module_device),
                part: k.1.clone(),
                capability: k.2.clone(),
                value: k.3.clone(),
            };
            Some((of, v))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The states of a home's devices the file does not name, which are what
/// they are now but where the story made something of them.
fn loose(core: &Core, home: &str, named: &HashSet<i64>) -> Vec<Value> {
    let m = lock(&core.model);
    let mut out: Vec<Value> = m
        .values
        .iter()
        .filter(|(k, v)| {
            matches!(v.data, Data::Bool(_) | Data::Text(_))
                && m.devices.get(&k.0).is_some_and(|d| d.home == home && told_of(d))
        })
        .filter_map(|(k, _)| known(&m, k))
        .filter(|v| v.happens && v.state(&v.now).is_some_and(|s| s >= 0) && !named.contains(&v.id))
        .collect();
    out.sort_by_key(|v| v.id);
    out
}

/// A value of the model that history keeps.
fn known(m: &crate::model::Model, key: &ValueNames) -> Option<Value> {
    let def = history::kept(&key.2, &key.3)?;
    let ((named, id), v) = (m.value_ids.get_key_value(key)?, m.values.get(key)?);
    let device = m.devices.get(&key.0);
    let options = device
        .and_then(|d| d.part_capability(&key.1, &key.2))
        .and_then(|pc| pc.limits.get(&key.3))
        .and_then(|l| l.options.clone())
        .unwrap_or_else(|| def.options.clone());
    let total = history::summarised(def) == Some(true);
    let plug = device.is_some_and(|d| d.kind == "plug" || d.part_kind(&key.1) == "plug");
    Some(Value {
        id: *id,
        def,
        now: v.data.clone(),
        at: v.at,
        options,
        happens: def.changes != "periodic" && !matches!(v.data, Data::Number(_)),
        rule: total.then(|| TotalRule::of(def.unit.as_deref(), plug, false)),
        timed: crate::energy::on_time_input(m, named, &v.data).is_some(),
        key: ValueNames::clone(key),
    })
}

/// The numbers and texts the file does not name: what they said at a moment
/// here and there goes too, as it would be a line of days between two
/// readings.
fn rest(core: &Core, works: &[Work], says: bool) -> Values {
    let named: HashSet<i64> = works.iter().flat_map(Work::all).map(|v| v.0).collect();
    let m = lock(&core.model);
    let mut out = Vec::new();
    for (key, v) in &m.values {
        let Some(id) = m.value_ids.get(key) else {
            continue;
        };
        let device = m.devices.get(&key.0).filter(|d| told_of(d));
        let Some(device) = device.filter(|_| !named.contains(id)) else {
            continue;
        };
        let Some(def) = history::kept(&key.2, &key.3) else {
            continue;
        };
        let sim = device.module == super::MODULE;
        if says && sim && history::summarised(def) == Some(true) && matches!(v.data, Data::Number(_)) {
            tracing::warn!(
                "the past has nothing for the counter {} {}.{}",
                device.module_device,
                key.2,
                key.3
            );
        }
        out.push((*id, ValueNames::clone(key)));
    }
    out
}

/// When the simulated households were made, as their module keeps it in its
/// home file, so that both count the same yesterday; `now` where it does not.
fn made_at(core: &Core, now: i64) -> i64 {
    let file = core
        .cfg
        .data_dir
        .join("modules")
        .join(super::MODULE)
        .join("home.yaml");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines()
        .find_map(|l| l.trim().strip_prefix("made:"))
        .and_then(|t| homesm_base::time::parse_rfc3339(t.trim().trim_matches(['"', '\''])))
        .unwrap_or(now)
}

/// The first whole hour after `t`.
fn hour_after(t: i64) -> i64 {
    t - t.rem_euclid(HOUR) + HOUR
}

impl Work {
    /// Every value its past is written for.
    fn all(&self) -> impl Iterator<Item = (i64, ValueNames)> + '_ {
        let sources = self.people.iter().flat_map(|p| &p.sources);
        let all = self.values.values().chain(sources).chain(&self.loose);
        all.map(|v| (v.id, v.key.clone()))
    }

    /// The hour that runs begins here: rows of the hours before it are
    /// written as rows.
    fn open_hour(&self) -> i64 {
        self.now - self.now.rem_euclid(HOUR)
    }

    /// The first whole hour of the household this home was there for.
    fn first_hour(&self) -> i64 {
        hour_after(self.house.begins()).max(hour_after(self.since))
    }

    fn household(&self) -> Household<'_> {
        Household {
            house: &self.house,
            family: &self.family,
        }
    }

    /// The days from `first` to today.
    fn days(&self, first: i64) -> Result<Days<'_>, String> {
        let h = self.household();
        let days = self
            .days
            .iter()
            .filter(|(d, _)| *d >= first)
            .map(|(d, k)| h.day(*d, *k))
            .collect();
        Days::of(h, first, days, &self.plan.rooms)
    }

    /// Works a home's past out and writes it, on the database thread.
    fn write(self, dbs: &mut crate::db::Dbs) -> Result<Tail, String> {
        let (mut past, mut tail) = (Past::default(), Tail::default());
        let counted = Counted::of(&self.house, self.first_hour(), self.open_hour(), self.now);
        for m in &self.plan.meters {
            let Some(v) = self.values.get(&m.of) else { continue };
            self.meter(v, m, &counted, &mut past, &mut tail)?;
            self.put(dbs, &mut past, false)?;
        }
        if let Some((charger, car)) = &self.charger {
            let from = self.house.begins();
            let all: Vec<_> = self
                .house
                .sessions(from, self.now)
                .into_iter()
                .filter(|s| s.start >= from && s.end < self.now)
                .map(|s| crate::energy::past::Session {
                    start: s.start,
                    end: s.end,
                    energy: s.energy,
                })
                .collect();
            tail.rows += crate::energy::past::put_sessions(
                dbs,
                &self.home,
                (charger, "main"),
                Some(car),
                &all,
                self.now,
            )?;
        }
        let long = self.days(self.long_day)?;
        let short = self.days(self.first_day)?;
        // The whole of the household's days where something needs them.
        let whole =
            self.plan.states.iter().any(|t| t.year) || self.plan.numbers.iter().any(|n| n.keep == Keep::Year);
        let first = self.days.first().map_or(self.first_day, |d| d.0);
        let year = self.days(if whole { first } else { self.first_day })?;
        for n in &self.plan.numbers {
            let Some(v) = self.values.get(&n.of) else { continue };
            let days = match n.keep {
                Keep::Short => &short,
                Keep::Long => &long,
                Keep::Year => &year,
            };
            self.number(v, n, days, &mut past, &mut tail)
                .map_err(|e| format!("{}: {e}", n.of.device))?;
            self.put(dbs, &mut past, false)?;
        }
        for t in &self.plan.states {
            let Some(v) = self.values.get(&t.of) else { continue };
            self.track(v, t, if t.year { &year } else { &short }, &mut past, &mut tail)
                .map_err(|e| format!("{}: {e}", t.of.device))?;
            self.put(dbs, &mut past, false)?;
        }
        for v in &self.loose {
            self.loosely(v, &short, &mut past, &mut tail);
            self.put(dbs, &mut past, false)?;
        }
        if self.kind == Kind::Family {
            let from = self.house.params().zone.at_day_time(self.first_day, 0);
            for p in &self.people {
                history::past::drop_sleeps(dbs, &self.home, &p.id, from, self.now)?;
            }
        }
        self.people(&short, &mut past, &mut tail);
        if let Some(mode) = self.mode {
            let all = self.modes(mode, &mut past, &mut tail);
            crate::presence::past::put_modes(dbs, &self.home, &all, self.now)?;
        }
        self.put(dbs, &mut past, true)?;
        tail.rows += past.written();
        Ok(tail)
    }

    fn put(&self, dbs: &mut crate::db::Dbs, past: &mut Past, last: bool) -> Result<(), String> {
        if past.len() >= history::past::BATCH || (last && past.len() > 0) {
            history::past::write(dbs, past.batch(), self.now)?;
        }
        Ok(())
    }

    /// A counter: rows of every hour since the household began, of every 5
    /// minutes that are kept, and its readings.
    fn meter(
        &self,
        v: &Value,
        m: &Meter,
        counted: &Counted,
        past: &mut Past,
        tail: &mut Tail,
    ) -> Result<(), String> {
        let Data::Number(reads) = v.now else { return Ok(()) };
        let what: Vec<What> = m
            .what
            .iter()
            .map(|w| What::named(w).ok_or_else(|| format!("no household has {w:?}")))
            .collect::<Result<_, _>>()?;
        let used = |t: i64| -> f64 {
            let of = |s: &Sums| what.iter().map(|w| s.get(*w)).sum::<f64>() * m.times;
            match counted.at(t) {
                Some(s) => of(s),
                None => of(&self.house.sums(t)),
            }
        };
        // What it says now, less what was used since: whole numbers, so
        // that each row is the difference of two readings.
        let start = reads - used(v.at.min(self.now));
        let count = |t: i64| (start + used(t)).round();
        let row = |start: i64, len: i64, was: f64, is: f64| StatRow {
            value_id: v.id,
            start,
            sum: Some(is - was),
            last: Some(is),
            n: Some((len / MINUTE).min(12)),
            ..StatRow::default()
        };
        let (first, open) = (self.first_hour(), self.open_hour());
        let mut was = count(first);
        let mut begun = false;
        for t in (first..open).step_by(HOUR as usize) {
            let is = count(t + HOUR);
            // A counter that came later (the battery's) has no hours before.
            begun |= what.is_empty() || used(t + HOUR) > 0.0;
            if begun {
                past.stat(true, row(t, HOUR, was, is));
            }
            was = is;
        }
        let fives = history::five_min_kept_from(self.now).max(first);
        let mut was = count(fives);
        for t in (fives..open).step_by(FIVE as usize) {
            let is = count(t + FIVE);
            past.stat(false, row(t, FIVE, was, is));
            if (t + FIVE).rem_euclid(COUNTED_EVERY) == 0 {
                past.number(v.id, t + FIVE, is);
            }
            was = is;
        }
        // The hour that runs, from just after its beginning: a counter's
        // reading at the hour itself is the hour's before.
        let mut points = vec![(open + 1, count(open))];
        points.extend(
            (open + FIVE..self.now)
                .step_by(FIVE as usize)
                .map(|t| (t, count(t))),
        );
        points.push((self.now, count(self.now)));
        // Never back, by a rounding.
        let mut most = f64::MIN;
        for p in &mut points {
            p.1 = p.1.max(most);
            most = p.1;
        }
        tail.numbers.push((v.id, points, v.stat()));
        Ok(())
    }

    /// A number's points over `days`, oldest first, led to what it reads now;
    /// none where it has none now.
    fn points(&self, v: &Value, n: &Number, days: &Days) -> Result<Option<Points>, String> {
        if let Like::Mean(of) | Like::Sum(of) = &n.like {
            let mut all: Vec<Points> = Vec::with_capacity(of.len());
            for one in of {
                let other = self.plan.numbers.iter().find(|o| o.of == *one);
                let (Some(o), Some(v)) = (other, self.values.get(one)) else {
                    return Err(format!("{} is not among the home's numbers", one.device));
                };
                if matches!(o.like, Like::Mean(_) | Like::Sum(_)) {
                    return Err(format!("{} is itself worked out of others", one.device));
                }
                let o = Number {
                    every: n.every,
                    ..o.clone()
                };
                all.push(self.points(v, &o, days)?.unwrap_or_default());
            }
            let by = if matches!(n.like, Like::Mean(_)) {
                all.len().max(1) as f64
            } else {
                1.0
            };
            let first = all.first().cloned().unwrap_or_default();
            let sum = |i: usize| all.iter().filter_map(|p| p.get(i)).map(|p| p.1).sum::<f64>();
            let out = first.iter().enumerate().map(|(i, p)| (p.0, v.round(sum(i) / by)));
            return Ok(Some(out.collect()));
        }
        let name = format!("{} {}.{}", n.of.device, n.of.capability, n.of.value);
        let mut series = Series::of(days, &n.like, n.noise, &name)?;
        let limits = |x: f64| {
            let x = n.min.map_or(x, |m| x.max(m));
            v.round(n.max.map_or(x, |m| x.min(m)))
        };
        let reads = v.now.as_f64();
        let from = days.home.zone().at_day_time(days.first(), 0);
        let every = n.every * MINUTE;
        let begin = from - from.rem_euclid(HOUR);
        if series.begins_before() > 0 {
            series.at(begin - series.begins_before(), self.now);
        }
        // How far the model is from what the device says now fades in over
        // the last hours: worked out by a second run to now where a room
        // remembers, which every point has to pass.
        let mut points = Points::new();
        for t in (begin..self.now).step_by(every as usize) {
            points.extend(series.at(t, self.now).map(|x| (t, x)));
        }
        let Some(ends) = series.at(self.now, self.now) else {
            return Ok(None);
        };
        let off = reads.map_or(0.0, |r| {
            if series.is_led() {
                r - ends
            } else if matches!(n.like, format::Like::Drain(_)) {
                r
            } else {
                0.0
            }
        });
        let drains = matches!(n.like, format::Like::Drain(_));
        for p in &mut points {
            let share = if drains {
                1.0
            } else {
                (-(self.now - p.0) as f64 / LED).exp()
            };
            p.1 = limits(p.1 + off * share);
        }
        points.push((self.now, reads.unwrap_or_else(|| limits(ends))));
        Ok(Some(points))
    }

    /// A number: its readings, its summaries, and the hour that runs.
    fn number(
        &self,
        v: &Value,
        n: &Number,
        days: &Days,
        past: &mut Past,
        tail: &mut Tail,
    ) -> Result<(), String> {
        let Some(points) = self.points(v, n, days)? else {
            return Ok(());
        };
        let zone = days.home.zone();
        let open = self.open_hour();
        let raw = self.now - (self.now - zone.at_day_time(self.first_day, 0)).min(crate::KEEP_HISTORY_MS);
        let fives = history::five_min_kept_from(self.now);
        let stat = v.stat();
        let (mut running, mut open_points) = (Points::new(), Points::new());
        let row = |start: i64, of: &[(i64, f64)]| {
            let mean = of.iter().map(|p| p.1).sum::<f64>() / of.len().max(1) as f64;
            StatRow {
                value_id: v.id,
                start,
                mean: Some((mean * 100.0).round() / 100.0),
                min: of.iter().map(|p| p.1).reduce(f64::min),
                max: of.iter().map(|p| p.1).reduce(f64::max),
                n: Some(of.len() as i64),
                ..StatRow::default()
            }
        };
        let mut was: Option<(i64, f64)> = None;
        for (t, x) in points {
            if t >= open {
                open_points.push((t, x));
                continue;
            }
            // As the history keeps it: a reading that repeats is not stored
            // again, but for one now and then.
            if t >= raw && was.is_none_or(|(at, y)| y != x || t - at >= HOUR) {
                past.number(v.id, t, x);
                was = Some((t, x));
            }
            if stat.is_none() {
                continue;
            }
            if t >= fives {
                past.stat(false, row(t - t.rem_euclid(FIVE), &[(t, x)]));
            }
            if running
                .first()
                .is_some_and(|f| f.0.div_euclid(HOUR) != t.div_euclid(HOUR))
            {
                past.stat(true, row(running[0].0 - running[0].0.rem_euclid(HOUR), &running));
                running.clear();
            }
            running.push((t, x));
        }
        if let Some(f) = running.first() {
            past.stat(true, row(f.0 - f.0.rem_euclid(HOUR), &running));
        }
        tail.numbers.push((v.id, open_points, stat));
        Ok(())
    }

    fn cause(&self, by: Option<&By>) -> Option<Cause> {
        let person = |name: &str| {
            Some(Cause {
                by: CauseBy::Person,
                id: Some(self.names.get(name)?.clone()),
                parent: None,
            })
        };
        match by? {
            By::Person(who) => person(who.name()),
            By::Named(name) => match name.split_once(':') {
                Some((kind, id)) => Some(Cause {
                    by: match kind {
                        "scene" => CauseBy::Scene,
                        "routine" => CauseBy::Routine,
                        "device" => CauseBy::Device,
                        _ => CauseBy::Rule,
                    },
                    // A device by the name the story keeps it under.
                    id: Some(match kind {
                        "device" => self.names.get(id)?.clone(),
                        _ => id.to_owned(),
                    }),
                    parent: None,
                }),
                None => person(name),
            },
        }
    }

    /// The changes of a value that are kept, with their entries in the log.
    fn put_changes(&self, v: &Value, all: &[Change], from: i64, past: &mut Past) {
        for (i, c) in all.iter().enumerate() {
            let next = all.get(i + 1).map_or(i64::MAX, |n| n.t);
            if c.t < from {
                // What it was when the days begin.
                if next > from {
                    self.put_state(v, from, &c.is, past);
                }
                continue;
            }
            self.put_state(v, c.t, &c.is, past);
            if c.again {
                past.drop_entry(c.t, &v.key);
            } else if v.happens && i > 0 && !c.made {
                let k = &v.key;
                past.activity(
                    c.t,
                    "change",
                    (Some(&k.0), Some(&k.1), Some(&k.2), Some(&k.3)),
                    &json!(c.is),
                    self.cause(c.by.as_ref()).as_ref(),
                    None,
                    &self.home,
                );
            }
        }
    }

    fn put_state(&self, v: &Value, t: i64, is: &Data, past: &mut Past) {
        match is {
            Data::Number(x) => past.number(v.id, t, *x),
            other => {
                if let Some(s) = v.state(other) {
                    past.state(v.id, t, s);
                }
            }
        }
    }

    /// What the story made of a value.
    fn made_of(&self, v: &Value) -> &[Made] {
        self.made.get(&v.id).map_or(&[], Vec::as_slice)
    }

    /// What becomes of a change the story made.
    fn ends(&self, (_, _, capability, value): &ValueNames, is: &Data, by: &str) -> Ends {
        if let Some(p) = passing::of(capability, value, is) {
            return Ends::Passes(p);
        }
        let plays = (capability.as_str(), value.as_str()) == ("media_playback", "state")
            && is.as_str() == Some("playing");
        match self.plan.says.get(by).filter(|_| plays) {
            Some(s) => Ends::After((s * SECOND as f64) as i64),
            None => Ends::Holds,
        }
    }

    /// What a thing is when nothing is on, and whose nights it has.
    fn usual<'a>(&'a self, rest: &'a Data) -> states::Usual<'a> {
        states::Usual {
            rest,
            house: Some(&self.house),
        }
    }

    /// The changes of a track with what the story made of it.
    fn changes(&self, v: &Value, track: &Track, days: &Days) -> Result<Vec<Change>, String> {
        let all = states::changes(track, days, &named(&track.of), self.now + states::SAME)?;
        let mut all = states::with_made(all, self.made_of(v), self.now, &self.usual(&track.rest));
        if let Some(moves) = self
            .values
            .get(&moving(&track.of))
            .filter(|_| track.of.value == POSITION)
        {
            states::moved_when(&mut all, self.made_of(moves));
        }
        Ok(all)
    }

    /// The same, led to what it is now, and since when it is that.
    fn row(&self, v: &Value, track: &Track, days: &Days) -> Result<(Vec<Change>, Option<i64>), String> {
        let mut all = self.changes(v, track, days)?;
        let since = states::lead(&mut all, &v.now, &named(&track.of), self.now);
        Ok((all, since))
    }

    /// The changes of a state the file does not name: what it is now all the
    /// time, but for what the story made of it.
    fn loose_changes(&self, v: &Value, from: i64) -> Vec<Change> {
        let still = v.key.2 == "window_covering";
        let is = if still {
            Data::Text("stopped".into())
        } else {
            v.now.clone()
        };
        let day = vec![Change::at(from, is.clone())];
        states::with_made(day, self.made_of(v), self.now, &self.usual(&is))
    }

    /// The values the story left otherwise than their devices' plans have
    /// them now, and until when: what someone lit half an hour ago is lit.
    fn left(&self) -> Result<Vec<(ValueNames, Data, i64)>, String> {
        let days = self.days(self.first_day)?;
        let from = days.home.zone().at_day_time(self.first_day, 0);
        let mut out = Vec::new();
        let mut look = |v: &Value, all: Vec<Change>| {
            if let Some(last) = all.last()
                && last.is != v.now
                && let Some(until) = last.holds.filter(|h| *h > self.now)
            {
                out.push((v.key.clone(), last.is.clone(), until));
            }
        };
        for t in self.plan.states.iter().filter(|t| t.any.is_empty()) {
            if let Some(v) = self.values.get(&t.of).filter(|v| !self.made_of(v).is_empty()) {
                look(v, self.changes(v, t, &days)?);
            }
        }
        for v in self.loose.iter().filter(|v| !self.made_of(v).is_empty()) {
            look(v, self.loose_changes(v, from));
        }
        Ok(out)
    }

    /// A state the file does not name.
    fn loosely(&self, v: &Value, days: &Days, past: &mut Past, tail: &mut Tail) {
        let from = days.home.zone().at_day_time(self.first_day, 0);
        let mut all = self.loose_changes(v, from);
        let since = states::lead(&mut all, &v.now, &v.key.0, self.now);
        self.put_changes(v, &all, from, past);
        tail.since.extend(since.map(|t| (v.key.clone(), t)));
    }

    fn track(
        &self,
        v: &Value,
        track: &Track,
        days: &Days,
        past: &mut Past,
        tail: &mut Tail,
    ) -> Result<(), String> {
        let from = days.home.zone().at_day_time(self.first_day, 0);
        let (all, since) = if track.any.is_empty() {
            self.row(v, track, days)?
        } else {
            let mut of = Vec::with_capacity(track.any.len());
            for device in &track.any {
                let one = Of {
                    device: device.clone(),
                    ..track.of.clone()
                };
                let other = self.plan.states.iter().find(|t| t.of == one && t.any.is_empty());
                let (Some(t), Some(v)) = (other, self.values.get(&one)) else {
                    return Err(format!("{device} is not among the home's states"));
                };
                of.push(self.row(v, t, days)?.0);
            }
            let mut all = states::any(&of);
            let since = states::lead(&mut all, &v.now, &track.of.device, self.now);
            (all, since)
        };
        if let Some(moves) = self
            .values
            .get(&moving(&track.of))
            .filter(|_| track.of.value == POSITION)
        {
            let mut how = states::moving(&all, self.made_of(moves), self.now);
            let since = states::lead(&mut how, &moves.now, &track.of.device, self.now);
            self.put_changes(moves, &how, from, past);
            tail.since
                .extend(since.filter(|t| *t >= from).map(|t| (moves.key.clone(), t)));
        }
        self.put_changes(v, &all, from, past);
        if let Some(t) = since.filter(|t| *t >= from) {
            tail.since.push((v.key.clone(), t));
        }
        if v.timed {
            let open = self.open_hour();
            for (hour, share) in states::hours_on(&all, i64::MIN, open) {
                past.stat(
                    true,
                    StatRow {
                        value_id: v.id,
                        start: hour,
                        mean: track.level,
                        sum: Some((share * 1000.0).round() / 1000.0),
                        ..StatRow::default()
                    },
                );
            }
            // The hour that runs goes on in the history.
            let mut inputs: Vec<(i64, OnInput)> = Vec::new();
            for c in &all {
                let on = OnInput::On(c.is.as_bool());
                match inputs.last_mut() {
                    Some(l) if c.t <= open => *l = (open, on),
                    _ => inputs.push((c.t.max(open), on)),
                }
            }
            if let Some(level) = track.level {
                inputs.insert(0, (open, OnInput::Level(Some(level))));
            }
            inputs.push((self.now, OnInput::On(v.now.as_bool())));
            tail.on_times.push((v.id, inputs));
        }
        Ok(())
    }

    /// Who came and went: the people's sources, and the entries of the log
    /// their presence would have written.
    fn people(&self, days: &Days, past: &mut Past, tail: &mut Tail) {
        let from = days.home.zone().at_day_time(self.first_day, 0);
        for p in &self.people {
            let mut all: Vec<Change> = Vec::new();
            for day in days.all() {
                // Every moment someone passes the door, and the day's first.
                let mut times: Vec<i64> = [day.plan.start].to_vec();
                times.extend(days.home.passes(p.who, day));
                for t in times.into_iter().filter(|t| *t < self.now) {
                    let is = Data::Bool(days.home.is_here(p.who, day, t));
                    if all.last().is_none_or(|l| l.is != is) {
                        all.push(Change::at(t, is));
                    }
                }
            }
            for v in &p.sources {
                let mut of = all.clone();
                let name = format!("{} {}", v.key.0, v.key.2);
                let since = states::lead(&mut of, &v.now, &name, self.now);
                self.put_changes(v, &of, from, past);
                tail.since.extend(since.map(|t| (v.key.clone(), t)));
            }
            // The home has at home whom the day has out: nothing says that
            // they came back.
            if p.at_home && all.len() > 1 && all.last().is_some_and(|l| l.is == Data::Bool(false)) {
                all.pop();
            }
            // The same entries as the home writes.
            let since = states::lead(&mut all, &Data::Bool(p.at_home), &p.id, self.now);
            tail.people.extend(since.map(|t| (p.id.clone(), t)));
            let seen = p.by.as_ref().map(|_| Cause {
                by: CauseBy::Module,
                id: Some(super::MODULE.to_owned()),
                parent: None,
            });
            for c in all.iter().skip(1).filter(|c| c.t >= from) {
                let change = if c.is == Data::Bool(true) {
                    PresenceChange::Arrives
                } else {
                    PresenceChange::Leaves
                };
                let (data, text) = crate::presence::past::person_entry(&self.home, &p.id, &p.name, change);
                past.activity(
                    c.t,
                    "person",
                    (p.by.as_deref(), p.by.as_ref().map(|_| "main"), None, None),
                    &data,
                    seen.as_ref(),
                    Some(text),
                    &self.home,
                );
            }
            if self.kind != Kind::Family {
                continue;
            }
            let nights = self.nights(p, days);
            tail.asleep.push((
                p.id.clone(),
                nights.last().filter(|s| s.asleep && p.at_home).map(|s| s.t),
            ));
            // What the days began with is no change.
            for s in nights.iter().filter(|s| s.t > from) {
                let change = if s.asleep {
                    PresenceChange::FallsAsleep
                } else {
                    PresenceChange::WakesUp
                };
                let (data, text) = crate::presence::past::person_entry(&self.home, &p.id, &p.name, change);
                past.activity(
                    s.t,
                    "person",
                    (None, None, None, None),
                    &data,
                    s.cause.as_ref(),
                    Some(text),
                    &self.home,
                );
            }
        }
    }

    /// When someone slept in the last days.
    fn nights(&self, p: &Someone, days: &Days) -> Vec<Slept> {
        let from = days.home.zone().at_day_time(self.first_day, 0);
        let made: Vec<Slept> = p.slept.iter().filter(|s| s.t >= from).cloned().collect();
        sleep::nights(p.who, days, &made, p.asleep, self.now)
    }

    /// The home's modes since the household began, by its plan: away while
    /// nobody is here, on holiday the weeks everyone is, night while they
    /// sleep. The entries of the log are those of the last days.
    fn modes(&self, now_is: HomeMode, past: &mut Past, tail: &mut Tail) -> Vec<(i64, HomeMode)> {
        let h = self.household();
        let from = h.zone().at_day_time(self.first_day, 0);
        // The third says that the story made it, whose entry is there.
        let mut all: Vec<(i64, HomeMode, bool)> = Vec::new();
        for (d, kind) in &self.days {
            let day = h.day(*d, *kind);
            let holiday = self.kind == Kind::Family
                && day.plan.out_at(Who::Eva, day.plan.start + 12 * HOUR)
                    == Some(homesm_house::Place::Holiday);
            let mut times = vec![day.plan.start];
            times.extend(day.plan.empty.iter().flat_map(|e| [e.0, e.1]));
            times.extend(
                [day.plan.up_till, day.plan.wake, day.plan.good_night]
                    .into_iter()
                    .flatten(),
            );
            times.sort_unstable();
            for t in times.into_iter().filter(|t| *t < self.now.min(day.plan.end)) {
                let mode = if holiday {
                    HomeMode::Holiday
                } else if day.plan.empty_at(t) || day.plan.away {
                    HomeMode::Away
                } else if day.plan.asleep_at(t) {
                    HomeMode::Night
                } else {
                    HomeMode::Home
                };
                if all.last().is_none_or(|l| l.1 != mode) {
                    all.push((t, mode, false));
                }
            }
        }
        for (t, mode, named) in &self.made_modes {
            let near = all
                .iter_mut()
                .filter(|m| m.1 == *mode && !m.2 && (m.0 - t).abs() <= states::SAME)
                .min_by_key(|m| (m.0 - t).abs());
            match near {
                Some(m) => (m.0, m.2) = (*t, *named),
                None if *named => all.push((*t, *mode, true)),
                None => {}
            }
        }
        all.sort_by_key(|m| m.0);
        all.dedup_by(|b, a| b.1 == a.1 && !b.2);
        // The mode the home is in now is its own.
        if let Some(last) = all.last().copied() {
            if last.1 != now_is {
                all.push((
                    (self.now - 9 * MINUTE).max((last.0 + self.now) / 2),
                    now_is,
                    false,
                ));
            }
            tail.mode = all.last().map(|l| l.0);
        }
        for (t, mode, _) in all.iter().filter(|m| m.0 >= from && !m.2) {
            let (data, text) = crate::presence::past::mode_entry(&self.home, *mode);
            past.activity(
                (*t + SECOND).min(self.now),
                "presence",
                (None, None, None, None),
                &data,
                None,
                Some(text),
                &self.home,
            );
        }
        all.into_iter().map(|m| (m.0, m.1)).collect()
    }
}

#[cfg(test)]
mod tests;
