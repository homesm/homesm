//! Finding habits in a home's history (architecture.md, A49): what it looks
//! for, how sure it must be, and the limits, all in one place and with no
//! I/O, so that tests feed it made-up history.
//!
//! Three kinds: the same command by a person at about the same time on most
//! days (`daily`); a command a person sends soon after coming home, at any
//! time or after dark (`after_arrival`); a light that is usually off by a
//! time at night (`left_on`, a watch: it becomes a hunch only when the light
//! is still on 30 minutes after that time).

use std::collections::{BTreeMap, BTreeSet};

use homesm_base::time::{DAY, HOUR, MINUTE, weekday};
use homesm_base::tz::TimeZone;

/// Days of history looked at, at most: the last two weeks, within what
/// history keeps.
pub const DAYS: i64 = 14;
/// Activity entries read for one home, at most; the rest are not read.
pub const MAX_ENTRIES: usize = 100_000;
/// Different commands followed, at most; others are left out.
pub const MAX_COMMANDS: usize = 500;
/// Times of one command followed, at most.
pub const MAX_TIMES: usize = 200;
/// Lights looked at, at most.
pub const MAX_LIGHTS: usize = 50;
/// Arrivals followed, at most.
pub const MAX_ARRIVALS: usize = 500;
/// A habit is seen on at least this many days, or after this many arrivals
/// or on this many evenings.
pub const MIN_DAYS: u32 = 5;
pub const MIN_ARRIVALS: u32 = 4;
/// "About the same time": within this much either side of its usual time.
pub const AROUND: i64 = 30 * MINUTE;
/// "Soon after coming home".
pub const AFTER_ARRIVAL: i64 = 10 * MINUTE;
/// How sure: on at least this share of the days, arrivals or evenings
/// looked at; after dark, on at most `LIGHT_SHARE` of the arrivals in
/// daylight.
pub const SHARE: f64 = 0.7;
pub const LIGHT_SHARE: f64 = 0.3;
/// A light counts as usually off by a time when it was off by then on this
/// share of the evenings it was on; it is looked at this long after.
pub const OFF_SHARE: f64 = 0.8;
pub const CHECK_AFTER: i64 = 30 * MINUTE;
/// An evening, for a light left on: from 18:00 until 04:00 the next day.
const EVENING_FROM: i64 = 18 * HOUR;
const EVENING_UNTIL: i64 = 28 * HOUR;
/// Capabilities never suggested: locks and alarms are a person's to decide.
const NEVER: [&str; 2] = ["lock", "alarm_panel"];

/// A command as a habit names it: a part and a command with no arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cmd {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub command: String,
}

/// Something the history says happened.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    /// A person sent a command with no arguments, and it was not refused.
    Command { cmd: Cmd, person: String },
    /// A person came home.
    Arrival { person: String },
    /// A light was turned on or off.
    Light { device: String, part: String, on: bool },
}

/// What the finder is given.
pub struct Input<'a> {
    /// In time order.
    pub entries: &'a [(i64, Seen)],
    pub tz: &'a TimeZone,
    /// Latitude and longitude, for "after dark".
    pub location: Option<(f64, f64)>,
    pub now: i64,
    /// The parts that are lights with on and off.
    pub lights: &'a BTreeSet<(String, String)>,
    /// Kinds of part never suggested (protected kinds).
    pub protected: &'a BTreeSet<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Daily,
    AfterArrival,
    LeftOn,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Daily => "daily",
            Kind::AfterArrival => "after_arrival",
            Kind::LeftOn => "left_on",
        }
    }
}

/// A habit found.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub kind: Kind,
    pub cmd: Cmd,
    /// Its usual time, seconds since midnight: when the command is sent, or
    /// when the light is usually off by.
    pub at: Option<u32>,
    /// Weekdays only (a daily habit).
    pub weekdays: bool,
    pub person: Option<String>,
    pub after_dark: bool,
    /// How often it was so, of how many days, arrivals or evenings.
    pub seen: u32,
    pub of: u32,
    /// A light left on: when it is looked at, seconds since midnight.
    pub check_at: Option<u32>,
}

impl Found {
    /// What stays the same from one night to the next: what "never for this
    /// one" is kept by.
    pub fn key(&self) -> String {
        let c = &self.cmd;
        match self.kind {
            Kind::Daily => format!("daily|{}|{}|{}|{}", c.device, c.part, c.capability, c.command),
            Kind::AfterArrival => format!(
                "after_arrival|{}|{}|{}|{}|{}|{}",
                self.person.as_deref().unwrap_or(""),
                c.device,
                c.part,
                c.capability,
                c.command,
                if self.after_dark { "dark" } else { "any" }
            ),
            Kind::LeftOn => format!("left_on|{}|{}", c.device, c.part),
        }
    }
    /// How sure: the share it was so, then how often.
    fn sure(&self) -> (u64, u32) {
        (
            ((self.seen as f64 / self.of.max(1) as f64) * 1000.0) as u64,
            self.seen,
        )
    }
}

/// Whether a command may be suggested: no lock or alarm, no protected part.
pub fn may_suggest(cmd: &Cmd, protected: &BTreeSet<(String, String)>) -> bool {
    !NEVER.contains(&cmd.capability.as_str()) && !protected.contains(&(cmd.device.clone(), cmd.part.clone()))
}

/// Every habit in the history, the surest first.
pub fn find(i: &Input<'_>) -> Vec<Found> {
    let today = i.tz.local_day(i.now);
    let first = i
        .entries
        .first()
        .map_or(today, |(t, _)| i.tz.local_day(*t))
        .max(today - DAYS);
    // Whole days only: from the first day with history until yesterday.
    let days: Vec<i64> = (first..today).collect();
    let mut out = Vec::new();
    out.extend(daily(i, &days));
    out.extend(after_arrival(i));
    let lights = left_on(i, &days);
    // A light's own watch says more than "turned off at about 23:00".
    out.retain(|f| {
        !(f.kind == Kind::Daily
            && f.cmd.command == "turn_off"
            && lights
                .iter()
                .any(|l| l.cmd.device == f.cmd.device && l.cmd.part == f.cmd.part))
    });
    out.extend(lights);
    out.sort_by(|a, b| b.sure().cmp(&a.sure()).then(a.key().cmp(&b.key())));
    out
}

/// Milliseconds since local midnight.
fn ms_of_day(tz: &TimeZone, t: i64) -> i64 {
    tz.civil(t).seconds_of_day() as i64 * 1000
}

fn is_weekday(day: i64) -> bool {
    (1..=5).contains(&weekday(day))
}

/// Rounds milliseconds since midnight to 5 minutes, as seconds.
fn round5(ms: i64, up: bool) -> u32 {
    let five = 5 * MINUTE;
    let r = if up {
        (ms + five - 1) / five
    } else {
        (ms + five / 2) / five
    };
    ((r * five / 1000) % 86_400) as u32
}

fn daily(i: &Input<'_>, days: &[i64]) -> Vec<Found> {
    // Per command, the moments a person sent it, within the days looked at.
    let mut times: BTreeMap<&Cmd, Vec<(i64, i64)>> = BTreeMap::new();
    for (t, s) in i.entries {
        let Seen::Command { cmd, .. } = s else { continue };
        let day = i.tz.local_day(*t);
        if !days.contains(&day) || !may_suggest(cmd, i.protected) {
            continue;
        }
        if !times.contains_key(cmd) && times.len() >= MAX_COMMANDS {
            continue;
        }
        let list = times.entry(cmd).or_default();
        if list.len() < MAX_TIMES {
            list.push((day, ms_of_day(i.tz, *t)));
        }
    }
    let mut out = Vec::new();
    for (cmd, list) in times {
        // The hour around one of its times that holds the most days.
        // Each day once, with its first time in that hour.
        let mut inside: Vec<(i64, i64)> = Vec::new();
        for &(_, x) in &list {
            let mut here: Vec<(i64, i64)> = list
                .iter()
                .copied()
                .filter(|(_, y)| *y >= x && *y <= x + 2 * AROUND)
                .collect();
            here.sort();
            here.dedup_by_key(|(d, _)| *d);
            if here.len() > inside.len() {
                inside = here;
            }
        }
        let n = inside.len();
        if n == 0 {
            continue;
        }
        // Weekdays only when every one of them was a weekday.
        let only_weekdays = n > 0 && inside.iter().all(|(d, _)| is_weekday(*d));
        let eligible = if only_weekdays {
            days.iter().filter(|d| is_weekday(**d)).count()
        } else {
            days.len()
        };
        if (n as u32) < MIN_DAYS || (n as f64) < SHARE * eligible as f64 {
            continue;
        }
        let mut ts: Vec<i64> = inside.iter().map(|(_, x)| *x).collect();
        ts.sort();
        let median = ts[ts.len() / 2];
        out.push(Found {
            kind: Kind::Daily,
            cmd: cmd.clone(),
            at: Some(round5(median, false)),
            weekdays: only_weekdays,
            person: None,
            after_dark: false,
            seen: n as u32,
            of: eligible as u32,
            check_at: None,
        });
    }
    out
}

fn after_arrival(i: &Input<'_>) -> Vec<Found> {
    let since = i.now - DAYS * DAY;
    let arrivals: Vec<(i64, &str)> = i
        .entries
        .iter()
        .filter_map(|(t, s)| match s {
            Seen::Arrival { person } if *t >= since => Some((*t, person.as_str())),
            _ => None,
        })
        .take(MAX_ARRIVALS)
        .collect();
    let dark = |t: i64| {
        i.location
            .map(|(lat, lon)| !homesm_rules::sun_state(t, lat, lon).0)
    };
    // Per person: arrivals in the dark and in daylight; per command after
    // them, how often it followed each.
    #[derive(Default)]
    struct Count {
        dark: u32,
        light: u32,
    }
    let mut came: BTreeMap<&str, Count> = BTreeMap::new();
    let mut followed: BTreeMap<(&str, &Cmd), Count> = BTreeMap::new();
    for (ta, who) in &arrivals {
        let is_dark = dark(*ta).unwrap_or(false);
        let c = came.entry(who).or_default();
        if is_dark {
            c.dark += 1;
        } else {
            c.light += 1;
        }
        let mut after: BTreeSet<&Cmd> = BTreeSet::new();
        for (t, s) in i.entries {
            if *t <= *ta || *t > ta + AFTER_ARRIVAL {
                continue;
            }
            if let Seen::Command { cmd, person } = s
                && person == who
                && may_suggest(cmd, i.protected)
            {
                after.insert(cmd);
            }
        }
        for cmd in after {
            if !followed.contains_key(&(*who, cmd)) && followed.len() >= MAX_COMMANDS {
                continue;
            }
            let f = followed.entry((who, cmd)).or_default();
            if is_dark {
                f.dark += 1;
            } else {
                f.light += 1;
            }
        }
    }
    let mut out = Vec::new();
    for ((who, cmd), f) in followed {
        let Some(c) = came.get(who) else { continue };
        let (all, done) = (c.dark + c.light, f.dark + f.light);
        let found = |after_dark: bool, seen: u32, of: u32| Found {
            kind: Kind::AfterArrival,
            cmd: cmd.clone(),
            at: None,
            weekdays: false,
            person: Some(who.to_owned()),
            after_dark,
            seen,
            of,
            check_at: None,
        };
        if all >= MIN_ARRIVALS && done as f64 >= SHARE * all as f64 {
            out.push(found(false, done, all));
        } else if i.location.is_some()
            && c.dark >= MIN_ARRIVALS
            && f.dark as f64 >= SHARE * c.dark as f64
            && f.light as f64 <= LIGHT_SHARE * c.light as f64
        {
            out.push(found(true, f.dark, c.dark));
        }
    }
    out
}

fn left_on(i: &Input<'_>, days: &[i64]) -> Vec<Found> {
    let mut changes: BTreeMap<(&str, &str), Vec<(i64, bool)>> = BTreeMap::new();
    for (t, s) in i.entries {
        let Seen::Light { device, part, on } = s else {
            continue;
        };
        let key = (device.as_str(), part.as_str());
        if !i.lights.contains(&(device.clone(), part.clone())) {
            continue;
        }
        if !changes.contains_key(&key) && changes.len() >= MAX_LIGHTS {
            continue;
        }
        changes.entry(key).or_default().push((*t, *on));
    }
    let mut out = Vec::new();
    for ((device, part), list) in changes {
        // Per evening it was on: by when it was off for the night, from the
        // evening's start (18:00); none when it stayed on until 04:00.
        let mut offs: Vec<Option<i64>> = Vec::new();
        for &d in days {
            let from = i.tz.at_day_time(d, 0) + EVENING_FROM;
            let until = i.tz.at_day_time(d, 0) + EVENING_UNTIL;
            let mut on = list
                .iter()
                .rev()
                .find(|(t, _)| *t < from)
                .is_some_and(|(_, o)| *o);
            let mut was_on = on;
            let mut last_off = None;
            for (t, o) in list.iter().filter(|(t, _)| *t >= from && *t < until) {
                if *o {
                    was_on = true;
                } else if on {
                    last_off = Some(*t - from);
                }
                on = *o;
            }
            if was_on {
                offs.push(if on { None } else { last_off.or(Some(0)) });
            }
        }
        let n = offs.len();
        if (n as u32) < MIN_DAYS {
            continue;
        }
        let mut known: Vec<i64> = offs.iter().flatten().copied().collect();
        known.sort();
        // The time by which it was off on at least OFF_SHARE of the evenings.
        let need = (OFF_SHARE * n as f64).ceil() as usize;
        let Some(&by) = known.get(need.saturating_sub(1)) else {
            continue;
        };
        let check = by + CHECK_AFTER;
        if EVENING_FROM + check >= EVENING_UNTIL {
            continue;
        }
        let seen = known.iter().filter(|x| **x <= by).count();
        out.push(Found {
            kind: Kind::LeftOn,
            cmd: Cmd {
                device: device.to_owned(),
                part: part.to_owned(),
                capability: "onoff".into(),
                command: "turn_off".into(),
            },
            at: Some(round5(EVENING_FROM + by, true)),
            weekdays: false,
            person: None,
            after_dark: false,
            seen: seen as u32,
            of: n as u32,
            check_at: Some(round5(EVENING_FROM + check, true)),
        });
    }
    out
}
