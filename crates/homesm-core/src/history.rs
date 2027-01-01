//! History: readings of numeric values, changes of state values, and the
//! activity log, collected in memory and written to the week's file every
//! [`FLUSH_EVERY`], early when the buffer fills ([`EARLY_WRITE`]);
//! summaries per 5 minutes and per hour worked out from readings as they
//! pass, a total's by the rules that keep it true (architecture.md,
//! "Totals"), and the hours on of parts with no meter (architecture.md,
//! "Memory" and "Storage").

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::db::{
    ACTIVITY_BUCKET, Dbs, FIVE_BUCKET, HOUR_BUCKET, SAMPLE_BUCKET, buckets, buckets_within, open_week_read,
    week_buckets,
};

pub(crate) mod ahead;
pub(crate) mod past;
pub(crate) mod thin;

/// How often what is collected is written (architecture.md, "Storage").
pub const FLUSH_EVERY: i64 = 2 * MINUTE;
/// Unwritten readings, state changes and activity entries kept in memory
/// at most, beside a batch being written (architecture.md, "Limits"): one
/// more is dropped and counted.
pub const MAX_PENDING: usize = 10_000;
/// At this many unwritten readings, state changes and activity entries
/// together, three quarters of [`MAX_PENDING`], the core is told to write
/// at once ([`History::early_write`]).
pub const EARLY_WRITE: usize = MAX_PENDING / 4 * 3;
/// Summaries that ended, and hours of time on, waiting to be written:
/// each kept at most this many while writes fail or one stalls
/// (architecture.md, "Limits"). Past it the oldest go, the 5-minute
/// summaries before the hourly ones, each counted.
pub const MAX_FINISHED: usize = 10_000;
/// A reading equal to the last stored one is stored again after this long.
pub const REPEAT_MS: i64 = 5 * MINUTE;
/// Activity entries kept in memory for fast reading of the newest page.
const RECENT: usize = 500;
/// Points in one series.
pub const MAX_POINTS: usize = 10_000;
const FIVE_MIN: i64 = 5 * MINUTE;
/// On and off values whose time on is counted at once (architecture.md,
/// "Limits"); one more is not counted.
pub const MAX_ON_TIMES: usize = 2_000;
/// A step longer than this between two moments of a value's time on is a
/// clock that jumped: it is not counted.
const MAX_ON_STEP: i64 = DAY;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatKind {
    Measurement,
    /// A total, judged by its rule ([`TotalRule`]).
    Total(TotalRule),
    /// A net register (`statistics: net`): one that rises with what goes in
    /// and falls with what comes out. Its rows keep the signed change of
    /// each period, judged by the rules of totals but the drop rules.
    Net(TotalRule),
}

/// The flags of a statistics row, each named by a word in the API
/// (architecture.md, "Inside `stats.db`").
pub mod flag {
    /// A small drop was ignored.
    pub const NOISE: u32 = 1;
    /// A drop that lasted 24 h moved the base to the new reading.
    pub const REBASED: u32 = 2;
    /// The meter started again; the new reading counted.
    pub const RESET: u32 = 4;
    /// A drop that is neither noise nor a reset: nothing counted, the new
    /// reading became the base; or a meter back at its level from before a
    /// reset, its climb back not counted.
    pub const SUSPECT: u32 = 8;
    /// A step faster than the part's limit was dropped.
    pub const TOO_FAST: u32 = 16;
    /// A reading older than the running period was dropped.
    pub const OLDER: u32 = 32;
    /// The period holds a share of a gap's energy.
    pub const SPREAD: u32 = 64;
    /// The period holds the energy of a gap longer than 7 days.
    pub const GAP: u32 = 128;
    /// A power-only part was silent for more than an hour; nothing was
    /// counted for that time.
    pub const NO_POWER: u32 = 256;
    /// The core started in this period and went on from the stored row.
    pub const RESTARTED: u32 = 512;
    /// A meter was replaced in this hour (`GET /energy` only: the old part
    /// counts the hours before it, the new one from it).
    pub const REPLACED: u32 = 1024;
    /// The hour was brought in from a file, from before the core counted
    /// the part (`POST /energy/import`, energy/import.rs).
    pub const BROUGHT_IN: u32 = 2048;
    /// A person corrected the hour (`POST /energy/fixes`, energy/fixes.rs):
    /// marked it wrong, zeroed it, or spread its energy; the fix keeps the
    /// hour as it was. The history never writes over such a row
    /// ([`super::WRITE_HOUR`]).
    pub const CORRECTED: u32 = 4096;
}

/// Each flag with its word, lowest bit first.
pub const FLAG_WORDS: [(u32, &str); 13] = [
    (flag::NOISE, "noise"),
    (flag::REBASED, "rebased"),
    (flag::RESET, "reset"),
    (flag::SUSPECT, "suspect"),
    (flag::TOO_FAST, "too_fast"),
    (flag::OLDER, "older"),
    (flag::SPREAD, "spread"),
    (flag::GAP, "gap"),
    (flag::NO_POWER, "no_power"),
    (flag::RESTARTED, "restarted"),
    (flag::REPLACED, "replaced"),
    (flag::BROUGHT_IN, "brought_in"),
    (flag::CORRECTED, "corrected"),
];

/// The words of a row's flags, lowest bit first; none for none.
pub fn flag_words(flags: u32) -> Vec<&'static str> {
    FLAG_WORDS
        .iter()
        .filter(|(b, _)| flags & b != 0)
        .map(|(_, w)| *w)
        .collect()
}

/// A gap in a total's readings is spread over at most this long; the
/// energy of a longer one goes to the period after it.
pub const MAX_SPREAD: i64 = 7 * DAY;
/// A small drop of a total still there this long after moves its base.
pub const LASTING_DROP: i64 = DAY;
/// A step of a total is timed from the first reading of its base, but from
/// no earlier than this before the reading before it: a meter whose reading
/// moves in steps shows a step at once that took the time since its last
/// one, and a meter that stood still for hours is not taken to have moved
/// slowly when it jumps. A step held as too fast is decided after this
/// long of readings that go on from it.
pub const STEP_SLACK: i64 = 2 * MINUTE;

/// How long before the core is told that a device or its module is back
/// the reading it came back with may be stamped: a module stamps what it
/// hears, sends it, then says the device is online.
pub const BACK_SLACK: i64 = MINUTE;

/// How the readings of a total are judged (architecture.md, "Totals").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TotalRule {
    /// A drop of at most this, or of 1 % of the high-water mark when that
    /// is more, is noise.
    pub floor: f64,
    /// The most it may count in an hour, a mean power or flow; none: no
    /// limit.
    pub per_hour: Option<f64>,
}

impl TotalRule {
    /// The rule of a total in `unit` (its stored unit), of a smart plug's
    /// part (`plug`) or of a grid or home part (`mains`: 43 kW, the limit
    /// with no main fuse; [`TotalRule::on_the_mains`] takes the fuse's).
    pub fn of(unit: Option<&str>, plug: bool, mains: bool) -> TotalRule {
        match unit {
            Some("watt_hour") => TotalRule {
                floor: 100.0,
                per_hour: Some(if mains {
                    43_000.0
                } else if plug {
                    4_000.0
                } else {
                    1_000_000.0
                }),
            },
            // 200 L/min.
            Some("litre") => TotalRule {
                floor: 10.0,
                per_hour: Some(12_000.0),
            },
            Some("cubic_metre") => TotalRule {
                floor: 0.01,
                per_hour: Some(12.0),
            },
            _ => TotalRule {
                floor: 0.0,
                per_hour: None,
            },
        }
    }

    /// The rule of a grid or home part's energy total with its main fuse's
    /// limit (energy/phases.rs, [`crate::energy::phases::mains_limit`]), in
    /// W (only grid and home parts, whose totals are energy, have one); a
    /// rule with no limit, and `None`, as it is.
    pub fn on_the_mains(self, limit: Option<f64>) -> TotalRule {
        match (limit, self.per_hour) {
            (Some(l), Some(_)) => TotalRule {
                per_hour: Some(l),
                ..self
            },
            _ => self,
        }
    }

    /// Whether a step of `step` in `ms` is faster than the limit.
    pub(crate) fn too_fast(&self, step: f64, ms: i64) -> bool {
        self.per_hour
            .is_some_and(|l| step > l * ms.max(0) as f64 / HOUR as f64)
    }
}

#[derive(Debug, Clone)]
pub struct ActivityRow {
    pub id: i64,
    pub t: i64,
    pub what: String,
    pub device: Option<String>,
    pub part: Option<String>,
    pub capability: Option<String>,
    pub value: Option<String>,
    pub data: Option<String>,
    pub outcome: Option<String>,
    pub cause_by: Option<String>,
    pub cause_id: Option<String>,
    pub parent: Option<String>,
    pub text: Option<String>,
    /// The home it happened in; none in a week written before homes: the
    /// first home's.
    pub home: Option<String>,
}

impl ActivityRow {
    /// Whether it happened in `home`.
    pub fn in_home(&self, home: &str) -> bool {
        self.home.as_deref().unwrap_or(crate::model::FIRST_HOME) == home
    }
    /// Whether it is a command `home` sent to a device of another home (a
    /// flat's to what the common areas share): its data's `asked_in`.
    pub fn asked_in(&self, home: &str) -> bool {
        self.what == "command"
            && self.data.as_deref().is_some_and(|d| {
                d.contains("\"asked_in\"")
                    && serde_json::from_str::<Json>(d)
                        .ok()
                        .is_some_and(|j| j.get("asked_in").and_then(Json::as_str) == Some(home))
            })
    }
    /// Whether it is of a home whose history is deleted, with these devices
    /// of it ([`History::forget_home`]): it happened there, is of one of
    /// them, or is a command the home sent to another home's device.
    fn of_home(&self, home: &str, devices: &[String]) -> bool {
        self.in_home(home) || self.device.as_ref().is_some_and(|d| devices.contains(d)) || self.asked_in(home)
    }
    /// Whether it is one of a person's presence entries
    /// ([`History::forget_person`]).
    fn presence_of(&self, person: &str) -> bool {
        self.what == "person"
            && self.data.as_deref().is_some_and(|d| {
                let d: Json = serde_json::from_str(d).unwrap_or(Json::Null);
                match d.get("person").and_then(Json::as_str) {
                    Some(p) => p == person,
                    None => {
                        self.cause_id.as_deref() == Some(person)
                            && (d.get("home").is_some() || d.get("asleep").is_some())
                    }
                }
            })
    }
    /// The home it belongs to now: an entry of a device that is still here
    /// is its device's home's (a device moved to another home takes its
    /// history along); any other the home it happened in.
    pub fn home_now<'a>(&'a self, device_home: impl Fn(&str) -> Option<&'a str>) -> &'a str {
        self.device
            .as_deref()
            .and_then(device_home)
            .or(self.home.as_deref())
            .unwrap_or(crate::model::FIRST_HOME)
    }

    /// The entry as `home` sees it: a command another home of the building
    /// sent is caused by "the building", never by a person or rule of that
    /// home.
    pub fn as_seen_in(&self, home: &str) -> ActivityRow {
        let mut e = self.clone();
        let from = self
            .data
            .as_deref()
            .filter(|d| d.contains("\"asked_in\""))
            .and_then(|d| serde_json::from_str::<Json>(d).ok())
            .and_then(|d| d.get("asked_in").and_then(Json::as_str).map(str::to_owned));
        if self.what == "command" && from.is_some_and(|h| h != home) {
            e.cause_by = Some("building".into());
            e.cause_id = None;
            e.parent = None;
        }
        e
    }

    /// [`ActivityRow::json`] as `home` sees it ([`ActivityRow::as_seen_in`]).
    pub fn json_for(&self, home: &str) -> Json {
        self.as_seen_in(home).json()
    }

    pub fn json(&self) -> Json {
        let mut v =
            json!({ "id": format!("a_{}", self.id), "at": format_rfc3339(self.t), "what": self.what });
        let set = |v: &mut Json, k: &str, x: &Option<String>| {
            if let Some(x) = x {
                v[k] = json!(x);
            }
        };
        set(&mut v, "device", &self.device);
        set(&mut v, "part", &self.part);
        set(&mut v, "capability", &self.capability);
        set(&mut v, "value", &self.value);
        set(&mut v, "outcome", &self.outcome);
        set(&mut v, "text", &self.text);
        if let Some(d) = &self.data {
            v["data"] = serde_json::from_str(d).unwrap_or(Json::Null);
        }
        if let Some(by) = &self.cause_by {
            let mut c = json!({ "by": by });
            if let Some(id) = &self.cause_id {
                c["id"] = json!(id);
            }
            // A run's id as a cause names it is the run itself: the link
            // to its story finds it (`homesm_rules::run_of_cause`).
            if let Some(p) = &self.parent {
                c["parent"] = json!(homesm_rules::run_of_cause(p));
            }
            v["cause"] = c;
        }
        v
    }
}

/// One period's summary of a value as it is worked out, and for a total
/// the run of its readings, carried from period to period.
#[derive(Debug, Clone, Copy)]
struct Acc {
    start: i64,
    /// Readings in the period.
    n: u32,
    /// A measurement's readings added up; a total's amount counted in the
    /// period.
    sum: f64,
    min: f64,
    max: f64,
    /// The last reading taken.
    last: f64,
    flags: u32,
    /// The period of a stored row this accumulator stands for after a
    /// restart, which it never writes.
    held: bool,
    /// For a total: the high-water mark, against which the next reading
    /// is judged.
    base: f64,
    /// When the base's level was first read (a reading of the same level
    /// after it does not move it).
    at: i64,
    /// When the last reading came, an older one aside.
    seen: i64,
    /// Whether `seen` is the end of the stored period the reading before
    /// was in, not its time: after a restart.
    seen_by_end: bool,
    /// Since when the readings stay a little below the base (noise).
    low_since: Option<i64>,
    /// A step faster than the limit, held until the readings after it
    /// tell whether it counts.
    step: Option<HeldStep>,
    /// The level before a reset, while the meter may still come back to it.
    before: Option<BeforeReset>,
    /// Until when the silence since the last reading has a known cause: the
    /// core was not running in it (an accumulator seeded at start: until the
    /// core's start), the device or its module was away (until the moment it
    /// is back, [`History::unreachable`], [`History::back`]; `i64::MAX` while
    /// it is away), or its value could not be had (until that moment,
    /// [`History::unavailable`]). Only such a gap's hours are marked `spread`
    /// or `gap`. A reading stamped at or after that moment ends the cause; one
    /// stamped before leaves it for the silence after it.
    cause: Option<i64>,
    /// The time of the newest reading taken while its device or module was
    /// away: the one it may have come back with ([`History::back`]).
    heard: Option<i64>,
    /// More time than its rows show that the next step may have taken: a
    /// clock that ran ahead gave the readings before it later times.
    more: i64,
}

/// A total's level before a reset, kept for a day while its base stays at
/// or below 10 % of it: a reading back at that level shows the meter never
/// started again (a read error, a reboot that showed 0).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct BeforeReset {
    /// The high-water mark before the reset, and when it was first read.
    high: f64,
    at: i64,
    /// When the reset was read.
    reset_at: i64,
    /// What was counted since the reset.
    counted: f64,
}

/// A total's step faster than the part's limit, not taken yet.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct HeldStep {
    /// When it was read, and the reading.
    t: i64,
    x: f64,
    /// The longest it may have taken: from [`STEP_SLACK`] before the
    /// reading before it.
    longest: i64,
}

/// What a total's run was at the end of a stored 5-minute row that holds
/// readings, beyond what the row holds: kept with the row (`stat_run`), so
/// that a total goes on after a restart as it would have had the core not
/// stopped (architecture.md, "Totals").
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    #[serde(skip)]
    value_id: i64,
    /// The start of the 5-minute row it goes with.
    #[serde(skip)]
    start: i64,
    /// When the last reading came, and when the base's level was first
    /// read.
    seen: i64,
    at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    low_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step: Option<HeldStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<BeforeReset>,
}

impl Run {
    /// A 5-minute accumulator's run, when the time of its last reading is
    /// known.
    fn of(value_id: i64, a: &Acc) -> Option<Run> {
        (!a.seen_by_end).then_some(Run {
            value_id,
            start: a.start,
            seen: a.seen,
            at: a.at,
            low_since: a.low_since,
            step: a.step,
            before: a.before,
        })
    }

    /// Its total's value, for a test.
    #[cfg(test)]
    pub(crate) fn value_id(&self) -> i64 {
        self.value_id
    }
}

/// The newest stored rows of totals and their runs, read at start
/// ([`read_seeds`]) for [`History::seed`].
#[derive(Debug, Default)]
pub struct Seeds {
    /// `(hourly, row)`.
    pub rows: Vec<(bool, StatRow)>,
    pub runs: Vec<Run>,
    /// The core's start, when they were read: a silence after the stored
    /// rows has a cause until then.
    pub started: i64,
}

impl From<Vec<(bool, StatRow)>> for Seeds {
    fn from(rows: Vec<(bool, StatRow)>) -> Seeds {
        Seeds {
            rows,
            runs: Vec::new(),
            started: homesm_base::time::now_ms(),
        }
    }
}

impl Acc {
    /// A new period, from its first reading.
    fn fresh(start: i64, t: i64, x: f64) -> Acc {
        Acc {
            start,
            n: 0,
            sum: 0.0,
            min: x,
            max: x,
            last: x,
            flags: 0,
            held: false,
            base: x,
            at: t,
            seen: t,
            seen_by_end: false,
            low_since: None,
            step: None,
            before: None,
            cause: None,
            heard: None,
            more: 0,
        }
    }

    /// Whether it has anything to write: readings, a flag, or energy counted
    /// in it (a total's hour rebuilt after a power cut from 5-minute rows
    /// that are only a gap's share).
    fn worth(&self) -> bool {
        !self.held && (self.n > 0 || self.flags != 0 || self.sum != 0.0)
    }

    /// A total's accumulator of periods of `len` after a restart, from its
    /// seed: the row goes on when it is the period of the reading
    /// (`start`); it stands as the period before it otherwise, written
    /// again only when it takes a share of a gap (or when it is not stored
    /// as it is); an hourly row standing for the 5 minutes of its hour
    /// gives them its level. None for a row of a later period than the
    /// reading's, or without a level (`last`). With its run stored, the
    /// accumulator goes on with it: from the time of the last reading, the
    /// level from before a reset, a step held and a drop still low.
    fn seeded(seed: &Seed, start: i64, len: i64) -> Option<Acc> {
        let row = &seed.row;
        let last = row.last?;
        if row.start > start {
            return None;
        }
        let base = row.high.unwrap_or(last);
        let mut a = Acc {
            start: row.start,
            n: 0,
            sum: 0.0,
            min: last,
            max: last,
            last,
            flags: 0,
            held: true,
            base,
            // When within the stored period is not known: from its start.
            at: row.start,
            seen: row.start,
            seen_by_end: false,
            low_since: None,
            step: None,
            before: None,
            // The core was not running between the reading before and the
            // next, nor before its start, or the device or its module was
            // away after it.
            cause: Some(seed.cause),
            heard: None,
            more: seed.more,
        };
        if let Some(r) = seed.run {
            a.at = r.at;
            a.seen = r.seen;
            a.low_since = r.low_since;
            a.step = r.step;
            a.before = r.before;
        }
        let stored = |a: &mut Acc| {
            a.n = row.n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            a.sum = row.sum.unwrap_or(0.0);
            a.flags = row.flags;
        };
        if row.start == start && seed.len == len {
            a.held = false;
            stored(&mut a);
            a.flags |= flag::RESTARTED;
        } else if row.start + seed.len <= start {
            if seed.run.is_none() {
                // The reading before was at the latest at the end of the
                // newest stored period; a gap's spread starts there.
                a.at = seed.seen;
                a.seen = seed.seen;
                a.seen_by_end = true;
            }
            if seed.len == len {
                stored(&mut a);
                a.held = !seed.write;
            }
        } else {
            a.start = start;
            a.held = false;
        }
        Some(a)
    }
}

/// A total's stored row an accumulator goes on from after a restart
/// ([`History::seed`]).
#[derive(Debug, Clone, Copy)]
struct Seed {
    row: StatRow,
    /// The length of the row's period: an hourly row stands for the 5
    /// minutes when none of its hour are stored.
    len: i64,
    /// The latest the reading before the stop can have been: the end of
    /// the newest stored 5 minutes, or of the hour without them.
    seen: i64,
    /// Whether the row is not stored as it is (an hour rebuilt from its
    /// 5-minute rows), so its period is written when it ends.
    write: bool,
    /// The run at the end of the newest stored 5 minutes, when it is
    /// stored with them.
    run: Option<Run>,
    /// Until when the silence after the stored rows has a cause: the core's
    /// start, or later while the device or its module is away ([`Acc`]'s
    /// `cause`).
    cause: i64,
    /// [`Acc`]'s `more`.
    more: i64,
}

/// What one reading of a total counts by the rules, judged against the run
/// so far, and the run it leaves.
#[derive(Debug, Clone, Copy)]
struct Verdict {
    counted: f64,
    flags: u32,
    /// Whether the reading is taken as the last one (a step held as too
    /// fast is not).
    taken: bool,
    base: f64,
    at: i64,
    low_since: Option<i64>,
    step: Option<HeldStep>,
    before: Option<BeforeReset>,
    /// Whether the reading fell to at or below 10 % of the base.
    reset: bool,
}

/// The rules for totals (architecture.md, "Totals"), applied to one new
/// reading `x` at `t` against the run in `a`: those of [`judge_run`], and a
/// meter back at its level from before a reset, which never started again.
fn judge(a: &Acc, rule: &TotalRule, t: i64, x: f64) -> Verdict {
    let before = a
        .before
        .filter(|b| t - b.reset_at <= LASTING_DROP && a.base <= 0.1 * b.high);
    if let Some(b) = before
        && x >= b.high - (0.01 * b.high).max(rule.floor)
    {
        // Back at the level from before the reset, within its noise: the
        // reset was a false reading. On from that level, its climb back not
        // counted, and less what was counted since the reset.
        let back = Acc {
            base: b.high,
            at: b.at,
            low_since: None,
            step: None,
            before: None,
            ..*a
        };
        let mut v = judge_run(&back, rule, t, x);
        v.counted = (v.counted - b.counted).max(0.0);
        v.flags |= flag::SUSPECT;
        return v;
    }
    let mut v = judge_run(a, rule, t, x);
    let before = match before {
        Some(b) => Some(BeforeReset {
            counted: b.counted + v.counted,
            ..b
        }),
        None if v.reset && a.base > 0.0 => Some(BeforeReset {
            high: a.base,
            at: a.at,
            reset_at: t,
            counted: v.counted,
        }),
        None => None,
    };
    v.before = before.filter(|b| v.base <= 0.1 * b.high);
    v
}

/// The rules for totals but the drop rules, applied to a net register's
/// reading `x` at `t` against the run in `a`: its signed step from the base
/// counts; a step faster than the part's limit, either way, counts nothing
/// and is flagged, and the level it moved to is the base.
fn judge_net(a: &Acc, rule: &TotalRule, t: i64, x: f64) -> Verdict {
    let step = x - a.base;
    let mut v = Verdict {
        counted: 0.0,
        flags: 0,
        taken: true,
        base: x,
        at: if step == 0.0 { a.at } else { t },
        low_since: None,
        step: None,
        before: None,
        reset: false,
    };
    if rule.too_fast(step.abs(), (t - a.at).min(t - a.seen + STEP_SLACK) + a.more) {
        v.flags |= flag::TOO_FAST;
    } else {
        v.counted = step;
    }
    v
}

/// The rules for totals but a meter back from a reset, applied to one new
/// reading `x` at `t` against the run in `a`.
fn judge_run(a: &Acc, rule: &TotalRule, t: i64, x: f64) -> Verdict {
    let mut v = Verdict {
        counted: 0.0,
        flags: 0,
        taken: true,
        base: a.base,
        at: a.at,
        low_since: a.low_since,
        step: None,
        before: None,
        reset: false,
    };
    // A step's time: since `from` (the first reading of the level it
    // starts from), and from no earlier than STEP_SLACK before the reading
    // before it.
    let time = |from: i64| (t - from).min(t - a.seen + STEP_SLACK) + a.more;
    if let Some(h) = a.step
        && x >= h.x
        && !rule.too_fast(x - h.x, time(h.t))
    {
        // On from a step held as too fast: the step is judged again over
        // the time since its base was first read, as long as it may have
        // taken. A meter whose reading moves in steps shows its first step
        // after the first reading too soon; it fits once that time allows.
        if !rule.too_fast(h.x - a.base, (t - a.at).min(h.longest)) {
            v.counted = x - a.base;
        } else if t - h.t >= STEP_SLACK {
            // Still too fast with STEP_SLACK of readings on from it: the
            // meter's level moved (another scale, a new meter). Nothing of
            // the jump counts; what came after it does.
            v.counted = x - h.x;
            v.flags |= flag::TOO_FAST;
        } else {
            v.taken = false;
            v.step = Some(h);
            return v;
        }
        v.base = x;
        v.at = if x > h.x { t } else { h.t };
        v.low_since = None;
        return v;
    }
    // A held step this reading does not go on from was a spike: dropped.
    if a.step.is_some() {
        v.flags |= flag::TOO_FAST;
    }
    if x >= a.base {
        let step = x - a.base;
        if !rule.too_fast(step, time(a.at)) {
            v.counted = step;
            if x > a.base {
                v.base = x;
                v.at = t;
            }
            v.low_since = None;
        } else {
            v.taken = false;
            v.step = Some(HeldStep {
                t,
                x,
                longest: t - a.seen + STEP_SLACK + a.more,
            });
        }
        return v;
    }
    // A drop: a reset, noise, or suspect.
    if x <= 0.1 * a.base {
        v.reset = true;
        if rule.too_fast(x.max(0.0), time(a.at)) {
            v.flags |= flag::TOO_FAST;
        } else {
            v.counted = x.max(0.0);
            v.flags |= flag::RESET;
        }
        v.base = x;
        v.at = t;
        v.low_since = None;
    } else if a.base - x <= (0.01 * a.base).max(rule.floor) {
        match a.low_since {
            Some(since) if t - since >= LASTING_DROP => {
                v.base = x;
                v.at = t;
                v.low_since = None;
                v.flags |= flag::REBASED;
            }
            // Still low: a new drop is flagged, the climb back is not.
            Some(_) => {
                if x < a.last {
                    v.flags |= flag::NOISE;
                }
            }
            None => {
                v.flags |= flag::NOISE;
                v.low_since = Some(t);
            }
        }
    } else {
        v.base = x;
        v.at = t;
        v.low_since = None;
        v.flags |= flag::SUSPECT;
    }
    v
}

/// The start of the period of `len` (5 minutes or an hour) a reading at
/// `t` is in. A total's reading is the meter's level at its moment, so what
/// it adds was counted before it: it closes the period that ends at its
/// moment, and one stamped exactly on a period's start is the newest of the
/// period before (a gas meter read at 18:00 gives the use up to 18:00, hour
/// 17:00's). A measurement's reading opens the period that starts at it.
fn period_of(kind: StatKind, t: i64, len: i64) -> i64 {
    let t = match kind {
        StatKind::Total(_) | StatKind::Net(_) => t - 1,
        StatKind::Measurement => t,
    };
    t - t.rem_euclid(len)
}

/// One reading into one accumulator of a value (5 minutes or an hour, of
/// `len`); periods that end, and the shares of a gap, go to `out`.
#[allow(clippy::too_many_arguments)]
fn feed(
    slot: &mut (StatKind, Acc),
    value_id: i64,
    is_hour: bool,
    len: i64,
    t: i64,
    x: f64,
    kind: StatKind,
    extra: u32,
    out: &mut Vec<(bool, StatRow)>,
    runs: &mut Vec<Run>,
) {
    slot.0 = kind;
    let a = &mut slot.1;
    let start = period_of(kind, t, len);
    if start < a.start {
        // Older than the running period: dropped, and never opens one.
        if !a.held {
            a.flags |= flag::OLDER;
        }
        return;
    }
    let (StatKind::Total(rule) | StatKind::Net(rule)) = kind else {
        if start > a.start {
            if a.worth() {
                out.push((is_hour, row(value_id, kind, a)));
            }
            *a = Acc::fresh(start, t, x);
        }
        a.n += 1;
        a.sum += x;
        a.min = a.min.min(x);
        a.max = a.max.max(x);
        a.last = x;
        return;
    };
    if t < a.seen {
        // Older than the reading before it: it tells nothing of what the
        // meter counted since, and is no drop. Dropped.
        if !a.held {
            a.flags |= flag::OLDER;
        }
        return;
    }
    let v = match kind {
        StatKind::Net(_) => judge_net(a, &rule, t, x),
        _ => judge(a, &rule, t, x),
    };
    let mut counted = v.counted;
    let mut flags = v.flags | extra;
    if start > a.start {
        // A gap: one or more whole hours passed with no reading. Its
        // energy is spread whatever the cause; its hours are marked only
        // when the silence had one (A7): a meter that stayed online and did
        // not change gets its even share with no flag.
        let (spread, gap) = if a.cause.is_some() {
            (flag::SPREAD, flag::GAP)
        } else {
            (0, 0)
        };
        // A whole hour with no reading lies between two readings when their
        // hours, as a total's reading is in the hour it closes, are two or
        // more apart. After a restart the reading before was at the latest
        // at the end of its stored period, which is in that period and
        // where the spread starts: the same time for the hourly and the
        // 5-minute rows, so they give the same hours.
        let hour_of = |t: i64| period_of(kind, t, HOUR);
        if v.counted != 0.0 && hour_of(t) - hour_of(a.seen) >= 2 * HOUR {
            let from = a.seen;
            let span = t - from;
            if span > MAX_SPREAD {
                flags |= gap;
            } else if span > 0 {
                // Spread evenly over the time between the readings: each
                // period its share, and the level that gives the meter at
                // its end, its `last`, from which a total goes on when its
                // row is the newest stored one (after a power cut).
                let share = |p: i64| v.counted * ((p + len).min(t) - p.max(from)) as f64 / span as f64;
                let level = |p: i64| x - v.counted * (t - (p + len).min(t)) as f64 / span as f64;
                // From the first period that holds time after the reading
                // before: one that ends at it holds none.
                let mut p = from - from.rem_euclid(len);
                while p < start {
                    if p == a.start {
                        // The period of the reading before takes its share,
                        // a stored row's written again with it.
                        if share(p) != 0.0 {
                            a.sum += share(p);
                            a.flags |= spread;
                            a.held = false;
                        }
                    } else {
                        out.push((
                            is_hour,
                            StatRow {
                                value_id,
                                start: p,
                                sum: Some(share(p)),
                                last: Some(level(p)),
                                n: Some(0),
                                flags: spread,
                                ..StatRow::default()
                            },
                        ));
                    }
                    p += len;
                }
                counted = share(start);
                if counted != 0.0 {
                    flags |= spread;
                }
            }
        }
        if a.worth() {
            out.push((is_hour, row(value_id, kind, a)));
            if !is_hour {
                runs.extend(Run::of(value_id, a));
            }
        }
        a.start = start;
        a.n = 0;
        a.sum = 0.0;
        a.flags = 0;
        a.held = false;
    }
    a.n += 1;
    a.seen = t;
    a.seen_by_end = false;
    a.more = 0;
    // A reading of a moment the cause still held (got by the module while
    // the core or its connection was away, or lost in a crash and sent
    // again) leaves it for the silence after it.
    if a.cause.is_some_and(|until| t >= until) {
        a.cause = None;
    }
    a.heard = (a.cause == Some(i64::MAX)).then_some(t);
    a.sum += counted;
    a.flags |= flags;
    a.base = v.base;
    a.at = v.at;
    a.low_since = v.low_since;
    a.step = v.step;
    a.before = v.before;
    if v.taken {
        a.last = x;
    }
}

/// The time on of a part that switches on and off, in the hour being
/// counted: its `onoff` value's hourly row is the hours on (`sum`) and the
/// mean level while on (`mean`) when the part has a level.
#[derive(Debug, Clone, Copy)]
struct OnTime {
    /// The start of the hour being counted.
    hour: i64,
    /// Counted up to here.
    at: i64,
    on: bool,
    /// The part's level now, in percent.
    level: Option<f64>,
    /// Whether the part has a level: one was reported.
    has_level: bool,
    /// Milliseconds on in the hour, not yet written.
    on_ms: i64,
    /// The level times the milliseconds on; while the level is not known
    /// it counts as 100 %.
    level_ms: f64,
}

impl OnTime {
    fn new(t: i64) -> OnTime {
        OnTime {
            hour: t - t.rem_euclid(HOUR),
            at: t,
            on: false,
            level: None,
            has_level: false,
            on_ms: 0,
            level_ms: 0.0,
        }
    }

    /// Counts up to `to`; each hour that ends on the way with time on goes
    /// to `out`.
    fn advance(&mut self, value_id: i64, to: i64, out: &mut Vec<StatRow>) {
        if to <= self.at {
            return;
        }
        if to - self.at > MAX_ON_STEP {
            out.extend(self.row(value_id));
            *self = OnTime {
                on: self.on,
                level: self.level,
                has_level: self.has_level,
                ..OnTime::new(to)
            };
            return;
        }
        while self.at < to {
            let end = (self.hour + HOUR).min(to);
            if self.on {
                let dt = end - self.at;
                self.on_ms += dt;
                self.level_ms += self.level.unwrap_or(100.0) * dt as f64;
            }
            self.at = end;
            if end == self.hour + HOUR {
                out.extend(self.row(value_id));
                self.hour = end;
                self.on_ms = 0;
                self.level_ms = 0.0;
            }
        }
    }

    /// The hour so far, when the part was on in it.
    fn row(&self, value_id: i64) -> Option<StatRow> {
        (self.on_ms > 0).then(|| StatRow {
            value_id,
            start: self.hour,
            mean: self.has_level.then(|| self.level_ms / self.on_ms as f64),
            sum: Some(self.on_ms as f64 / HOUR as f64),
            ..StatRow::default()
        })
    }
}

/// What a part's time on is told.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OnInput {
    /// Its `onoff` value: on, off, or not known.
    On(Option<bool>),
    /// Its `level`, in percent.
    Level(Option<f64>),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StatRow {
    pub value_id: i64,
    pub start: i64,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub sum: Option<f64>,
    pub last: Option<f64>,
    /// Readings in the period; none in a row written before it was kept.
    pub n: Option<i64>,
    /// Its flags ([`flag`]).
    pub flags: u32,
    /// A total's high-water mark, when above `last`.
    pub high: Option<f64>,
}

/// A batch taken for a write not done yet ([`History::hold`]): shared with
/// the write, never copied, and not written yet until the database thread
/// has written it or put back what it did not keep.
#[derive(Debug)]
struct Writing {
    batch: u64,
    /// When it was taken: a write still not done [`FLUSH_EVERY`] later
    /// stalls.
    taken: i64,
    pending: Arc<Pending>,
    /// What was forgotten since it was taken: the batch's rows of it are
    /// neither read, written nor put back.
    forgotten: Forgotten,
}

/// What a batch being written holds no more ([`History::forget_home`],
/// [`History::forget_person`], [`History::forget_on_times`]).
#[derive(Debug, Clone, Default)]
struct Forgotten {
    /// Values whose readings, state changes, summaries and time on go.
    values: HashSet<i64>,
    /// Values whose time on goes (their device is gone).
    on_time: HashSet<i64>,
    /// Homes, each with its devices, whose activity entries go.
    homes: Vec<(String, Vec<String>)>,
    /// People whose presence entries go.
    people: Vec<String>,
}

impl Forgotten {
    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.on_time.is_empty() && self.homes.is_empty() && self.people.is_empty()
    }

    fn value(&self, value_id: i64) -> bool {
        self.values.contains(&value_id)
    }

    fn on_time(&self, value_id: i64) -> bool {
        self.values.contains(&value_id) || self.on_time.contains(&value_id)
    }

    fn activity(&self, a: &ActivityRow) -> bool {
        self.homes.iter().any(|(home, devices)| a.of_home(home, devices))
            || self.people.iter().any(|p| a.presence_of(p))
    }

    /// `p` without what is forgotten.
    fn keep(&self, mut p: Pending) -> Pending {
        p.samples.retain(|s| !self.value(s.0));
        p.states.retain(|s| !self.value(s.0));
        p.activity.retain(|a| !self.activity(a));
        p.stats.retain(|(_, r)| !self.value(r.value_id));
        p.runs.retain(|r| !self.value(r.value_id));
        p.on_time.retain(|r| !self.on_time(r.value_id));
        p
    }
}

/// What a batch's write did ([`History::write`]), for [`History::done`].
#[derive(Debug, Default)]
pub struct Write {
    /// Why a write failed, and what it did not keep: the weeks from this
    /// Monday on (in days) with the summaries, or the summaries alone
    /// (none). Put back from the batch itself ([`Write::give_back`]).
    failed: Option<(String, Option<i64>)>,
    /// The batch of a failed write, given back itself, not a copy.
    batch: Option<Arc<Pending>>,
    /// The weeks whose file is at another format, each with why and the
    /// rows of it dropped.
    left: Vec<(String, String, usize)>,
}

impl Write {
    /// Keeps the batch written (`pending`) with a write that failed, to be
    /// put back itself, not a copy ([`History::done`]): the write's handle
    /// on it is the only one once the batch is not held. Answers it when
    /// the write succeeded, to be let go of outside the lock.
    pub fn give_back(&mut self, pending: Arc<Pending>) -> Option<Arc<Pending>> {
        if self.failed.is_some() {
            self.batch = Some(pending);
            None
        } else {
            Some(pending)
        }
    }
}

/// The Monday (in days since 1970) of the week a time is in: the week whose
/// file holds it.
fn week_of(t: i64) -> i64 {
    let day = t.div_euclid(homesm_base::time::DAY);
    let wd = (homesm_base::time::weekday(day) + 6) % 7;
    day - wd as i64
}

/// Keeps as many of `back` and `now` as `over` lets go of, the oldest first:
/// those of `back`, then those of `now`. Answers how many went.
fn drop_oldest<T>(back: &mut Vec<T>, now: &mut Vec<T>, over: &mut usize) -> usize {
    let n = (*over).min(back.len() + now.len());
    let of_back = n.min(back.len());
    back.drain(..of_back);
    now.drain(..n - of_back);
    *over -= n;
    n
}

/// Drops `over` of the summaries in `lists`, taken as one list in their
/// order: the oldest 5-minute ones first, with their runs in `runs`, then
/// the oldest of the others (hourly ones).
fn drop_summaries(lists: &mut [&mut Vec<(bool, StatRow)>], runs: &mut [&mut Vec<Run>], over: usize) {
    let mut left = over;
    let mut gone: HashSet<(i64, i64)> = HashSet::new();
    for list in lists.iter_mut() {
        list.retain(|(hour, r)| {
            if left > 0 && !*hour {
                left -= 1;
                gone.insert((r.value_id, r.start));
                false
            } else {
                true
            }
        });
    }
    for list in lists.iter_mut() {
        let n = left.min(list.len());
        list.drain(..n);
        left -= n;
    }
    for r in runs.iter_mut() {
        r.retain(|r| !gone.contains(&(r.value_id, r.start)));
    }
}

/// `back` before `now`, in one list: in the one whose room holds both, so
/// that putting a batch back takes no room for a third list; when neither
/// does, `back` grows by what `now` holds, no more.
fn put_before<T>(mut back: Vec<T>, mut now: Vec<T>) -> Vec<T> {
    let len = back.len() + now.len();
    if back.capacity() < len && now.capacity() >= len {
        now.splice(0..0, back);
        return now;
    }
    back.reserve_exact(now.len());
    back.append(&mut now);
    back
}

#[derive(Default)]
pub struct History {
    samples: Vec<(i64, i64, Option<f64>)>,
    states: Vec<(i64, i64, i64, Option<i64>)>,
    activity: Vec<ActivityRow>,
    recent: VecDeque<ActivityRow>,
    last_stored: HashMap<i64, (i64, Option<f64>)>,
    /// A fast value's newest reading held back, stored at the next write (thin.rs).
    held: HashMap<i64, (i64, Option<f64>)>,
    five: HashMap<i64, (StatKind, Acc)>,
    hour: HashMap<i64, (StatKind, Acc)>,
    finished: Vec<(bool, StatRow)>,
    /// The runs at the end of the 5-minute rows of totals in `finished`.
    runs: Vec<Run>,
    /// What each total's accumulators go on from at start, by value and
    /// whether hourly: a total's first reading goes on from them.
    seeds: HashMap<(i64, bool), Seed>,
    /// Totals whose next reading ends a silence of the power they count
    /// (an energy-from-power helper's): its period is marked `no_power`.
    silent: std::collections::HashSet<i64>,
    /// Time on by `onoff` value, and the hours counted not yet written.
    on_times: HashMap<i64, OnTime>,
    on_rows: Vec<StatRow>,
    /// The batches taken for a write not done yet: not written yet until
    /// the write is done or they are put back ([`History::hold`],
    /// [`History::done`]). Not counted in [`MAX_PENDING`].
    writing: Vec<Writing>,
    next_batch: u64,
    next_seq: i64,
    /// Told when the buffer reaches [`EARLY_WRITE`], once until the next
    /// batch is taken ([`History::early_write`]).
    early: Arc<tokio::sync::Notify>,
    early_told: bool,
    /// Whether the last write failed: what waits is kept to
    /// [`MAX_FINISHED`] until one succeeds.
    failing: bool,
    /// The weeks whose file was found at another format, said once each.
    left: HashSet<String>,
    /// The oldest hour each value's hourly rows and hours of time on were
    /// written for since [`History::take_written`]: the day rollup makes a
    /// closed day again when a row of it comes late (a gap's share spread
    /// back, the rest of an hour the core stopped in; energy/days.rs).
    written: HashMap<i64, i64>,
    /// The running day's closed hours, folded from their 5-minute rows
    /// (energy/closed.rs): a row written takes its hour away.
    pub(crate) closed: crate::energy::closed::Memo,
    /// The usual's closed days kept (energy/usual_days.rs): a row written
    /// into one, or a move-out, takes it away.
    pub(crate) usual_days: crate::energy::usual_days::Kept,
    /// What was dropped: readings, state changes and activity entries past
    /// [`MAX_PENDING`], summaries and time on past [`MAX_FINISHED`], values
    /// past [`MAX_ON_TIMES`], and the rows of a week whose file is at
    /// another format.
    pub dropped: u64,
}

/// Adds `x` to one of the lists of what is not written yet, once
/// [`History::room`] said there is room: the list grows by doubling, but
/// never past [`MAX_PENDING`] places, so that a full buffer holds no room
/// it cannot use.
fn push_bounded<T>(list: &mut Vec<T>, x: T) {
    if list.len() == list.capacity() {
        let more = list.len().max(16).min(MAX_PENDING.saturating_sub(list.len()));
        list.reserve_exact(more.max(1));
    }
    list.push(x);
}

impl History {
    fn room(&mut self) -> bool {
        let n = self.samples.len() + self.states.len() + self.activity.len();
        if n >= MAX_PENDING {
            self.dropped += 1;
            return false;
        }
        // The one that reaches the mark tells the core to write at once:
        // the signal never waits, so it is sent under the lock.
        if n + 1 >= EARLY_WRITE && !self.early_told {
            self.early_told = true;
            self.early.notify_one();
        }
        true
    }

    /// What the core waits on to write at once: told when the readings,
    /// state changes and activity entries not written reach
    /// [`EARLY_WRITE`] (`Core::flush_early`).
    pub fn early_write(&self) -> Arc<tokio::sync::Notify> {
        self.early.clone()
    }

    /// Whether the buffer holds [`EARLY_WRITE`] or more: a write early is
    /// still worth it.
    pub fn fills(&self) -> bool {
        self.samples.len() + self.states.len() + self.activity.len() >= EARLY_WRITE
    }

    /// Tells the core again to write at once while the buffer fills: after
    /// a write that held the lock when the buffer reached its mark, so that
    /// the write early told then, which could not start, starts now
    /// (`Core::flush`).
    pub fn tell_if_full(&self) {
        if self.fills() {
            self.early.notify_one();
        }
    }

    /// Whether a batch being written was taken more than [`FLUSH_EVERY`]
    /// before `now`.
    fn stalled(&self, now: i64) -> bool {
        self.writing.first().is_some_and(|w| now - w.taken > FLUSH_EVERY)
    }

    /// Keeps the summaries that ended and the time on waiting to be
    /// written to [`MAX_FINISHED`] each, while writes fail or one stalls
    /// (never while they succeed: a gap's spread may end thousands of
    /// periods at one reading, all written by the next batch). The oldest
    /// go first, in the order they ended: 5-minute summaries (with their
    /// runs) before hourly ones. Each is counted in `dropped`.
    fn keep_to_limits(&mut self) {
        if self.finished.len() <= MAX_FINISHED && self.on_rows.len() <= MAX_FINISHED {
            return;
        }
        if !self.failing && !self.stalled(homesm_base::time::now_ms()) {
            return;
        }
        let over = self.finished.len().saturating_sub(MAX_FINISHED);
        if over > 0 {
            drop_summaries(&mut [&mut self.finished], &mut [&mut self.runs], over);
            self.dropped += over as u64;
        }
        let over = self.on_rows.len().saturating_sub(MAX_FINISHED);
        self.on_rows.drain(..over);
        self.dropped += over as u64;
    }

    /// The batches being written, each with what it still holds.
    fn writing_samples(&self) -> impl Iterator<Item = &(i64, i64, Option<f64>)> {
        self.writing
            .iter()
            .flat_map(|w| w.pending.samples.iter().filter(move |s| !w.forgotten.value(s.0)))
    }

    fn writing_states(&self) -> impl Iterator<Item = &(i64, i64, i64, Option<i64>)> {
        self.writing
            .iter()
            .flat_map(|w| w.pending.states.iter().filter(move |s| !w.forgotten.value(s.0)))
    }

    fn writing_stats(&self) -> impl Iterator<Item = &(bool, StatRow)> {
        self.writing.iter().flat_map(|w| {
            w.pending
                .stats
                .iter()
                .filter(move |(_, r)| !w.forgotten.value(r.value_id))
        })
    }

    fn writing_on_time(&self) -> impl Iterator<Item = &StatRow> {
        self.writing.iter().flat_map(|w| {
            w.pending
                .on_time
                .iter()
                .filter(move |r| !w.forgotten.on_time(r.value_id))
        })
    }

    /// A numeric reading. Stored when it differs from the last stored one,
    /// or when the last was stored more than [`REPEAT_MS`] ago.
    pub fn number(&mut self, value_id: i64, t: i64, v: Option<f64>, stat: Option<StatKind>) {
        if let (Some(kind), Some(x)) = (stat, v) {
            self.accumulate(value_id, t, x, kind);
        }
        if let Some((last_t, last_v)) = self.last_stored.get(&value_id)
            && *last_v == v
            && t - last_t < REPEAT_MS
        {
            return;
        }
        if !self.room() {
            return;
        }
        self.last_stored.insert(value_id, (t, v));
        push_bounded(&mut self.samples, (value_id, t, v));
    }

    /// A change of a value that is one of a few states (its position in the
    /// list of states).
    pub fn state(&mut self, value_id: i64, t: i64, state: i64, activity: Option<i64>) {
        if self.room() {
            push_bounded(&mut self.states, (value_id, t, state, activity));
        }
    }

    /// A part's state or level, for its time on (`value_id` is its `onoff`
    /// value's). A reading older than what was counted counts from there.
    pub fn on_time(&mut self, value_id: i64, t: i64, input: OnInput) {
        if !self.on_times.contains_key(&value_id) && self.on_times.len() >= MAX_ON_TIMES {
            self.dropped += 1;
            return;
        }
        let acc = self.on_times.entry(value_id).or_insert_with(|| OnTime::new(t));
        acc.advance(value_id, t, &mut self.on_rows);
        match input {
            OnInput::On(on) => acc.on = on == Some(true),
            OnInput::Level(l) => {
                acc.level = l.map(|x| x.clamp(0.0, 100.0));
                acc.has_level = true;
            }
        }
        self.keep_to_limits();
    }

    /// The hourly rows of a value's time on not yet written, with the hour
    /// that runs counted up to `now`: added to the rows written for the
    /// same hours, never in place of them. Read only on the database
    /// thread beside the files: a batch being written is in one of them.
    pub fn on_time_rows(&self, value_id: i64, now: i64) -> Vec<StatRow> {
        let mut out: Vec<StatRow> = self
            .writing_on_time()
            .chain(&self.on_rows)
            .filter(|r| r.value_id == value_id)
            .copied()
            .collect();
        if let Some(acc) = self.on_times.get(&value_id) {
            let mut a = *acc;
            a.advance(value_id, now, &mut out);
            out.extend(a.row(value_id));
        }
        out
    }

    /// Summaries of a value that ended and are not yet written, hourly or
    /// of 5 minutes, in the order they ended, those being written first:
    /// each takes the place of a stored row of its period when the batch
    /// writes it.
    pub fn pending_stats(&self, value_id: i64, hour: bool) -> Vec<StatRow> {
        self.writing_stats()
            .chain(&self.finished)
            .filter(|(h, r)| *h == hour && r.value_id == value_id)
            .map(|(_, r)| *r)
            .collect()
    }

    /// Keeps what `pending` writes, taken at `now`, as not written yet
    /// ([`History::unwritten_numbers`], [`History::unwritten_states`],
    /// [`History::pending_stats`], [`History::on_time_rows`],
    /// [`History::unwritten_activity`]) until [`History::done`] is told its
    /// batch, which the database thread does right after the write, before
    /// any other work there: a read on that thread has each row once, in
    /// the files or here, and a reader that takes this first and reads the
    /// files after it has each at least once. The batch is shared with the
    /// write, not copied. Returns the batch and what to write.
    pub fn hold(&mut self, pending: Pending, now: i64) -> (u64, Arc<Pending>) {
        self.next_batch += 1;
        let pending = Arc::new(pending);
        if !pending.is_empty() {
            self.writing.push(Writing {
                batch: self.next_batch,
                taken: now,
                pending: pending.clone(),
                forgotten: Forgotten::default(),
            });
        }
        (self.next_batch, pending)
    }

    /// The batch taken for a write ([`History::hold`]) without what was
    /// forgotten since it was taken; none when nothing was.
    pub fn kept(&self, batch: u64, pending: &Pending) -> Option<Pending> {
        self.writing
            .iter()
            .find(|w| w.batch == batch && !w.forgotten.is_empty())
            .map(|w| w.forgotten.keep(pending.clone()))
    }

    /// What the database thread does right after a batch's write
    /// ([`History::write`]): the batch is not held any more; what a failed
    /// write did not keep is put back, from the batch itself ([`Write::give_back`]),
    /// without what was forgotten since the batch was taken; and the rows
    /// of a week whose file is at another format are dropped and counted,
    /// said once a file. Returns the write's error.
    pub fn done(&mut self, batch: u64, w: Write) -> Result<(), String> {
        for (week, e, n) in w.left {
            self.dropped += n as u64;
            if self.left.insert(week) {
                tracing::warn!(
                    "writing history: {e}; its week's readings, state changes and activity entries are dropped and counted ({n} now)"
                );
            }
        }
        // Not held any more: its own handle on the batch goes, and the
        // write's is the only one. A failed write that did not keep the
        // batch has it put back from that handle, then a copy.
        let (forgotten, own) = match self.writing.iter().position(|x| x.batch == batch) {
            Some(i) => {
                let held = self.writing.remove(i);
                (Some(held.forgotten), Some(held.pending))
            }
            None => (None, None),
        };
        match w.failed {
            Some((e, from)) => {
                let pending = match w.batch {
                    Some(p) => {
                        drop(own);
                        Some(p)
                    }
                    None => own,
                };
                if let Some(pending) = pending {
                    let back = Arc::try_unwrap(pending)
                        .unwrap_or_else(|p| (*p).clone())
                        .unkept(from);
                    let back = match forgotten {
                        Some(f) if !f.is_empty() => f.keep(back),
                        _ => back,
                    };
                    self.restore(back);
                }
                Err(e)
            }
            None => {
                self.failing = false;
                if let Some(p) = &own {
                    self.note_written(p);
                }
                Ok(())
            }
        }
    }

    /// Keeps the oldest hour of each value's hourly rows and time on that
    /// `p` wrote ([`History::take_written`]).
    fn note_written(&mut self, p: &Pending) {
        for (_, r) in &p.stats {
            self.closed.written(r.value_id, r.start);
            self.usual_days.written(r.start);
        }
        for r in &p.on_time {
            self.usual_days.written(r.start);
        }
        let hours = p.stats.iter().filter(|(h, _)| *h).map(|(_, r)| r);
        for r in hours.chain(&p.on_time) {
            let e = self.written.entry(r.value_id).or_insert(r.start);
            *e = (*e).min(r.start);
        }
    }

    /// The oldest hour of each value's hourly rows and time on written since
    /// the last call, by value; none kept after it.
    pub fn take_written(&mut self) -> HashMap<i64, i64> {
        std::mem::take(&mut self.written)
    }

    /// A batch whose write never ran or was lost (the database thread
    /// stopped): put back whole, as a failed write's is, without what was
    /// forgotten since it was taken.
    pub fn lost(&mut self, batch: u64) {
        if let Some(i) = self.writing.iter().position(|w| w.batch == batch) {
            let w = self.writing.remove(i);
            let back = Arc::try_unwrap(w.pending).unwrap_or_else(|p| (*p).clone());
            self.restore(w.forgotten.keep(back));
        }
    }

    /// Drops the periods of a value that run, so that readings of its past
    /// (a demo home's, written after its devices read now) open their own,
    /// oldest first, the last of them running on into now.
    pub fn drop_running(&mut self, value_id: i64) {
        self.five.remove(&value_id);
        self.hour.remove(&value_id);
    }

    /// Stops counting the time on of these values (their device is gone),
    /// and drops their hours not written, those being written too.
    pub fn forget_on_times(&mut self, values: &[i64]) {
        for v in values {
            self.on_times.remove(v);
        }
        self.on_rows.retain(|r| !values.contains(&r.value_id));
        for w in &mut self.writing {
            w.forgotten.on_time.extend(values);
        }
    }

    /// A new activity entry; returns its id.
    #[allow(clippy::too_many_arguments)]
    pub fn activity(
        &mut self,
        t: i64,
        what: &str,
        subject: (Option<&str>, Option<&str>, Option<&str>, Option<&str>),
        data: Option<&Json>,
        outcome: Option<&str>,
        cause: Option<&homesm_base::Cause>,
        text: Option<String>,
        home: &str,
    ) -> ActivityRow {
        self.next_seq = (self.next_seq + 1) % 1000;
        let id = t * 1000 + self.next_seq;
        let row = ActivityRow {
            id,
            t,
            what: what.into(),
            device: subject.0.map(Into::into),
            part: subject.1.map(Into::into),
            capability: subject.2.map(Into::into),
            value: subject.3.map(Into::into),
            data: data.map(|d| d.to_string()),
            outcome: outcome.map(Into::into),
            cause_by: cause.map(|c| c.by.as_str().to_owned()),
            cause_id: cause.and_then(|c| c.id.clone()),
            parent: cause.and_then(|c| c.parent.clone()),
            text,
            home: Some(home.to_owned()),
        };
        if self.room() {
            push_bounded(&mut self.activity, row.clone());
        }
        if self.recent.len() >= RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(row.clone());
        row
    }

    /// Whether a total's reading repeats the one before it: the same
    /// reading at the same time, as a module sends its last readings again
    /// when it connects (a module that outlived the core, or came back).
    /// It tells nothing new: it is no reading of the period, does not end
    /// a silence, and does not take up a stored period again.
    fn repeats(&self, value_id: i64, t: i64, x: f64) -> bool {
        match self.five.get(&value_id) {
            Some((_, a)) => {
                !a.seen_by_end && t == a.seen && (x == a.last || a.step.is_some_and(|h| h.t == t && h.x == x))
            }
            None => self
                .seeds
                .get(&(value_id, false))
                .is_some_and(|s| s.run.is_some_and(|r| r.seen == t) && s.row.last == Some(x)),
        }
    }

    fn accumulate(&mut self, value_id: i64, t: i64, x: f64, kind: StatKind) {
        let total = matches!(kind, StatKind::Total(_) | StatKind::Net(_));
        if total && self.repeats(value_id, t, x) {
            return;
        }
        let extra = if total && self.silent.remove(&value_id) {
            flag::NO_POWER
        } else {
            0
        };
        for (is_hour, len) in [(false, FIVE_MIN), (true, HOUR)] {
            let start = period_of(kind, t, len);
            let map = if is_hour { &mut self.hour } else { &mut self.five };
            let slot = match map.entry(value_id) {
                std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    // A total's first reading since the start goes on from
                    // its newest stored row; one older than that row is
                    // dropped, and the row waits for the next.
                    let seed = if total {
                        self.seeds.remove(&(value_id, is_hour))
                    } else {
                        None
                    };
                    // A row of a period after the clock (of a reading once
                    // stamped in the future) is no seed.
                    let seed = seed.filter(|s| s.row.start <= homesm_base::time::now_ms());
                    match seed {
                        Some(s) if s.row.start > start => {
                            self.seeds.insert((value_id, is_hour), s);
                            continue;
                        }
                        Some(s) => e.insert((
                            kind,
                            Acc::seeded(&s, start, len).unwrap_or(Acc::fresh(start, t, x)),
                        )),
                        None => e.insert((kind, Acc::fresh(start, t, x))),
                    }
                }
            };
            feed(
                slot,
                value_id,
                is_hour,
                len,
                t,
                x,
                kind,
                extra,
                &mut self.finished,
                &mut self.runs,
            );
        }
        self.keep_to_limits();
    }

    /// The newest stored rows of totals, read at start (`(hourly, row)`,
    /// [`read_seeds`]: the newest hourly row and the 5-minute rows of the
    /// newest one's hour): each total's first reading goes on from them
    /// (architecture.md, "Totals"). An hour whose 5-minute rows go further
    /// than its hourly row (a power cut lost the hour that ran) is rebuilt
    /// from them, and written when it ends; without 5-minute rows the
    /// hourly row stands for them. Both go on with the run stored with the
    /// newest 5 minutes, from the time of the last reading; without it, from
    /// the latest the reading before can have been, the end of the newest
    /// stored 5 minutes.
    pub fn seed(&mut self, seeds: impl Into<Seeds>) {
        let Seeds { rows, runs, started } = seeds.into();
        let runs: HashMap<i64, Run> = runs.into_iter().map(|r| (r.value_id, r)).collect();
        let now = homesm_base::time::now_ms();
        let hour_of = |t: i64| t - t.rem_euclid(HOUR);
        let mut by_value: HashMap<i64, (Option<StatRow>, Vec<StatRow>)> = HashMap::new();
        for (hour, r) in rows {
            // A row of a period after the clock is no seed.
            if r.start > now {
                continue;
            }
            let e = by_value.entry(r.value_id).or_default();
            if !hour {
                e.1.push(r);
            } else if e.0.is_none_or(|h| r.start > h.start) {
                e.0 = Some(r);
            }
        }
        for (v, (hour, mut fives)) in by_value {
            fives.sort_by_key(|r| r.start);
            let five = fives
                .last()
                .copied()
                .filter(|f| hour.is_none_or(|h| f.start >= h.start));
            let rebuilt = five
                .filter(|f| hour.is_none_or(|h| hour_of(f.start) > h.start || f.last != h.last))
                .map(|f| {
                    let of_hour: Vec<&StatRow> =
                        fives.iter().filter(|r| r.start >= hour_of(f.start)).collect();
                    let same = hour.filter(|h| h.start == hour_of(f.start));
                    StatRow {
                        value_id: v,
                        start: hour_of(f.start),
                        sum: Some(of_hour.iter().filter_map(|r| r.sum).sum()),
                        last: f.last,
                        n: Some(of_hour.iter().filter_map(|r| r.n).sum()),
                        flags: of_hour
                            .iter()
                            .fold(same.map_or(0, |h| h.flags), |x, r| x | r.flags),
                        high: f.high,
                        ..StatRow::default()
                    }
                });
            let seen = match (five, hour) {
                (Some(f), _) => f.start + FIVE_MIN,
                (None, Some(h)) => h.start + HOUR,
                (None, None) => continue,
            };
            // The run stored with the newest 5 minutes; the hour goes to
            // the same moment (the hour of those 5 minutes, written with
            // them or rebuilt from them).
            let run = five.and_then(|f| runs.get(&v).filter(|r| r.start == f.start).copied());
            let hourly = match (rebuilt, hour) {
                (Some(r), _) => Some((r, true)),
                (None, Some(h)) => Some((h, false)),
                (None, None) => None,
            };
            if let Some((row, write)) = hourly {
                let s = Seed {
                    row,
                    len: HOUR,
                    seen,
                    write,
                    run: run.filter(|_| five.is_some_and(|f| hour_of(f.start) == row.start)),
                    cause: started,
                    more: 0,
                };
                self.seeds.insert((v, true), s);
            }
            let s = match (five, hour) {
                (Some(row), _) => Seed {
                    row,
                    len: FIVE_MIN,
                    seen,
                    write: false,
                    run,
                    cause: started,
                    more: 0,
                },
                (None, Some(row)) => Seed {
                    row,
                    len: HOUR,
                    seen,
                    write: false,
                    run: None,
                    cause: started,
                    more: 0,
                },
                (None, None) => continue,
            };
            self.seeds.insert((v, false), s);
        }
    }

    /// The device of a value could not be reached (offline, no longer
    /// listed by its module) or its module's connection was lost: the
    /// silence of a total has a known cause until the moment it is back
    /// ([`History::back`]), so the hours of a gap a reading after that ends
    /// are marked `spread` (or `gap`). A reading stamped before it (one the
    /// module had while it was away) ends no such silence. A value with no
    /// reading yet has no silence of its own: only its seed, if it has one,
    /// takes the cause.
    pub fn unreachable(&mut self, value_id: i64) {
        self.cause_until(value_id, i64::MAX);
    }

    /// The value could not be had at `at`: the silence of a total has a
    /// known cause until a reading stamped at or after `at`.
    pub fn unavailable(&mut self, value_id: i64, at: i64) {
        self.cause_until(value_id, at);
    }

    /// The device of a value, or its module, is back as the core is told at
    /// `at` (online again, its connection again): a cause it gave while away
    /// holds until [`BACK_SLACK`] before then, as the reading the module
    /// heard it again with is stamped a little before it says so. That
    /// reading, taken while it was away and stamped from then on, ends it.
    pub fn back(&mut self, value_id: i64, at: i64) {
        let until = at.saturating_sub(BACK_SLACK);
        for map in [&mut self.five, &mut self.hour] {
            if let Some((StatKind::Total(_) | StatKind::Net(_), a)) = map.get_mut(&value_id)
                && a.cause == Some(i64::MAX)
            {
                a.cause = (!a.heard.is_some_and(|t| t >= until)).then_some(until);
                a.heard = None;
            }
        }
        for hourly in [false, true] {
            if let Some(s) = self.seeds.get_mut(&(value_id, hourly))
                && s.cause == i64::MAX
            {
                s.cause = until;
            }
        }
    }

    /// A total's silence has a cause until at least `until`; while its
    /// device or module is away (`i64::MAX`), a reading taken before is no
    /// reading it came back with.
    fn cause_until(&mut self, value_id: i64, until: i64) {
        for map in [&mut self.five, &mut self.hour] {
            if let Some((StatKind::Total(_) | StatKind::Net(_), a)) = map.get_mut(&value_id) {
                a.cause = Some(a.cause.map_or(until, |c| c.max(until)));
                if until == i64::MAX {
                    a.heard = None;
                }
            }
        }
        for hourly in [false, true] {
            if let Some(s) = self.seeds.get_mut(&(value_id, hourly)) {
                s.cause = s.cause.max(until);
            }
        }
    }

    /// Until when a total's silence since its last reading has a cause, of
    /// its 5-minute accumulator or its seed.
    #[cfg(test)]
    pub fn cause_of(&self, value_id: i64) -> Option<i64> {
        match self.five.get(&value_id) {
            Some((_, a)) => a.cause,
            None => self.seeds.get(&(value_id, false)).map(|s| s.cause),
        }
    }

    /// The power an energy-from-power helper counts was silent for more
    /// than an hour: the period of its total's next reading is marked
    /// `no_power`.
    pub fn silence(&mut self, value_id: i64) {
        self.silent.insert(value_id);
    }

    /// Writes a batch to the files, at `now` by the clock. Runs on the
    /// database thread. Each week's file and the summaries are written in
    /// a transaction of their own; what a failed write did not keep is
    /// given back, so that it is put back in memory ([`History::done`]) and
    /// written by the next batch, never lost. A week whose file is at
    /// another format (its upgrade at start failed, or a newer program
    /// made it) is neither read nor written: its rows are dropped, and the
    /// other weeks and the summaries are written.
    pub fn write(pending: &Pending, dbs: &mut Dbs, now: i64) -> Write {
        let mut out = Write::default();
        // Samples, state changes and activity go to the file of their week.
        let mut groups: std::collections::BTreeMap<i64, Week<'_>> = std::collections::BTreeMap::new();
        for s in &pending.samples {
            groups.entry(week_of(s.1)).or_default().0.push(s);
        }
        for s in &pending.states {
            groups.entry(week_of(s.1)).or_default().1.push(s);
        }
        for a in &pending.activity {
            groups.entry(week_of(a.t)).or_default().2.push(a);
        }
        for (monday, week) in groups {
            match write_week(dbs, monday, &week) {
                Ok(()) => {}
                Err(e) if crate::db::is_not_current(&e) => {
                    let name = crate::db::week_name(monday * homesm_base::time::DAY + HOUR);
                    out.left
                        .push((name, e, week.0.len() + week.1.len() + week.2.len()));
                }
                Err(e) => {
                    // This week's transaction was not committed: it, every
                    // week after it and the summaries are given back.
                    out.failed = Some((e, Some(monday)));
                    return out;
                }
            }
        }
        if (!pending.stats.is_empty() || !pending.runs.is_empty() || !pending.on_time.is_empty())
            && let Err(e) = write_stats(dbs, &pending.stats, &pending.runs, &pending.on_time, now)
        {
            // One transaction: nothing of it was kept, so the time on given
            // back is not counted twice.
            out.failed = Some((e, None));
        }
        out
    }

    /// [`History::write`] now, with what a failed write did not keep.
    #[cfg(test)]
    pub fn flush(pending: Pending, dbs: &mut Dbs) -> Result<(), Box<(String, Pending)>> {
        History::flush_at(pending, dbs, homesm_base::time::now_ms())
    }

    /// [`History::write`] at `now` by the clock, with what a failed write
    /// did not keep.
    #[cfg(test)]
    pub(crate) fn flush_at(pending: Pending, dbs: &mut Dbs, now: i64) -> Result<(), Box<(String, Pending)>> {
        match History::write(&pending, dbs, now).failed {
            Some((e, from)) => Err(Box::new((e, pending.unkept(from)))),
            None => Ok(()),
        }
    }

    /// Puts back what a failed flush did not write, before what was
    /// collected since, so that the next flush writes it. The limit of
    /// [`MAX_PENDING`] holds: past it, the oldest readings go first, then
    /// the oldest state changes, then the oldest activity entries, each
    /// counted in `dropped`. The summaries and the time on waiting keep to
    /// [`MAX_FINISHED`] each, as they do until a write succeeds: the oldest
    /// 5-minute summaries go first, with their runs, then the oldest hourly
    /// ones, and the oldest hours of time on. All go before the lists are
    /// put together, each into the one of the two whose room holds both, so
    /// that no third list is made.
    pub fn restore(&mut self, mut back: Pending) {
        let mut over = (back.samples.len()
            + back.states.len()
            + back.activity.len()
            + self.samples.len()
            + self.states.len()
            + self.activity.len())
        .saturating_sub(MAX_PENDING);
        let n = drop_oldest(&mut back.samples, &mut self.samples, &mut over)
            + drop_oldest(&mut back.states, &mut self.states, &mut over)
            + drop_oldest(&mut back.activity, &mut self.activity, &mut over);
        self.dropped += n as u64;
        let over = (back.stats.len() + self.finished.len()).saturating_sub(MAX_FINISHED);
        if over > 0 {
            drop_summaries(
                &mut [&mut back.stats, &mut self.finished],
                &mut [&mut back.runs, &mut self.runs],
                over,
            );
            self.dropped += over as u64;
        }
        let mut over = (back.on_time.len() + self.on_rows.len()).saturating_sub(MAX_FINISHED);
        self.dropped += drop_oldest(&mut back.on_time, &mut self.on_rows, &mut over) as u64;
        self.samples = put_before(back.samples, std::mem::take(&mut self.samples));
        self.states = put_before(back.states, std::mem::take(&mut self.states));
        self.activity = put_before(back.activity, std::mem::take(&mut self.activity));
        self.finished = put_before(back.stats, std::mem::take(&mut self.finished));
        self.runs = put_before(back.runs, std::mem::take(&mut self.runs));
        self.on_rows = put_before(back.on_time, std::mem::take(&mut self.on_rows));
        // A write failed: what waits keeps to its limits until one succeeds.
        self.failing = true;
        self.keep_to_limits();
        // No room is kept that the lists put together had and do not use.
        self.samples.shrink_to_fit();
        self.states.shrink_to_fit();
        self.activity.shrink_to_fit();
        self.finished.shrink_to_fit();
        self.runs.shrink_to_fit();
        self.on_rows.shrink_to_fit();
    }

    /// Takes what is to be written, time on counted up to `now`. With
    /// `all`, the summaries of periods still running are included too (at
    /// shutdown, and before a backup), and the time on of the hour that
    /// runs, which then counts on from zero.
    pub fn take(&mut self, all: bool, now: i64) -> Pending {
        self.release_held();
        let mut stats = std::mem::take(&mut self.finished);
        let mut runs = std::mem::take(&mut self.runs);
        if all {
            for (is_hour, map) in [(false, &self.five), (true, &self.hour)] {
                for (id, (kind, acc)) in map {
                    if acc.worth() {
                        stats.push((is_hour, row(*id, *kind, acc)));
                        if !is_hour && matches!(kind, StatKind::Total(_) | StatKind::Net(_)) {
                            runs.extend(Run::of(*id, acc));
                        }
                    }
                }
            }
        }
        for (id, acc) in self.on_times.iter_mut() {
            acc.advance(*id, now, &mut self.on_rows);
            if all {
                self.on_rows.extend(acc.row(*id));
                acc.on_ms = 0;
                acc.level_ms = 0.0;
            }
        }
        // The buffer starts again: its mark tells the core once more.
        self.early_told = false;
        // The batch holds no room its lists grew and do not use: it may
        // stay in memory, being written, while the next fills.
        let mut p = Pending {
            samples: std::mem::take(&mut self.samples),
            states: std::mem::take(&mut self.states),
            activity: std::mem::take(&mut self.activity),
            stats,
            runs,
            on_time: std::mem::take(&mut self.on_rows),
        };
        p.samples.shrink_to_fit();
        p.states.shrink_to_fit();
        p.activity.shrink_to_fit();
        p.stats.shrink_to_fit();
        p.runs.shrink_to_fit();
        p.on_time.shrink_to_fit();
        p
    }

    /// Readings of one value in a range collected since the last batch was
    /// taken, the batch being written left out.
    #[cfg(test)]
    pub fn pending_numbers(&self, value_id: i64, from: i64, to: i64) -> Vec<(i64, Option<f64>)> {
        self.samples
            .iter()
            .filter(|s| s.0 == value_id && s.1 >= from && s.1 <= to)
            .map(|s| (s.1, s.2))
            .collect()
    }

    /// Readings of one value in a range not written yet: those being
    /// written first ([`History::hold`]), then those collected since. Read
    /// on the database thread beside the files ([`read_raw_numbers`]), or
    /// before the files by a reader that reads them itself
    /// ([`read_numbers_held`]).
    pub fn unwritten_numbers(&self, value_id: i64, from: i64, to: i64) -> Vec<(i64, Option<f64>)> {
        self.writing_samples()
            .chain(&self.samples)
            .filter(|s| s.0 == value_id && s.1 >= from && s.1 <= to)
            .map(|s| (s.1, s.2))
            .collect()
    }

    /// State changes of one value in a range not written yet, as
    /// [`History::unwritten_numbers`] ([`read_raw_states`]).
    pub fn unwritten_states(&self, value_id: i64, from: i64, to: i64) -> Vec<(i64, i64)> {
        self.writing_states()
            .chain(&self.states)
            .filter(|s| s.0 == value_id && s.1 >= from && s.1 <= to)
            .map(|s| (s.1, s.2))
            .collect()
    }

    /// Summaries of periods still running.
    pub fn running_stats(&self, value_id: i64, hour: bool) -> Option<StatRow> {
        let map = if hour { &self.hour } else { &self.five };
        map.get(&value_id)
            .filter(|(_, a)| a.worth())
            .map(|(k, a)| row(value_id, *k, a))
    }

    /// What is not written yet of a value's periods, hourly or of 5
    /// minutes ([`series_rows`]).
    pub fn unwritten(&self, value_id: i64, hour: bool) -> Unwritten {
        Unwritten {
            ended: self.pending_stats(value_id, hour),
            running: self.running_stats(value_id, hour),
        }
    }

    /// The start of a value's oldest hour the history may still write: an
    /// hour that ended and waits to be written, the hour that runs (whose
    /// next reading after a silence writes the silence's hours after it
    /// too), and after a start the hour of the stored row it goes on from,
    /// which its next reading may write again. None when it holds none of
    /// them. A person's fix takes only hours before it (energy/fixes.rs).
    pub fn open_hour(&self, value_id: i64) -> Option<i64> {
        let hour_of = |t: i64| t - t.rem_euclid(HOUR);
        let seeds = [true, false]
            .into_iter()
            .filter_map(|h| self.seeds.get(&(value_id, h)))
            .map(|s| hour_of(s.row.start));
        self.pending_stats(value_id, true)
            .iter()
            .map(|r| r.start)
            .chain(self.hour.get(&value_id).map(|(_, a)| a.start))
            .chain(seeds)
            .min()
    }
    /// Activity entries not written yet, newest first: those collected
    /// since the last batch was taken, then those being written. Read on
    /// the database thread beside the files, or before the files by a
    /// reader that reads them itself, which keeps each id once.
    pub fn unwritten_activity(&self) -> impl Iterator<Item = &ActivityRow> {
        self.activity
            .iter()
            .rev()
            .chain(self.writing.iter().rev().flat_map(|w| {
                w.pending
                    .activity
                    .iter()
                    .rev()
                    .filter(move |a| !w.forgotten.activity(a))
            }))
    }
    /// [`History::unwritten_activity`], copied.
    pub fn pending_activity(&self) -> Vec<ActivityRow> {
        self.unwritten_activity().cloned().collect()
    }
    /// The newest activity entries kept in memory, newest first.
    pub fn recent_activity(&self) -> impl Iterator<Item = &ActivityRow> {
        self.recent.iter().rev()
    }
    /// Puts the entries kept in memory in order of time, after entries of
    /// the past were added (a demo home's, demo.rs).
    pub fn order_recent(&mut self) {
        self.recent.make_contiguous().sort_by_key(|a| a.id);
    }
    /// Drops a person's presence entries not yet written, those being
    /// written included, and those kept in memory: their presence history
    /// is being deleted.
    pub fn forget_person(&mut self, person: &str) {
        self.activity.retain(|a| !a.presence_of(person));
        self.recent.retain(|a| !a.presence_of(person));
        for w in &mut self.writing {
            w.forgotten.people.push(person.to_owned());
        }
    }

    /// Drops what is not yet written of a home whose history is being
    /// deleted (a flat its residents moved out of): its values' readings and
    /// summaries, and the activity entries of the home and of its devices,
    /// those being written included: they are not read, and a write that
    /// fails does not put them back.
    pub fn forget_home(&mut self, home: &str, values: &HashSet<i64>, devices: &[String]) {
        self.closed.forget(|v| values.contains(&v));
        self.usual_days.forget_home(home);
        for w in &mut self.writing {
            w.forgotten.values.extend(values);
            w.forgotten.homes.push((home.to_owned(), devices.to_vec()));
        }
        self.samples.retain(|s| !values.contains(&s.0));
        self.states.retain(|s| !values.contains(&s.0));
        self.five.retain(|v, _| !values.contains(v));
        self.hour.retain(|v, _| !values.contains(v));
        self.finished.retain(|(_, r)| !values.contains(&r.value_id));
        self.runs.retain(|r| !values.contains(&r.value_id));
        self.seeds.retain(|(v, _), _| !values.contains(v));
        self.silent.retain(|v| !values.contains(v));
        self.last_stored.retain(|v, _| !values.contains(v));
        self.held.retain(|v, _| !values.contains(v));
        self.on_times.retain(|v, _| !values.contains(v));
        self.on_rows.retain(|r| !values.contains(&r.value_id));
        self.activity.retain(|a| !a.of_home(home, devices));
        self.recent.retain(|a| !a.of_home(home, devices));
    }
}

/// The statements that delete a home's history of a day from a week's file:
/// the readings, then the state changes, of the values in the JSON list
/// `?3` in the buckets `?1` to `?2`, one seek of each value in each bucket,
/// so that no other value's rows are read; then the activity entries in
/// the hours `?1` to `?2` of the devices in the JSON list `?3`, of the home
/// `?4` (a week written before homes holds the first home's, `?5`), and
/// its commands to devices of another home, every entry of those hours
/// read for its home and its command.
pub(crate) fn delete_day_sql() -> [String; 3] {
    let of_values = |table: &str| {
        format!(
            "DELETE FROM {table} WHERE b IN {} AND value_id IN (SELECT value FROM json_each(?3))",
            buckets("?1", "?2")
        )
    };
    [
        of_values("sample"),
        of_values("state_change"),
        "DELETE FROM activity WHERE h BETWEEN ?1 AND ?2
           AND (device IN (SELECT value FROM json_each(?3)) OR home = ?4 OR (home IS NULL AND ?4 = ?5)
             OR (what = 'command' AND data LIKE '%\"asked_in\"%' AND json_extract(data, '$.asked_in') = ?4))"
            .to_owned(),
    ]
}

/// Deletes a home's history of one day (`day`, its first and last moment)
/// from a week's file, in one transaction: one call of the writer of a
/// home's history being deleted. `values` and `devices` are JSON lists of
/// the home's values and devices ([`delete_day_sql`]). Answers how many rows
/// went.
pub fn delete_day(
    conn: &rusqlite::Connection,
    (first, last): (i64, i64),
    home: &str,
    values: &str,
    devices: &str,
) -> Result<usize, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let [samples, states, activity] = delete_day_sql();
    let tx = conn.unchecked_transaction().map_err(e)?;
    let (b, h) = (
        (first / SAMPLE_BUCKET, last / SAMPLE_BUCKET),
        (first / ACTIVITY_BUCKET, last / ACTIVITY_BUCKET),
    );
    let mut n = 0;
    for sql in [samples, states] {
        n += tx
            .prepare_cached(&sql)
            .and_then(|mut st| st.execute(params![b.0, b.1, values]))
            .map_err(e)?;
    }
    n += tx
        .prepare_cached(&activity)
        .and_then(|mut st| st.execute(params![h.0, h.1, devices, home, crate::model::FIRST_HOME]))
        .map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(n)
}

/// The statements that delete a home's rows that lie outside a week's
/// file's week, as an upgraded file may hold (they are copied, never
/// read): as [`delete_day_sql`], in the buckets below `?1` and above `?2`,
/// two seeks of a range each, normally empty, which read every value's
/// rows there.
pub(crate) fn delete_outside_sql() -> [String; 3] {
    let of_values = |table: &str| {
        format!(
            "DELETE FROM {table} WHERE (b < ?1 OR b > ?2) AND value_id IN (SELECT value FROM json_each(?3))"
        )
    };
    [
        of_values("sample"),
        of_values("state_change"),
        "DELETE FROM activity WHERE (h < ?1 OR h > ?2)
           AND (device IN (SELECT value FROM json_each(?3)) OR home = ?4 OR (home IS NULL AND ?4 = ?5)
             OR (what = 'command' AND data LIKE '%\"asked_in\"%' AND json_extract(data, '$.asked_in') = ?4))"
            .to_owned(),
    ]
}

/// The rows of a week's file's `table` (`sample` or `state_change`, its
/// `col`) of the values in the JSON list `?3` outside the file's week, in
/// the buckets below `?1` and above `?2`: the two short seeks of
/// [`delete_outside_sql`], normally of nothing. A home's package carries
/// them, as its move-out deletes them; the other readers keep to a file's
/// week.
pub(crate) fn outside_sql(table: &str, col: &str) -> String {
    format!(
        "SELECT value_id, t, {col} FROM {table} WHERE (b < ?1 OR b > ?2) AND value_id IN (SELECT value FROM json_each(?3))"
    )
}

/// Deletes a home's rows outside the week (`week`, its first and last
/// moment) from a week's file, in one transaction ([`delete_outside_sql`]),
/// after its days ([`delete_day`]): no row of a flat moved out of stays in
/// a file, read or not. Answers how many rows went.
pub fn delete_outside(
    conn: &rusqlite::Connection,
    (first, last): (i64, i64),
    home: &str,
    values: &str,
    devices: &str,
) -> Result<usize, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let [samples, states, activity] = delete_outside_sql();
    let tx = conn.unchecked_transaction().map_err(e)?;
    let mut n = 0;
    for sql in [samples, states] {
        n += tx
            .prepare_cached(&sql)
            .and_then(|mut st| st.execute(params![first / SAMPLE_BUCKET, last / SAMPLE_BUCKET, values]))
            .map_err(e)?;
    }
    n += tx
        .prepare_cached(&activity)
        .and_then(|mut st| {
            st.execute(params![
                first / ACTIVITY_BUCKET,
                last / ACTIVITY_BUCKET,
                devices,
                home,
                crate::model::FIRST_HOME
            ])
        })
        .map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(n)
}

/// Deletes a home's history from a week's file at [`crate::db::HISTORY_FORMAT`]
/// by its name (`2026-W45`) on one connection: its days, a transaction
/// each ([`delete_day`]), then the rows outside its week
/// ([`delete_outside`]). Answers how many rows went.
pub fn delete_week(
    conn: &rusqlite::Connection,
    name: &str,
    home: &str,
    values: &str,
    devices: &str,
) -> Result<usize, String> {
    let mut n = 0;
    for day in days_of_week(name) {
        n += delete_day(conn, day, home, values, devices)?;
    }
    match crate::db::week_of_file(std::path::Path::new(&format!("{name}.db"))) {
        Some(week) => Ok(n + delete_outside(conn, week, home, values, devices)?),
        None => Ok(n),
    }
}

/// Deletes a home's history from a week's file left at an older format
/// (its upgrade at start failed; the next start tries again), so that the
/// upgrade brings none of it back: on a connection of its own, in one
/// transaction, with that layout's statements, keyed by value first
/// there. Its values' readings and state changes; the activity entries of
/// its devices and of the home (a week begun before homes holds only the
/// first home's, as it was read), and its commands to devices of another
/// home. Answers how many rows went; for a file of a newer format, whose
/// layout this program does not know, why nothing in it was deleted.
pub fn delete_home_older(
    path: &std::path::Path,
    home: &str,
    values: &str,
    devices: &str,
) -> Result<Result<usize, String>, String> {
    let e = |e: rusqlite::Error| format!("{}: {e}", path.display());
    let c = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(e)?;
    c.execute_batch("PRAGMA busy_timeout = 2000;").map_err(e)?;
    match crate::db::upgrade::week_format(&c).map_err(e)? {
        None => return Ok(Ok(0)),
        Some(f) if f == crate::db::HISTORY_FORMAT => {
            let name = path.file_stem().map(|n| n.to_string_lossy()).unwrap_or_default();
            return delete_week(&c, &name, home, values, devices).map(Ok);
        }
        Some(f) if (0..crate::db::HISTORY_FORMAT).contains(&f) => {}
        Some(f) => return Ok(Err(not_deleted(path, f))),
    }
    let tables = crate::db::upgrade::table_names(&c, "main").map_err(e)?;
    let tx = c.unchecked_transaction().map_err(e)?;
    let mut n = 0;
    for table in ["sample", "state_change"] {
        if tables.contains(table) {
            n += tx
                .execute(
                    &format!("DELETE FROM {table} WHERE value_id IN (SELECT value FROM json_each(?1))"),
                    [values],
                )
                .map_err(e)?;
        }
    }
    if tables.contains("activity") {
        n += tx
            .execute(
                "DELETE FROM activity WHERE device IN (SELECT value FROM json_each(?1))",
                [devices],
            )
            .map_err(e)?;
        n += if tx.prepare("SELECT home FROM activity LIMIT 0").is_ok() {
            tx.execute(
                "DELETE FROM activity WHERE home = ?1 OR (home IS NULL AND ?1 = ?2)
                   OR (what = 'command' AND data LIKE '%\"asked_in\"%' AND json_extract(data, '$.asked_in') = ?1)",
                params![home, crate::model::FIRST_HOME],
            )
            .map_err(e)?
        } else if home == crate::model::FIRST_HOME {
            tx.execute("DELETE FROM activity", []).map_err(e)?
        } else {
            0
        };
    }
    tx.commit().map_err(e)?;
    drop(c);
    Ok(Ok(n))
}

/// What a deletion from a week's file of a newer or an unknown format
/// answers: its layout is not known here, so nothing in it is deleted.
pub fn not_deleted(path: &std::path::Path, format: i64) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    format!(
        "history/{name} is at a format this version of HomeSM does not know ({format}), so nothing in it was deleted; a newer version can delete it"
    )
}

/// Days of hourly rows one call of a home's history being deleted takes
/// from `stats.db`: 720 rows of each of its values.
pub const DELETE_DAYS: i64 = 30;
/// Days of 5-minute rows one such call takes: 288 rows of each value,
/// fewer than a call of hourly rows takes.
pub const DELETE_FIVE_DAYS: i64 = 1;

/// The days of a week's history file by its name (`2026-W45`), each its
/// first and last moment: a home's history is deleted a day a call.
pub fn days_of_week(name: &str) -> Vec<(i64, i64)> {
    let Some((start, end)) = crate::db::week_of_file(std::path::Path::new(&format!("{name}.db"))) else {
        return Vec::new();
    };
    (0..7)
        .map(|k| start + k * DAY)
        .filter(|first| *first <= end)
        .map(|first| (first, (first + DAY - 1).min(end)))
        .collect()
}

/// The runs of a statistics table's buckets `lo` to `hi` that a home's
/// history being deleted takes a call each: [`DELETE_DAYS`] of hourly
/// rows, [`DELETE_FIVE_DAYS`] of 5-minute rows.
pub fn stat_chunks(table: &str, (lo, hi): (i64, i64)) -> Vec<(i64, i64)> {
    let (_, len) = stat_bucket(table);
    let days = if table == "stat_hour" {
        DELETE_DAYS
    } else {
        DELETE_FIVE_DAYS
    };
    let step = (days * DAY / len).max(1);
    let mut out = Vec::new();
    let mut from = lo;
    while from <= hi {
        let to = from.saturating_add(step - 1).min(hi);
        out.push((from, to));
        match to.checked_add(1) {
            Some(next) => from = next,
            None => break,
        }
    }
    out
}

/// The first and the last bucket a statistics table holds (two seeks):
/// none for an empty table.
pub(crate) fn stat_span_sql(table: &str) -> String {
    let (col, _) = stat_bucket(table);
    format!("SELECT (SELECT min({col}) FROM {table}), (SELECT max({col}) FROM {table})")
}

/// The first and the last bucket of a statistics table ([`stat_span_sql`]).
pub fn stat_span(stats: &rusqlite::Connection, table: &str) -> Result<Option<(i64, i64)>, String> {
    stats
        .query_row(&stat_span_sql(table), [], |r| {
            Ok(r.get::<_, Option<i64>>(0)?.zip(r.get::<_, Option<i64>>(1)?))
        })
        .map_err(|e| e.to_string())
}

/// The rows of the values in the JSON list `?3` in the buckets `?1` to `?2`
/// of a statistics table: one seek of each value in each bucket, so that
/// no other value's rows are read.
pub(crate) fn delete_stats_sql(table: &str) -> String {
    let (col, _) = stat_bucket(table);
    format!(
        "DELETE FROM {table} WHERE {col} IN {} AND value_id IN (SELECT value FROM json_each(?3))",
        buckets("?1", "?2")
    )
}

/// Deletes the rows of `values` (a JSON list) in the buckets `lo` to `hi`
/// of a statistics table: one call of a home's history being deleted.
pub fn delete_stats(
    stats: &rusqlite::Connection,
    table: &str,
    (lo, hi): (i64, i64),
    values: &str,
) -> Result<usize, String> {
    stats
        .prepare_cached(&delete_stats_sql(table))
        .and_then(|mut st| st.execute(params![lo, hi, values]))
        .map_err(|e| e.to_string())
}

/// The pointers in `stat_run` of the values in the JSON list `?1`.
pub(crate) const DELETE_RUNS_SQL: &str =
    "DELETE FROM stat_run WHERE value_id IN (SELECT value FROM json_each(?1))";

fn row(value_id: i64, kind: StatKind, a: &Acc) -> StatRow {
    match kind {
        StatKind::Measurement => StatRow {
            value_id,
            start: a.start,
            mean: Some(a.sum / a.n.max(1) as f64),
            min: Some(a.min),
            max: Some(a.max),
            sum: None,
            last: Some(a.last),
            n: Some(i64::from(a.n)),
            flags: a.flags,
            high: None,
        },
        StatKind::Total(_) => StatRow {
            value_id,
            start: a.start,
            mean: None,
            min: None,
            max: None,
            sum: Some(a.sum),
            last: Some(a.last),
            n: Some(i64::from(a.n)),
            flags: a.flags,
            high: (a.base > a.last).then_some(a.base),
        },
        StatKind::Net(_) => StatRow {
            value_id,
            start: a.start,
            mean: None,
            min: None,
            max: None,
            sum: Some(a.sum),
            last: Some(a.last),
            n: Some(i64::from(a.n)),
            flags: a.flags,
            high: None,
        },
    }
}

/// What a batch writes: taken from the history ([`History::take`]).
#[derive(Debug, Clone, Default)]
pub struct Pending {
    samples: Vec<(i64, i64, Option<f64>)>,
    states: Vec<(i64, i64, i64, Option<i64>)>,
    activity: Vec<ActivityRow>,
    stats: Vec<(bool, StatRow)>,
    /// The runs of totals at the end of their 5-minute rows in `stats`.
    runs: Vec<Run>,
    /// Hourly time on, added to what the hour has.
    on_time: Vec<StatRow>,
}

impl Pending {
    /// A batch of summaries alone, for a test.
    #[cfg(test)]
    pub(crate) fn of_stats(stats: Vec<(bool, StatRow)>) -> Pending {
        Pending {
            stats,
            ..Pending::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
            && self.states.is_empty()
            && self.activity.is_empty()
            && self.stats.is_empty()
            && self.runs.is_empty()
            && self.on_time.is_empty()
    }

    /// Only the summaries, runs and time on.
    #[cfg(test)]
    fn stats_only(stats: Vec<(bool, StatRow)>, runs: Vec<Run>, on_time: Vec<StatRow>) -> Pending {
        Pending {
            samples: Vec::new(),
            states: Vec::new(),
            activity: Vec::new(),
            stats,
            runs,
            on_time,
        }
    }

    /// What a failed write did not keep of this batch ([`Write`]): the
    /// readings, state changes and activity entries of the weeks from Monday
    /// `from` on, none without it, and every summary, run and hour of time
    /// on. Cut in place: nothing is copied.
    fn unkept(mut self, from: Option<i64>) -> Pending {
        match from {
            Some(monday) => {
                self.samples.retain(|s| week_of(s.1) >= monday);
                self.states.retain(|s| week_of(s.1) >= monday);
                self.activity.retain(|a| week_of(a.t) >= monday);
            }
            None => {
                self.samples.clear();
                self.states.clear();
                self.activity.clear();
            }
        }
        self
    }
}

/// One week's samples, state changes and activity entries, of a batch.
type Week<'a> = (
    Vec<&'a (i64, i64, Option<f64>)>,
    Vec<&'a (i64, i64, i64, Option<i64>)>,
    Vec<&'a ActivityRow>,
);

/// Writes one week's file in one transaction.
fn write_week(dbs: &mut Dbs, monday: i64, (samples, states, acts): &Week<'_>) -> Result<(), String> {
    let conn = dbs.history(monday * homesm_base::time::DAY + HOUR)?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    {
        // Each row's bucket from its own time, in SQL.
        let mut st = tx
            .prepare_cached(&format!(
                "INSERT OR REPLACE INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3)"
            ))
            .map_err(|e| e.to_string())?;
        for (id, t, v) in samples {
            st.execute(params![id, t, v]).map_err(|e| e.to_string())?;
        }
        let mut st = tx
            .prepare_cached(&format!(
                "INSERT OR REPLACE INTO state_change (b, value_id, t, state, activity)
                 VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3, ?4)"
            ))
            .map_err(|e| e.to_string())?;
        for (id, t, s, a) in states {
            st.execute(params![id, t, s, a]).map_err(|e| e.to_string())?;
        }
        let mut st = tx
            .prepare_cached(&format!(
                "INSERT OR REPLACE INTO activity (id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home, h)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?2 / {ACTIVITY_BUCKET})"
            ))
            .map_err(|e| e.to_string())?;
        for a in acts {
            st.execute(params![
                a.id,
                a.t,
                a.what,
                a.device,
                a.part,
                a.capability,
                a.value,
                a.data,
                a.outcome,
                a.cause_by,
                a.cause_id,
                a.parent,
                a.text,
                a.home
            ])
            .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Whether a statistics row is a total's: no mean, a level. A total's rows
/// say so themselves, stored or not.
fn is_total_row(r: &StatRow) -> bool {
    r.mean.is_none() && r.last.is_some()
}

/// Where a total's newest 5-minute row is (`stat_run.start`) and the run at
/// its end (`run`, none for a row written without one: a gap's share, a
/// row of a batch the core no longer had the time of): set by a row not
/// older than it, and by any row while it is after the clock (`now`, the
/// write's), as a clock that ran ahead and was put right leaves it, which
/// no row of now could replace otherwise. A pointer that is none is older
/// than any row.
const SET_FIVE_POINTER: &str = "INSERT INTO stat_run (value_id, start, run) VALUES (?1, ?2, ?3)
     ON CONFLICT(value_id) DO UPDATE SET start = excluded.start, run = excluded.run
       WHERE stat_run.start IS NULL OR excluded.start >= stat_run.start OR stat_run.start > ?4";
/// Where a total's newest hourly row is (`stat_run.h_start`), by the rule
/// of [`SET_FIVE_POINTER`]; and where its oldest can be (`h_first`): the
/// smaller of it and the row's start, a pointer that is none being larger
/// than any, so it is never after a row written.
const SET_HOUR_POINTER: &str = "INSERT INTO stat_run (value_id, h_start, h_first) VALUES (?1, ?2, ?2)
     ON CONFLICT(value_id) DO UPDATE SET
       h_start = CASE WHEN stat_run.h_start IS NULL OR excluded.h_start >= stat_run.h_start OR stat_run.h_start > ?3
                      THEN excluded.h_start ELSE stat_run.h_start END,
       h_first = min(coalesce(stat_run.h_first, excluded.h_first), excluded.h_first)";
/// Where a total's oldest hourly row can be (`h_first`), lowered to `?2`
/// and nothing else of `stat_run` moved ([`lower_first`]).
pub(crate) const LOWER_FIRST: &str = "INSERT INTO stat_run (value_id, h_first) VALUES (?1, ?2)
     ON CONFLICT(value_id) DO UPDATE SET h_first = min(coalesce(stat_run.h_first, excluded.h_first), excluded.h_first)";

/// Lowers where a total's oldest hourly row can be to an hour written by
/// hand before its rows (an hour a fix spreads into, one brought in from a
/// file), as [`SET_HOUR_POINTER`] keeps `h_first`; the newest rows'
/// pointers and their run stay as they are, so the seeds a start goes on
/// from are the same, and a total with none written keeps none.
pub(crate) fn lower_first(conn: &rusqlite::Connection, value_id: i64, start: i64) -> rusqlite::Result<usize> {
    conn.prepare_cached(LOWER_FIRST)?
        .execute(params![value_id, start])
}

/// The history's write of an hourly row: a row of the same hour is
/// replaced, but for one flagged [`flag::CORRECTED`], which stays as the
/// person's fix wrote it (energy/fixes.rs). The history writes an hour
/// that ended once; it writes a stored hour again only as the hour it goes
/// on from after a start (its rest, or a share of the silence after it),
/// and a fix takes no hour from the history's open one on
/// ([`History::open_hour`]): after a restart, a share of a silence that
/// falls in a corrected hour is all the history leaves out.
pub(crate) const WRITE_HOUR: &str =
    "INSERT INTO stat_hour (d, value_id, start, mean, min, max, sum, last, n, flags, high)
     VALUES (?2 / 86400000, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
     ON CONFLICT(d, value_id, start) DO UPDATE SET mean = excluded.mean, min = excluded.min,
       max = excluded.max, sum = excluded.sum, last = excluded.last, n = excluded.n,
       flags = excluded.flags, high = excluded.high
     WHERE stat_hour.flags & 4096 = 0";

/// Moves a total's pointer in `stat_run` to a row of its written at
/// `start` with no run ([`SET_FIVE_POINTER`], [`SET_HOUR_POINTER`]), as a
/// package's import writes them.
pub(crate) fn set_pointer(
    conn: &rusqlite::Connection,
    hour: bool,
    value_id: i64,
    start: i64,
    now: i64,
) -> rusqlite::Result<usize> {
    if hour {
        conn.prepare_cached(SET_HOUR_POINTER)?
            .execute(params![value_id, start, now])
    } else {
        conn.prepare_cached(SET_FIVE_POINTER)?
            .execute(params![value_id, start, None::<String>, now])
    }
}

/// Writes the summaries, the runs and the time on in one transaction,
/// at `now` by the clock. Every total's row moves its pointers in
/// `stat_run` ([`SET_FIVE_POINTER`], [`SET_HOUR_POINTER`]); a batch is not
/// in the order of its rows' starts.
fn write_stats(
    dbs: &mut Dbs,
    stats: &[(bool, StatRow)],
    runs: &[Run],
    on_time: &[StatRow],
    now: i64,
) -> Result<(), String> {
    let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
    // A total's run belongs to its 5-minute row, the one of its start.
    let run_of: HashMap<(i64, i64), &Run> = runs.iter().map(|r| ((r.value_id, r.start), r)).collect();
    let five = format!(
        "INSERT OR REPLACE INTO stat_5min (q, value_id, start, mean, min, max, sum, last, n, flags, high)
         VALUES (?2 / {FIVE_BUCKET}, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
    );
    for (is_hour, r) in stats {
        // Its bucket from its own start, in SQL; an hour a person
        // corrected stays as the fix wrote it ([`WRITE_HOUR`]).
        tx.prepare_cached(if *is_hour { WRITE_HOUR } else { &five })
            .and_then(|mut st| {
                st.execute(params![
                    r.value_id, r.start, r.mean, r.min, r.max, r.sum, r.last, r.n, r.flags, r.high
                ])
            })
            .map_err(|e| e.to_string())?;
        if !is_total_row(r) {
            continue;
        }
        if *is_hour {
            tx.prepare_cached(SET_HOUR_POINTER)
                .and_then(|mut st| st.execute(params![r.value_id, r.start, now]))
                .map_err(|e| e.to_string())?;
        } else {
            let doc = run_of
                .get(&(r.value_id, r.start))
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| e.to_string())?;
            tx.prepare_cached(SET_FIVE_POINTER)
                .and_then(|mut st| st.execute(params![r.value_id, r.start, doc, now]))
                .map_err(|e| e.to_string())?;
        }
    }
    // Time on is added to what the same hour has: the part of an hour
    // written before (for a backup, or when the core stopped).
    {
        let mut st = tx
            .prepare_cached(&format!(
                "INSERT INTO stat_hour (d, value_id, start, mean, sum) VALUES (?2 / {}, ?1, ?2, ?3, ?4)
                 ON CONFLICT(d, value_id, start) DO UPDATE SET
                   mean = CASE WHEN mean IS NULL THEN excluded.mean WHEN excluded.mean IS NULL THEN mean
                               ELSE (mean * sum + excluded.mean * excluded.sum) / (sum + excluded.sum) END,
                   sum = coalesce(sum, 0) + excluded.sum",
                HOUR_BUCKET
            ))
            .map_err(|e| e.to_string())?;
        for r in on_time {
            st.execute(params![r.value_id, r.start, r.mean, r.sum])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Stored readings of a numeric value, oldest first, at most `limit`.
pub fn read_numbers(
    dbs: &Dbs,
    value_id: i64,
    from: i64,
    to: i64,
    limit: usize,
) -> Result<Vec<(i64, Option<f64>)>, String> {
    let mut out = Vec::new();
    for path in dbs.history_files(from, to) {
        let Some((lo, hi)) = week_buckets(&path, from, to, SAMPLE_BUCKET) else {
            continue;
        };
        let Some(conn) = open_week_read(&path)? else {
            continue;
        };
        let mut st = conn
            .prepare(&range_sql("sample", "v"))
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![lo, hi, value_id, from, to, limit as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            out.push(r);
        }
        if out.len() >= limit {
            out.truncate(limit);
            break;
        }
    }
    Ok(out)
}

/// A value's rows of a week's file's `table` (`sample` or `state_change`,
/// its `col`) in buckets `?1` to `?2`, from `?4` to `?5`, oldest first, at
/// most `?6`: one seek per bucket, in the key's order, so the limit stops
/// the read.
pub(crate) fn range_sql(table: &str, col: &str) -> String {
    format!(
        "SELECT t, {col} FROM {table} WHERE b IN {} AND value_id = ?3 AND t >= ?4 AND t <= ?5 ORDER BY b, t LIMIT ?6",
        buckets("?1", "?2")
    )
}

/// The rows of a week's file's `table` (`sample` or `state_change`, its
/// `col`) in the bucket `?1`: of the values in the JSON list `?2`, one seek
/// of each (`sought`), or all of them. In the key's order (value, then
/// time): an export reads its home's values a bucket at a time
/// ([`Exported`]) and puts each bucket in time order.
pub(crate) fn bucket_sql(table: &str, col: &str, sought: bool) -> String {
    let mut sql = format!("SELECT value_id, t, {col} FROM {table} WHERE b = ?1");
    if sought {
        sql.push_str(" AND value_id IN (SELECT value FROM json_each(?2))");
    }
    sql
}

/// The rows of a statistics table in the bucket `?1`, as a package's line
/// takes them: of the values in the JSON list `?2`, one seek of each
/// (`sought`), or all of them. In the key's order: an export reads its
/// home's values a bucket at a time ([`Exported`]) and puts each bucket in
/// the order of the rows' starts.
pub(crate) fn stat_bucket_sql(table: &str, sought: bool) -> String {
    let (col, _) = stat_bucket(table);
    let mut sql =
        format!("SELECT value_id, start, mean, min, max, sum, last, flags FROM {table} WHERE {col} = ?1");
    if sought {
        sql.push_str(" AND value_id IN (SELECT value FROM json_each(?2))");
    }
    sql
}

/// The catalogue's entry of a value whose readings history stores
/// (`Core::module_readings`): none for a live value and for one the
/// catalogue does not know, which it never stores. Of the others it stores
/// each reading by the type it comes in, whatever the value's kind: a
/// number in `sample`, an on/off or an option in `state_change` (a module
/// may send another type than its value's kind).
pub fn kept(capability: &str, value: &str) -> Option<&'static homesm_base::catalogue::ValueDef> {
    if homesm_base::catalogue::is_live(capability, value) {
        return None;
    }
    homesm_base::catalogue::Catalogue::get()
        .capability(capability)
        .and_then(|c| c.value(value))
}

/// The summaries the statistics writer keeps of a value's numbers, by its
/// catalogue entry (`Core::module_readings`): a total's (true), a
/// measurement's (false), or none.
pub fn summarised(def: &homesm_base::catalogue::ValueDef) -> Option<bool> {
    match def.statistics.as_deref() {
        Some("total" | "net") => Some(true),
        Some("measurement") => Some(false),
        _ => None,
    }
}

/// The values of a home an export (the CSV, a home's package) reads from
/// history, and how. Every value of the home is sought, in every table,
/// whatever the catalogue says of it: the set a move-out deletes
/// (`building::moves::delete_history`), as a value the catalogue does not
/// know, or treats as live, may hold rows that an import or an older
/// version wrote. When the home holds at least half of the installation's
/// values, every row of each bucket is read and those of the home's values
/// are kept: the other homes' rows are then fewer than the seeks would be.
/// Otherwise each value is sought in each bucket, and no other home's row
/// is read.
pub struct Exported {
    /// The home's values.
    pub ids: HashSet<i64>,
    /// Whether whole buckets are read.
    pub whole: bool,
    /// The home's values as a JSON list, with how many it holds: those
    /// sought.
    pub sought: (String, usize),
}

impl Exported {
    /// The home's values among every value of the installation, each with
    /// whether it is the home's.
    pub fn of(values: impl IntoIterator<Item = (i64, bool)>) -> Exported {
        let (mut ids, mut all) = (HashSet::new(), 0);
        for (id, mine) in values {
            all += 1;
            if mine {
                ids.insert(id);
            }
        }
        Exported::lists(ids, all)
    }

    /// The home's values `ids`, of the installation's `all`.
    pub fn lists(ids: HashSet<i64>, all: usize) -> Exported {
        let mut sought: Vec<i64> = ids.iter().copied().collect();
        sought.sort_unstable();
        Exported {
            whole: 2 * sought.len() >= all,
            sought: (json!(sought).to_string(), sought.len()),
            ids,
        }
    }

    /// How every table's buckets are read.
    pub fn reads(&self) -> Reads<'_> {
        if self.ids.is_empty() {
            Reads::Nothing
        } else if self.whole {
            Reads::Whole
        } else {
            Reads::Sought(&self.sought.0, self.sought.1)
        }
    }
}

/// How an export reads a table's buckets ([`Exported::reads`]).
pub enum Reads<'a> {
    /// Every row of each bucket, the home's values' kept.
    Whole,
    /// The values of this JSON list, as many as it holds, one seek of each
    /// in each bucket.
    Sought(&'a str, usize),
    /// None: the home has no value.
    Nothing,
}

impl Reads<'_> {
    /// The statement of a bucket of a week's `table`, its `col`.
    pub fn bucket_sql(&self, table: &str, col: &str) -> Option<String> {
        match self {
            Reads::Whole => Some(bucket_sql(table, col, false)),
            Reads::Sought(..) => Some(bucket_sql(table, col, true)),
            Reads::Nothing => None,
        }
    }

    /// The statement of a bucket of a statistics `table`.
    pub fn stat_bucket_sql(&self, table: &str) -> Option<String> {
        match self {
            Reads::Whole => Some(stat_bucket_sql(table, false)),
            Reads::Sought(..) => Some(stat_bucket_sql(table, true)),
            Reads::Nothing => None,
        }
    }

    /// The seeks a read of one bucket takes: one of each value sought, one
    /// of a whole bucket.
    pub fn seeks(&self) -> usize {
        match self {
            Reads::Whole => 1,
            Reads::Sought(_, n) => *n,
            Reads::Nothing => 0,
        }
    }

    /// The rows of bucket `b` by a statement of these.
    pub fn query<'s>(
        &self,
        st: &'s mut rusqlite::Statement<'_>,
        b: i64,
    ) -> rusqlite::Result<rusqlite::Rows<'s>> {
        match self {
            Reads::Sought(list, _) => st.query(params![b, list]),
            _ => st.query(params![b]),
        }
    }
}

/// A value's newest row of a week's file's `table` in buckets `?1` to
/// `?2` at or before `?4`: the buckets walked down, stopping at the first
/// row.
pub(crate) fn before_sql(table: &str, col: &str) -> String {
    format!(
        "SELECT t, {col} FROM {table} WHERE b IN {} AND value_id = ?3 AND t <= ?4 ORDER BY b DESC, t DESC LIMIT 1",
        buckets("?1", "?2")
    )
}

/// How long after a value's newest report time as the model holds it
/// ([`known_report`]) a stored row of it may still be: a power cut can
/// leave `state.db` a write behind the history. The walk for its newest
/// row starts this much after it ([`walk_from`]).
pub const KNOWN_MARGIN: i64 = HOUR;

/// A value's newest report time as the model holds it, where the walk for
/// its newest stored row starts ([`walk_from`]): when a number last
/// reported, when a state last changed (`since`), or the newest of each it
/// has had when a reading that came late took it back since, as history
/// keeps the newer rows ([`crate::model::Model::ahead`]). None for a value
/// the model does not hold, and for a number that cannot be had now, which
/// keeps the time of its last reading while its empty readings are stored
/// after it.
pub fn known_report(m: &crate::model::Model, key: &crate::model::ValueNames, state: bool) -> Option<i64> {
    let v = m.values.get(key)?;
    let ahead = m.value_ids.get(key).and_then(|id| m.ahead.get(id));
    if state {
        Some(ahead.map_or(v.since, |a| a.1.max(v.since)))
    } else {
        (v.quality != homesm_base::Quality::Unavailable).then(|| ahead.map_or(v.at, |a| a.0.max(v.at)))
    }
}

/// Where the walk for a value's newest row at or before `to` starts: at
/// `to`, or [`KNOWN_MARGIN`] after the value's last report time (`known`)
/// when that is earlier, so that it meets the row within a bucket or two
/// rather than seeking every bucket in between. With no known time, at
/// `to`: the walk clipped to each file's week.
pub fn walk_from(to: i64, known: Option<i64>) -> i64 {
    known.map_or(to, |k| to.min(k.saturating_add(KNOWN_MARGIN)))
}

/// A value's newest row of `table` in a week's file at or before `to`, the
/// buckets walked down from the one of `from` ([`walk_from`]): none when the
/// file has none there, starts after `from`, or is not at the current
/// format.
fn week_before<T: rusqlite::types::FromSql>(
    path: &std::path::Path,
    table: &str,
    col: &str,
    value_id: i64,
    (from, to): (i64, i64),
) -> Option<(i64, T)> {
    let (lo, hi) = week_buckets(path, i64::MIN, from.min(to), SAMPLE_BUCKET)?;
    let conn = open_week_read(path).ok()??;
    conn.query_row(&before_sql(table, col), params![lo, hi, value_id, to], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .ok()
}

/// A value's newest row of `table` at or before `to` in `files` (oldest
/// first), walked from the newest file down from the bucket of `from`, the
/// files that start after it skipped, stopping at the first row found: a
/// file holds only its own week's rows.
fn newest_in<T: rusqlite::types::FromSql>(
    files: &[std::path::PathBuf],
    table: &str,
    col: &str,
    value_id: i64,
    (from, to): (i64, i64),
) -> Option<(i64, T)> {
    files
        .iter()
        .rev()
        .find_map(|path| week_before(path, table, col, value_id, (from, to)))
}

/// Stored readings of a numeric value read straight from the files, on the
/// calling thread, for the rule engine's history expressions (small ranges).
pub fn read_numbers_direct(
    data_dir: &std::path::Path,
    value_id: i64,
    from: i64,
    to: i64,
    limit: usize,
) -> Vec<(i64, Option<f64>)> {
    let mut out = Vec::new();
    let mut t = from - 7 * homesm_base::time::DAY;
    let mut seen = Vec::new();
    while t <= to + 7 * homesm_base::time::DAY {
        let name = crate::db::week_name(t);
        t += homesm_base::time::DAY;
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        let path = data_dir.join("history").join(format!("{name}.db"));
        if !path.exists() {
            continue;
        }
        let Some((lo, hi)) = week_buckets(&path, from, to, SAMPLE_BUCKET) else {
            continue;
        };
        let Ok(Some(conn)) = open_week_read(&path) else {
            continue;
        };
        let Ok(mut st) = conn.prepare(&range_sql("sample", "v")) else {
            continue;
        };
        let Ok(rows) = st.query_map(params![lo, hi, value_id, from, to, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
        }) else {
            continue;
        };
        out.extend(rows.flatten());
        if out.len() >= limit {
            out.truncate(limit);
            break;
        }
    }
    out
}

/// A value's readings from `from` to `to` for a reader off the database
/// thread that reads the files itself (a rule's history figure): what is
/// not written yet is taken first, then the files are read, and each
/// reading is kept once ([`held_once`]). A batch being written stays in
/// memory until it is in the files, so it is never missed; at most `limit`
/// from the files.
pub fn read_numbers_held(
    data_dir: &std::path::Path,
    history: &std::sync::Mutex<History>,
    value_id: i64,
    (from, to): (i64, i64),
    limit: usize,
) -> Vec<(i64, Option<f64>)> {
    let held = crate::core::lock(history).unwritten_numbers(value_id, from, to);
    held_once(read_numbers_direct(data_dir, value_id, from, to, limit), held)
}

/// Rows read from the files, then those taken from memory before the read
/// that the files do not hold: each time once, the stored row first. A row
/// taken from memory may be in the files by the time they are read.
pub fn held_once<T>(mut stored: Vec<(i64, T)>, held: Vec<(i64, T)>) -> Vec<(i64, T)> {
    let mut seen: HashSet<i64> = stored.iter().map(|r| r.0).collect();
    stored.extend(held.into_iter().filter(|r| seen.insert(r.0)));
    stored
}

/// The history files that may hold `from` to `to`, oldest first, that exist.
fn files_direct(data_dir: &std::path::Path, from: i64, to: i64) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut t = from - 7 * homesm_base::time::DAY;
    while t <= to + 7 * homesm_base::time::DAY {
        let path = data_dir
            .join("history")
            .join(format!("{}.db", crate::db::week_name(t)));
        t += homesm_base::time::DAY;
        if !out.contains(&path) && path.exists() {
            out.push(path);
        }
    }
    out
}

/// A state's last stored change before a time, and its changes after it.
pub type StatesRead = (Option<(i64, i64)>, Vec<(i64, i64)>);

/// Stored changes of a state (a boolean as 0 and 1, an option as its
/// place in the part's list) read straight from the files on the calling
/// thread, oldest first: the last one before `from`, found from the
/// state's last change as the model holds it (`known`, [`walk_from`]), then
/// those from `from` to `to`, at most `limit`. For the helpers that count
/// time in a state.
pub fn read_states_direct(
    data_dir: &std::path::Path,
    value_id: i64,
    from: i64,
    to: i64,
    limit: usize,
    known: Option<i64>,
) -> StatesRead {
    let files = files_direct(data_dir, from - 14 * homesm_base::time::DAY, to);
    let before_to = from.saturating_sub(1);
    let before = newest_in(
        &files,
        "state_change",
        "state",
        value_id,
        (walk_from(before_to, known), before_to),
    );
    let mut out = Vec::new();
    for path in &files {
        if out.len() >= limit {
            continue;
        }
        let Some((lo, hi)) = week_buckets(path, from, to, SAMPLE_BUCKET) else {
            continue;
        };
        let Ok(Some(conn)) = open_week_read(path) else {
            continue;
        };
        let Ok(mut st) = conn.prepare(&range_sql("state_change", "state")) else {
            continue;
        };
        let Ok(rows) = st.query_map(params![lo, hi, value_id, from, to, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        }) else {
            continue;
        };
        out.extend(rows.flatten());
    }
    out.sort_by_key(|x| x.0);
    out.truncate(limit);
    (before, out)
}

/// The last stored reading of a numeric value before `t`, found from its
/// last report time as the model holds it (`known`, [`walk_from`]).
pub fn read_number_before(
    dbs: &Dbs,
    value_id: i64,
    t: i64,
    known: Option<i64>,
) -> Option<(i64, Option<f64>)> {
    let to = t.saturating_sub(1);
    newest_in(
        &dbs.history_files(t - 14 * homesm_base::time::DAY, t),
        "sample",
        "v",
        value_id,
        (walk_from(to, known), to),
    )
}

pub fn read_states(
    dbs: &Dbs,
    value_id: i64,
    from: i64,
    to: i64,
    limit: usize,
) -> Result<Vec<(i64, i64)>, String> {
    let mut out = Vec::new();
    for path in dbs.history_files(from, to) {
        let Some((lo, hi)) = week_buckets(&path, from, to, SAMPLE_BUCKET) else {
            continue;
        };
        let Some(conn) = open_week_read(&path)? else {
            continue;
        };
        let mut st = conn
            .prepare(&range_sql("state_change", "state"))
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![lo, hi, value_id, from, to, limit as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            out.push(r);
        }
    }
    out.truncate(limit);
    Ok(out)
}

/// The last state of a value before `t`, so a graph starts with it, found
/// from its last change as the model holds it (`known`, [`walk_from`]).
pub fn read_state_before(dbs: &Dbs, value_id: i64, t: i64, known: Option<i64>) -> Option<(i64, i64)> {
    let to = t.saturating_sub(1);
    newest_in(
        &dbs.history_files(t - 14 * homesm_base::time::DAY, t),
        "state_change",
        "state",
        value_id,
        (walk_from(to, known), to),
    )
}

/// The columns of a statistics row, as [`stat_row`] reads them.
const STAT_COLUMNS: &str = "start, mean, min, max, sum, last, n, flags, high";

/// A statistics table's bucket column and the length of its buckets.
pub(crate) fn stat_bucket(table: &str) -> (&'static str, i64) {
    if table == "stat_hour" {
        ("d", HOUR_BUCKET)
    } else {
        ("q", FIVE_BUCKET)
    }
}

pub(crate) fn stat_row(value_id: i64, r: &rusqlite::Row) -> rusqlite::Result<StatRow> {
    Ok(StatRow {
        value_id,
        start: r.get(0)?,
        mean: r.get(1)?,
        min: r.get(2)?,
        max: r.get(3)?,
        sum: r.get(4)?,
        last: r.get(5)?,
        n: r.get(6)?,
        flags: r.get::<_, Option<u32>>(7)?.unwrap_or(0),
        high: r.get(8)?,
    })
}

/// Where 5-minute rows begin at `now`: those that start before are
/// deleted by the hourly purge ([`crate::KEEP_HISTORY_MS`]), and hourly
/// rows stand for them. A whole hour, so that the switch is at an hour.
pub fn five_min_kept_from(now: i64) -> i64 {
    let t = now - crate::KEEP_HISTORY_MS;
    t + (HOUR - t.rem_euclid(HOUR)) % HOUR
}

/// Statistics rows read for a series.
#[derive(Debug, Default)]
pub struct StatsRead {
    pub rows: Vec<StatRow>,
    /// For 5-minute rows asked for further back than they are kept: the
    /// rows before this time are hourly.
    pub hourly_before: Option<i64>,
}

/// A value's rows of a statistics table (`stat_hour` or `stat_5min`) in
/// buckets `?1` to `?2` of those the table holds, that start from `?4` to
/// `?5`, oldest first, at most `?6`: one seek per bucket, in the key's
/// order, so the limit stops the read.
pub(crate) fn stats_range_sql(table: &str) -> String {
    let (col, _) = stat_bucket(table);
    format!(
        "SELECT {STAT_COLUMNS} FROM {table} WHERE {col} IN {} AND value_id = ?3
           AND start >= ?4 AND start <= ?5 ORDER BY {col}, start LIMIT ?6",
        buckets_within(table, col, "?1", "?2")
    )
}

/// A value's statistics rows that start from `from` to `to`, oldest first,
/// at most `limit`: hourly, or 5-minute, where hourly rows stand for the
/// 5-minute rows older than they are kept ([`five_min_kept_from`]).
pub fn read_stats(
    dbs: &Dbs,
    value_id: i64,
    from: i64,
    to: i64,
    hour: bool,
    limit: usize,
) -> Result<StatsRead, String> {
    read_stats_at(
        dbs,
        value_id,
        (from, to),
        hour,
        limit,
        homesm_base::time::now_ms(),
    )
}

/// [`read_stats`] at `now` by the clock.
pub(crate) fn read_stats_at(
    dbs: &Dbs,
    value_id: i64,
    (from, to): (i64, i64),
    hour: bool,
    limit: usize,
    now: i64,
) -> Result<StatsRead, String> {
    let read = |table: &str, from: i64, to: i64, limit: usize| -> Result<Vec<StatRow>, String> {
        if from > to {
            return Ok(Vec::new());
        }
        let (_, len) = stat_bucket(table);
        let mut st = dbs
            .stats
            .prepare_cached(&stats_range_sql(table))
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(
                params![from / len, to / len, value_id, from, to, limit as i64],
                |r| stat_row(value_id, r),
            )
            .map_err(|e| e.to_string())?;
        Ok(rows.flatten().collect())
    };
    if hour {
        return Ok(StatsRead {
            rows: read("stat_hour", from, to, limit)?,
            hourly_before: None,
        });
    }
    let kept = five_min_kept_from(now);
    if from >= kept {
        return Ok(StatsRead {
            rows: read("stat_5min", from, to, limit)?,
            hourly_before: None,
        });
    }
    let mut rows = read("stat_hour", from, to.min(kept - 1), limit)?;
    if to >= kept && rows.len() < limit {
        rows.extend(read("stat_5min", kept, to, limit - rows.len())?);
    }
    Ok(StatsRead {
        rows,
        hourly_before: Some(kept),
    })
}

/// The hourly rows of the values in the JSON list `?3` that start from `?4`
/// to `?5`, in the days `?1` to `?2` that `stat_hour` holds: one seek per
/// day and value, in no order of its own.
pub(crate) fn hours_sql() -> String {
    format!(
        "SELECT {STAT_COLUMNS}, value_id FROM stat_hour
         WHERE d IN {} AND value_id IN (SELECT value FROM json_each(?3)) AND start >= ?4 AND start <= ?5",
        buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// The hourly rows of `values` that start from `from` to `to`, by value,
/// each value's oldest first and at most `limit` of them, as [`read_stats`]
/// reads one value's: one statement for them all. Every value is in the
/// answer, one with no rows with none.
///
/// The rows come a day at a time, the values in turn within each day, so
/// each value's list is given at its first row the room of an hour of
/// every day from that row's to the last asked for (at most `limit`), and
/// keeps only what it holds at the end: lists that grew by turns would be
/// copied again and again, and their new room faulted in each time, which
/// took more than SQLite's own work (`measure_energys_hours`).
pub fn read_hours(
    dbs: &Dbs,
    values: &[i64],
    from: i64,
    to: i64,
    limit: usize,
) -> Result<HashMap<i64, Vec<StatRow>>, String> {
    read_hours_on(&dbs.stats, values, from, to, limit)
}

/// [`read_hours`] on a connection to `stats.db`: the writer's, or one opened
/// with [`crate::db::open_read`] off its thread (the day rollup's reads,
/// energy/days.rs).
pub fn read_hours_on(
    stats: &rusqlite::Connection,
    values: &[i64],
    from: i64,
    to: i64,
    limit: usize,
) -> Result<HashMap<i64, Vec<StatRow>>, String> {
    let mut out: HashMap<i64, Vec<StatRow>> = values.iter().map(|v| (*v, Vec::new())).collect();
    if values.is_empty() || from > to {
        return Ok(out);
    }
    let list = serde_json::to_string(values).map_err(|e| e.to_string())?;
    let mut st = stats.prepare_cached(&hours_sql()).map_err(|e| e.to_string())?;
    let rows = st
        .query_map(
            params![from / HOUR_BUCKET, to / HOUR_BUCKET, list, from, to],
            |r| {
                let v: i64 = r.get(9)?;
                Ok((v, stat_row(v, r)?))
            },
        )
        .map_err(|e| e.to_string())?;
    let last_day = to / HOUR_BUCKET;
    for (v, r) in rows.flatten() {
        let list = out.entry(v).or_default();
        if list.capacity() == 0 {
            let days = usize::try_from(last_day - r.start / HOUR_BUCKET + 1).unwrap_or(1);
            list.reserve_exact(days.saturating_mul(24).min(limit.max(1)));
        }
        list.push(r);
    }
    for rows in out.values_mut() {
        rows.sort_by_key(|r| r.start);
        rows.truncate(limit);
        rows.shrink_to_fit();
    }
    Ok(out)
}

/// What is not written yet of a value's periods of one length: those that
/// ended, in the order they ended, and the one that runs.
#[derive(Debug, Clone, Default)]
pub struct Unwritten {
    pub ended: Vec<StatRow>,
    pub running: Option<StatRow>,
}

/// A series' rows of a value from `from` to `to` as the core holds them:
/// those `stats.db` holds (`read`, of `hour`'s periods), each replaced by
/// what is not written yet of its period (`asked`, [`History::unwritten`]).
/// Where hourly rows stand for 5-minute ones (before `hourly_before`), the
/// hours not written yet (`hours`) stand for them too, and no 5-minute
/// period is put there. The periods that ended count from `from`, the one
/// that runs from the period before it, which runs into `from`. At most
/// `limit`, oldest first: as `GET /energy` takes them, so a newer period is
/// never given without the ones before it that a reading after a gap
/// ended.
pub fn series_rows(
    read: StatsRead,
    asked: Unwritten,
    hours: Unwritten,
    (from, to): (i64, i64),
    hour: bool,
    limit: usize,
) -> StatsRead {
    let mut rows: std::collections::BTreeMap<i64, StatRow> =
        read.rows.into_iter().map(|r| (r.start, r)).collect();
    let mut put = |u: Unwritten, len: i64, here: &dyn Fn(i64) -> bool| {
        let newer = u
            .ended
            .into_iter()
            .filter(|r| r.start >= from && r.start <= to)
            .chain(u.running.filter(|r| r.start >= from - len && r.start <= to));
        for r in newer.filter(|r| here(r.start)) {
            rows.insert(r.start, r);
        }
    };
    match read.hourly_before {
        Some(kept) if !hour => {
            put(hours, HOUR, &|start| start < kept);
            put(asked, FIVE_MIN, &|start| start >= kept);
        }
        _ => put(asked, if hour { HOUR } else { FIVE_MIN }, &|_| true),
    }
    StatsRead {
        rows: rows.into_values().take(limit).collect(),
        hourly_before: read.hourly_before,
    }
}

/// A series' rows of a value as the core holds them ([`series_rows`]), read
/// on the database thread: the stored rows and what is not written yet
/// together, so a batch being written is in one of them, never in neither
/// or both.
pub fn read_series(
    dbs: &Dbs,
    history: &std::sync::Mutex<History>,
    value_id: i64,
    (from, to): (i64, i64),
    hour: bool,
    limit: usize,
) -> Result<StatsRead, String> {
    let read = read_stats(dbs, value_id, from, to, hour, limit)?;
    let h = crate::core::lock(history);
    Ok(series_rows(
        read,
        h.unwritten(value_id, hour),
        h.unwritten(value_id, true),
        (from, to),
        hour,
        limit,
    ))
}

/// A value's readings from `from` to `to` as the core holds them, read on
/// the database thread: the reading before `from` (at `from`, found from
/// the value's last report time as the model holds it, `known`), those in
/// the files and those not written yet together, so a batch being written
/// is in one of them, never in neither or both.
pub fn read_raw_numbers(
    dbs: &Dbs,
    history: &std::sync::Mutex<History>,
    value_id: i64,
    (from, to): (i64, i64),
    limit: usize,
    known: Option<i64>,
) -> Result<Vec<(i64, Option<f64>)>, String> {
    let mut rows = Vec::new();
    if let Some(before) = read_number_before(dbs, value_id, from, known) {
        rows.push((from, before.1));
    }
    rows.extend(read_numbers(dbs, value_id, from, to, limit)?);
    rows.extend(crate::core::lock(history).unwritten_numbers(value_id, from, to));
    rows.sort_by_key(|r| r.0);
    rows.dedup_by_key(|r| r.0);
    rows.truncate(limit);
    Ok(rows)
}

/// A value's state changes from `from` to `to` as the core holds them, read
/// on the database thread as [`read_raw_numbers`]: the state before `from`
/// (at `from`, found from its last change as the model holds it, `known`),
/// those in the files and those not written yet.
pub fn read_raw_states(
    dbs: &Dbs,
    history: &std::sync::Mutex<History>,
    value_id: i64,
    (from, to): (i64, i64),
    limit: usize,
    known: Option<i64>,
) -> Result<Vec<(i64, i64)>, String> {
    let mut rows = Vec::new();
    if let Some(before) = read_state_before(dbs, value_id, from, known) {
        rows.push((from, before.1));
    }
    rows.extend(read_states(dbs, value_id, from, to, limit)?);
    rows.extend(crate::core::lock(history).unwritten_states(value_id, from, to));
    rows.sort_by_key(|r| r.0);
    rows.truncate(limit);
    Ok(rows)
}

/// The newest stored rows of these totals for [`History::seed`] at start,
/// found where `stat_run` says each total's newest rows are: the hourly row
/// it names, the 5-minute rows of the hour of the one it names up to and
/// including that one, and the run stored with it. The pointers follow the
/// rows last written, so a row a clock that ran ahead left in the tables
/// seeds nothing once real time passes it. A pointer after the clock (that
/// clock, not yet passed) is none: the newest rows by the clock are found
/// by walking the buckets down from the clock's, and go on with no run. A
/// total with no row in `stat_run` is new.
pub fn read_seeds(dbs: &Dbs, values: &[i64]) -> Result<Seeds, String> {
    read_seeds_at(&dbs.stats, values, homesm_base::time::now_ms())
}

/// The statements of [`read_seeds`]: a total's pointers in `stat_run`; the
/// hourly row they name (`d`, the value, its start); a walk down the
/// buckets the table holds, `?1` to `?2`, for the newest hourly row and the
/// newest 5-minute start of the value `?3` at or before `?4`; and the
/// 5-minute rows of the value in the buckets `?1` to `?2` from `?4` to
/// `?5`, oldest first.
pub(crate) fn seeds_sql() -> [String; 5] {
    let walk = |table: &str, col: &str, what: &str| {
        format!(
            "SELECT {what} FROM {table} WHERE {col} IN {} AND value_id = ?3 AND start <= ?4
             ORDER BY {col} DESC, start DESC LIMIT 1",
            buckets_within(table, col, "?1", "?2")
        )
    };
    [
        "SELECT start, run, h_start FROM stat_run WHERE value_id = ?1".to_owned(),
        format!("SELECT {STAT_COLUMNS} FROM stat_hour WHERE d = ?1 AND value_id = ?2 AND start = ?3"),
        walk("stat_hour", "d", STAT_COLUMNS),
        walk("stat_5min", "q", "start"),
        format!(
            "SELECT {STAT_COLUMNS} FROM stat_5min WHERE q IN {} AND value_id = ?3 AND start >= ?4 AND start <= ?5
             ORDER BY q, start",
            buckets("?1", "?2")
        ),
    ]
}

/// [`read_seeds`] at `now` by the clock.
pub(crate) fn read_seeds_at(stats: &rusqlite::Connection, values: &[i64], now: i64) -> Result<Seeds, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut out = Seeds {
        started: now,
        ..Seeds::default()
    };
    let [pointers, hour_at, hour_walk, five_walk, fives_of_hour] = seeds_sql();
    let mut pointers = stats.prepare_cached(&pointers).map_err(e)?;
    let mut hour_at = stats.prepare_cached(&hour_at).map_err(e)?;
    let mut hour_walk = stats.prepare_cached(&hour_walk).map_err(e)?;
    let mut five_walk = stats.prepare_cached(&five_walk).map_err(e)?;
    let mut fives_of_hour = stats.prepare_cached(&fives_of_hour).map_err(e)?;
    for &v in values {
        let Some((start, run, h_start)) = pointers
            .query_row([v], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })
            .optional()
            .map_err(e)?
        else {
            continue;
        };
        let hour = match h_start {
            Some(h) if h <= now => hour_at
                .query_row(params![h / HOUR_BUCKET, v, h], |r| stat_row(v, r))
                .optional(),
            Some(_) => hour_walk
                .query_row(params![i64::MIN, now / HOUR_BUCKET, v, now], |r| stat_row(v, r))
                .optional(),
            None => Ok(None),
        }
        .map_err(e)?;
        out.rows.extend(hour.map(|r| (true, r)));
        let five = match start {
            Some(s) if s <= now => Some(s),
            Some(_) => five_walk
                .query_row(params![i64::MIN, now / FIVE_BUCKET, v, now], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()
                .map_err(e)?,
            None => None,
        };
        if let Some(s) = five {
            let hour = s - s.rem_euclid(HOUR);
            let rows = fives_of_hour
                .query_map(params![hour / FIVE_BUCKET, s / FIVE_BUCKET, v, hour, s], |r| {
                    stat_row(v, r)
                })
                .map_err(e)?;
            out.rows.extend(rows.flatten().map(|r| (false, r)));
        }
        // A run that does not read is no run: the rows alone go on.
        if let (Some(s), Some(doc)) = (start.filter(|s| *s <= now), run)
            && let Ok(run) = serde_json::from_str::<Run>(&doc)
        {
            out.runs.push(Run {
                value_id: v,
                start: s,
                ..run
            });
        }
    }
    Ok(out)
}

/// What [`read_seeds`] read from a `stats.db` keyed by value first, before
/// `stat_run` said where the rows are: each total's newest rows by the
/// clock found by a search of the value's. For the upgrade's tests, which
/// read the same seeds through `stat_run` after it.
#[cfg(test)]
pub(crate) fn read_seeds_keyed_by_value(stats: &rusqlite::Connection, values: &[i64], now: i64) -> Seeds {
    let mut out = Seeds {
        started: now,
        ..Seeds::default()
    };
    for (hour, sql) in [
        (
            true,
            format!(
                "SELECT {STAT_COLUMNS} FROM stat_hour WHERE value_id = ?1 AND start <= ?2
                 ORDER BY start DESC LIMIT 1"
            ),
        ),
        (
            false,
            format!(
                "WITH m AS (SELECT max(start) AS s FROM stat_5min WHERE value_id = ?1 AND start <= ?2)
                 SELECT {STAT_COLUMNS} FROM stat_5min, m
                 WHERE value_id = ?1 AND start >= m.s - m.s % {HOUR} AND start <= ?2 ORDER BY start"
            ),
        ),
    ] {
        let mut st = stats.prepare(&sql).unwrap();
        for v in values {
            let rows = st.query_map(params![v, now], |r| stat_row(*v, r)).unwrap();
            out.rows.extend(rows.flatten().map(|r| (hour, r)));
        }
    }
    let mut st = stats
        .prepare("SELECT start, run FROM stat_run WHERE value_id = ?1 AND start <= ?2")
        .unwrap();
    for v in values {
        let run = st
            .query_row(params![v, now], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .ok();
        if let Some((start, doc)) = run
            && let Ok(run) = serde_json::from_str::<Run>(&doc)
        {
            out.runs.push(Run {
                value_id: *v,
                start,
                ..run
            });
        }
    }
    out
}

/// What [`History::seed`] takes of seeds, as text in one order, to compare
/// two reads of them: the rows, and the runs of the newest 5 minutes each
/// goes with (one stored for another row is no run to it).
#[cfg(test)]
pub(crate) fn seeds_used(s: &Seeds) -> String {
    let mut rows: Vec<String> = s.rows.iter().map(|r| format!("{r:?}")).collect();
    rows.sort();
    let newest = |v: i64| {
        s.rows
            .iter()
            .filter(|(hour, r)| !hour && r.value_id == v)
            .map(|(_, r)| r.start)
            .max()
    };
    let mut runs: Vec<String> = s
        .runs
        .iter()
        .filter(|r| newest(r.value_id) == Some(r.start))
        .map(|r| format!("{r:?}"))
        .collect();
    runs.sort();
    format!("{rows:#?}\n{runs:#?}")
}

/// What to look for in the activity log.
#[derive(Debug, Clone, Default)]
pub struct ActivityFilter {
    /// The home whose entries are read.
    pub home: Option<String>,
    /// Each device's home now, for [`ActivityRow::home_now`].
    pub device_homes: HashMap<String, String>,
    /// The devices the common areas share with `home`: of these, the
    /// commands `home` sent are its entries too.
    pub shared: std::collections::HashSet<String>,
    pub device: Option<String>,
    /// The only devices whose entries are read, looked up for every row.
    pub devices: Option<std::collections::HashSet<String>>,
    pub rule: Option<String>,
    pub person: Option<String>,
}

impl ActivityFilter {
    pub fn matches(&self, a: &ActivityRow) -> bool {
        if let Some(h) = &self.home
            && a.home_now(|d| self.device_homes.get(d).map(String::as_str)) != h
            && !(a.device.as_ref().is_some_and(|d| self.shared.contains(d)) && a.asked_in(h))
        {
            return false;
        }
        if let Some(d) = &self.device
            && a.device.as_deref() != Some(d)
        {
            return false;
        }
        if let Some(ds) = &self.devices
            && !a.device.as_ref().is_some_and(|d| ds.contains(d))
        {
            return false;
        }
        if let Some(r) = &self.rule
            && !(a.cause_id.as_deref() == Some(r.as_str()) && a.cause_by.as_deref() == Some("rule"))
            && !(a.what == "rule_run" && a.value.as_deref() == Some(r.as_str()))
        {
            return false;
        }
        if let Some(p) = &self.person
            && !(a.cause_by.as_deref() == Some("person") && a.cause_id.as_deref() == Some(p.as_str()))
        {
            return false;
        }
        true
    }
}

/// The columns of an activity entry, as [`read_activity`] reads them.
const ACTIVITY_COLUMNS: &str =
    "id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home";
/// Entries read from one week's file at most, newest first.
const ACTIVITY_PAGE: i64 = 2_000;

/// A week's file's entries with ids below `?1`, newest first: the rowid
/// walked down.
pub(crate) fn activity_sql() -> String {
    format!("SELECT {ACTIVITY_COLUMNS} FROM activity WHERE id < ?1 ORDER BY id DESC LIMIT {ACTIVITY_PAGE}")
}

/// A week's file's entries of the device `?3` with ids below `?4`, newest
/// first: its hours `?2` down to `?1` walked, one seek of
/// `activity_by_device` each. An id is its time in milliseconds times 1000
/// and a sequence, so an hour's entries, and the hours, are in the order of
/// their ids.
pub(crate) fn device_activity_sql() -> String {
    format!(
        "SELECT {ACTIVITY_COLUMNS} FROM activity WHERE h IN {} AND device = ?3 AND id < ?4
         ORDER BY h DESC, id DESC LIMIT {ACTIVITY_PAGE}",
        buckets("?1", "?2")
    )
}

/// Stored activity entries with ids below `before`, newest first.
pub fn read_activity(
    dbs: &Dbs,
    filter: &ActivityFilter,
    before: i64,
    limit: usize,
    now: i64,
) -> Result<Vec<ActivityRow>, String> {
    let mut out = Vec::new();
    let mut files = dbs.history_files(now - 400 * homesm_base::time::DAY, now);
    files.reverse();
    // The newest moment an entry with an id below `before` can be of.
    let newest = before.saturating_sub(1) / 1000;
    for path in files {
        let (sql, args): (String, Vec<rusqlite::types::Value>) = match &filter.device {
            Some(d) => {
                let Some((lo, hi)) = week_buckets(&path, i64::MIN, newest, ACTIVITY_BUCKET) else {
                    continue;
                };
                (
                    device_activity_sql(),
                    vec![lo.into(), hi.into(), d.clone().into(), before.into()],
                )
            }
            None => (activity_sql(), vec![before.into()]),
        };
        let Some(conn) = open_week_read(&path)? else {
            continue;
        };
        let mut st = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = st
            .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok(ActivityRow {
                    id: r.get(0)?,
                    t: r.get(1)?,
                    what: r.get(2)?,
                    device: r.get(3)?,
                    part: r.get(4)?,
                    capability: r.get(5)?,
                    value: r.get(6)?,
                    data: r.get(7)?,
                    outcome: r.get(8)?,
                    cause_by: r.get(9)?,
                    cause_id: r.get(10)?,
                    parent: r.get(11)?,
                    text: r.get(12)?,
                    home: r.get(13)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            if filter.matches(&r) {
                out.push(r);
                if out.len() >= limit {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod flush_tests;

#[cfg(test)]
mod wear_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A week written before homes, with no table of readings: upgraded at
    /// start, its entries are the first home's, and it is written again at
    /// the current format.
    #[tokio::test(flavor = "current_thread")]
    async fn a_week_from_before_homes_is_the_first_homes() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let now = homesm_base::time::now_ms();
        let path = dir
            .join("history")
            .join(format!("{}.db", crate::db::week_name(now)));
        {
            let c = rusqlite::Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE activity (
                    id INTEGER PRIMARY KEY, t INTEGER NOT NULL, what TEXT NOT NULL,
                    device TEXT, part TEXT, capability TEXT, value TEXT, data TEXT,
                    outcome TEXT, cause_by TEXT, cause_id TEXT, parent TEXT, text TEXT);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta (key, value) VALUES ('format', '1');",
            )
            .unwrap();
            c.execute(
                "INSERT INTO activity (id, t, what, device) VALUES (?1, ?2, 'change', 'd_lamp')",
                params![now * 1000, now],
            )
            .unwrap();
        }
        let db = crate::db::Db::open(&dir).unwrap();
        let read = |home: &str| {
            let f = ActivityFilter {
                home: Some(home.to_owned()),
                ..Default::default()
            };
            db.call(move |dbs| read_activity(dbs, &f, i64::MAX, 10, now))
        };
        assert_eq!(read("p_home").await.unwrap().len(), 1);
        assert!(read("p_flat").await.unwrap().is_empty());
        // Written again: the old entry stays the first home's.
        let format = db
            .call(move |dbs| {
                let c = dbs.history(now)?;
                c.execute(
                    &format!(
                        "INSERT INTO sample (b, value_id, t, v) VALUES (?1 / {SAMPLE_BUCKET}, 1, ?1, 2.0)"
                    ),
                    params![now],
                )
                .map_err(|e| e.to_string())?;
                c.query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        assert_eq!(format, crate::db::HISTORY_FORMAT.to_string());
        assert_eq!(read("p_home").await.unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A flush that fails gives back what it did not write; put back, it is
    /// written by the next flush, an activity entry included, and nothing
    /// written twice.
    #[tokio::test(flavor = "current_thread")]
    async fn what_a_failed_flush_did_not_write_is_written_by_the_next() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let now = homesm_base::time::now_ms();
        let db = crate::db::Db::open(&dir).unwrap();
        let mut h = History::default();
        let row = h.activity(
            now,
            "module",
            (None, None, None, Some("nimbus")),
            None,
            Some("confirmed"),
            None,
            Some("Your own program (nimbus) started".into()),
            "p_home",
        );
        h.number(7, now, Some(21.5), None);
        // The week's file cannot take the entry: its table is away.
        db.call(move |dbs| {
            dbs.history(now)?
                .execute_batch("ALTER TABLE activity RENAME TO activity_away")
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        let p = h.take(false, now);
        let failed = db.call(move |dbs| Ok(History::flush(p, dbs))).await.unwrap();
        let Err(failed) = failed else {
            panic!("the flush should fail")
        };
        let (_, back) = *failed;
        assert_eq!(back.activity.len(), 1);
        assert_eq!(back.samples.len(), 1);
        // Something collected meanwhile stays after what is put back.
        h.number(7, now + 1, Some(22.0), None);
        h.restore(back);
        assert_eq!(
            h.samples.iter().map(|s| s.1).collect::<Vec<_>>(),
            vec![now, now + 1]
        );
        db.call(move |dbs| {
            dbs.history(now)?
                .execute_batch("ALTER TABLE activity_away RENAME TO activity")
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        let p = h.take(false, now);
        let written = db
            .call(move |dbs| Ok(History::flush(p, dbs).is_ok()))
            .await
            .unwrap();
        assert!(written);
        let f = ActivityFilter {
            home: Some("p_home".to_owned()),
            ..Default::default()
        };
        let rows = db
            .call(move |dbs| read_activity(dbs, &f, i64::MAX, 10, now))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, row.id);
        assert_eq!(h.dropped, 0);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What is put back keeps to the limit: the oldest readings go first,
    /// counted, and the activity entries stay.
    #[test]
    fn what_is_put_back_keeps_to_the_limit() {
        let mut h = History::default();
        for t in 0..MAX_PENDING as i64 - 1 {
            h.state(1, t, 0, None);
        }
        h.activity(
            5,
            "module",
            (None, None, None, None),
            None,
            None,
            None,
            None,
            "p_home",
        );
        let back = h.take(false, 10);
        h.state(1, 20_000, 1, None);
        h.restore(back);
        assert_eq!(h.states.len() + h.activity.len(), MAX_PENDING);
        assert_eq!(h.activity.len(), 1);
        assert_eq!(h.dropped, 1);
        assert_eq!(h.states.last().map(|s| s.1), Some(20_000));
    }

    #[test]
    fn repeats_are_thinned() {
        let mut h = History::default();
        h.number(1, 0, Some(21.5), None);
        h.number(1, 10_000, Some(21.5), None);
        h.number(1, 20_000, Some(21.6), None);
        h.number(1, 20_000 + REPEAT_MS + 1, Some(21.6), None);
        assert_eq!(h.samples.len(), 3);
    }

    fn at(s: &str) -> i64 {
        homesm_base::time::parse_rfc3339(s).unwrap()
    }

    /// Energy in Wh: of a smart plug's part (4 kW), or of any other (1 MW).
    fn wh(plug: bool) -> Option<StatKind> {
        Some(StatKind::Total(TotalRule::of(Some("watt_hour"), plug, false)))
    }

    /// Each period's row of a value so far, hourly or 5-minute: those that
    /// ended and the one that runs.
    fn rows(h: &History, v: i64, hour: bool) -> std::collections::BTreeMap<i64, StatRow> {
        let mut out = std::collections::BTreeMap::new();
        for (hr, r) in &h.finished {
            if *hr == hour && r.value_id == v {
                out.insert(r.start, *r);
            }
        }
        if let Some(r) = h.running_stats(v, hour) {
            out.insert(r.start, r);
        }
        out
    }

    fn sums(h: &History, v: i64) -> Vec<(i64, f64)> {
        rows(h, v, true)
            .values()
            .map(|r| (r.start, r.sum.unwrap_or(f64::NAN)))
            .collect()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// A measurement: its mean, minimum and maximum per period with the
    /// readings counted; a reading older than the running period is
    /// dropped from it, marked `older`, and opens no period.
    #[test]
    fn measurements_count_their_readings_and_drop_older_ones() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        let m = Some(StatKind::Measurement);
        h.number(1, t0, Some(10.0), m);
        h.number(1, t0 + 1000, Some(20.0), m);
        h.number(1, t0 + FIVE_MIN, Some(30.0), m);
        let five = rows(&h, 1, false);
        let first = five[&t0];
        assert_eq!(
            (first.mean, first.max, first.n),
            (Some(15.0), Some(20.0), Some(2))
        );
        // Late: the 5 minutes it was in have ended, the hour has not.
        h.number(1, t0 + 2000, Some(40.0), m);
        let five = rows(&h, 1, false);
        assert_eq!(five.len(), 2, "{five:?}");
        assert_eq!(five[&(t0 + FIVE_MIN)].flags, flag::OLDER);
        assert_eq!(five[&t0].n, Some(2), "the ended period is as it was");
        let hour = rows(&h, 1, true)[&t0];
        assert_eq!((hour.n, hour.mean, hour.flags), (Some(4), Some(25.0), 0));
        // An hour back: dropped from the hour too.
        h.number(1, t0 - HOUR, Some(5.0), m);
        let hours = rows(&h, 1, true);
        assert_eq!(hours.len(), 1, "no period opened for it: {hours:?}");
        assert_eq!(hours[&t0].flags, flag::OLDER);
        assert_eq!(flag_words(hours[&t0].flags), vec!["older"]);
    }

    /// A meter 1 Wh back: noise, nothing counted, the base kept at the
    /// high-water mark, so the climb back is not counted twice and there is
    /// no spike of the meter's whole reading. The reading at 10:00 closes
    /// the hour from 09:00.
    #[test]
    fn a_meter_one_wh_back_gives_no_spike() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(5000.0), wh(true));
        h.number(1, t0 + 10 * MINUTE, Some(4999.0), wh(true));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.sum, r.last, r.high, r.flags),
            (Some(0.0), Some(4999.0), Some(5000.0), flag::NOISE)
        );
        h.number(1, t0 + 20 * MINUTE, Some(5001.0), wh(true));
        h.number(1, t0 + HOUR + 5 * MINUTE, Some(5050.0), wh(true));
        assert_eq!(sums(&h, 1), vec![(t0 - HOUR, 0.0), (t0, 1.0), (t0 + HOUR, 49.0)]);
        let hours = rows(&h, 1, true);
        assert_eq!((hours[&t0].high, hours[&t0].n), (None, Some(2)));
        assert_eq!(hours[&(t0 + HOUR)].flags, 0);
    }

    /// A small drop still there 24 h later: the base moves to the reading
    /// then (`rebased`), and what it counts after counts from there.
    #[test]
    fn a_small_drop_that_lasts_a_day_moves_the_base() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(5000.0), wh(false));
        h.number(1, t0 + 30 * MINUTE, Some(4950.0), wh(false));
        // A day less a minute: still noise, the climb back not counted.
        h.number(1, t0 + 30 * MINUTE + DAY - MINUTE, Some(4990.0), wh(false));
        h.number(1, t0 + 30 * MINUTE + DAY, Some(4955.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.sum, r.flags), (Some(0.0), flag::REBASED), "{r:?}");
        h.number(1, t0 + 40 * MINUTE + DAY, Some(5000.0), wh(false));
        assert_eq!(h.running_stats(1, true).unwrap().sum, Some(45.0));
        assert!(sums(&h, 1).iter().all(|(_, s)| *s >= 0.0));
        assert_eq!(rows(&h, 1, true)[&t0].flags, flag::NOISE);
    }

    /// 5 % back is neither noise nor a reset: nothing is counted, the new
    /// reading becomes the base and later rises count from it.
    #[test]
    fn a_reading_five_percent_back_is_suspect() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(10_000.0), wh(false));
        h.number(1, t0 + 10 * MINUTE, Some(9_500.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(9_600.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.sum, r.flags, r.high), (Some(100.0), flag::SUSPECT, None));
        assert_eq!(flag_words(r.flags), vec!["suspect"]);
    }

    /// A counter of the day falling to 0 at midnight: a reset, so its new
    /// day counts from zero, and the day before keeps what it counted. The
    /// reading at 23:00 closes the hour from 22:00.
    #[test]
    fn a_counter_falling_to_zero_at_midnight_counts_its_new_day() {
        let mut h = History::default();
        let t0 = at("2026-11-02T23:00:00Z");
        h.number(1, t0, Some(3_000.0), wh(true));
        h.number(1, t0 + 50 * MINUTE, Some(3_200.0), wh(true));
        h.number(1, t0 + HOUR + 10_000, Some(0.0), wh(true));
        h.number(1, t0 + HOUR + 30 * MINUTE, Some(150.0), wh(true));
        assert_eq!(
            sums(&h, 1),
            vec![(t0 - HOUR, 0.0), (t0, 200.0), (t0 + HOUR, 150.0)]
        );
        assert_eq!(rows(&h, 1, true)[&(t0 + HOUR)].flags, flag::RESET);
        // Falling to a little above 0: its new day's first reading counts,
        // spread over the hour from 23:00, which no reading closed, and the
        // minute after it.
        h.number(1, t0 + 2 * HOUR, Some(200.0), wh(true));
        h.number(2, t0, Some(2_000.0), wh(true));
        h.number(2, t0 + HOUR + MINUTE, Some(4.0), wh(true));
        let s = sums(&h, 2);
        let want = [(t0 - HOUR, 0.0), (t0, 4.0 * 60.0 / 61.0), (t0 + HOUR, 4.0 / 61.0)];
        assert!(
            s.len() == 3 && s.iter().zip(want).all(|(g, w)| g.0 == w.0 && close(g.1, w.1)),
            "{s:?}"
        );
        assert_eq!(h.running_stats(2, true).unwrap().flags, flag::RESET);
    }

    /// A Tapo plug's counter of the month starts again on the 1st: the
    /// reset counts the new month's first reading, and nothing of the old
    /// month's 45 kWh again.
    #[test]
    fn a_monthly_counter_starts_again() {
        let mut h = History::default();
        let end = at("2026-10-31T23:50:00Z");
        h.number(1, end - HOUR, Some(44_900.0), wh(true));
        h.number(1, end, Some(45_000.0), wh(true));
        h.number(1, at("2026-11-01T00:05:00Z"), Some(12.0), wh(true));
        h.number(1, at("2026-11-01T00:35:00Z"), Some(80.0), wh(true));
        let s = sums(&h, 1);
        assert_eq!(s.last(), Some(&(at("2026-11-01T00:00:00Z"), 80.0)), "{s:?}");
        let all: f64 = s.iter().map(|x| x.1).sum();
        assert!(close(all, 180.0), "{s:?}");
    }

    /// A step faster than the part's limit is held, then dropped: a spike,
    /// and the reading after it counts from where the meter was; a meter
    /// whose level moved (a new scale, a reading back from 0) and whose
    /// readings go on from the new level for 2 minutes follows it, without
    /// counting the jump.
    #[test]
    fn a_step_faster_than_the_limit_is_dropped() {
        // The limits: a plug 4 kW, the whole home 43 kW, any other energy
        // 1 MW, 200 L/min, 12 m³/h, none for a count.
        let w = |plug, whole| TotalRule::of(Some("watt_hour"), plug, whole).per_hour;
        assert_eq!(
            (w(true, false), w(false, true), w(false, false)),
            (Some(4_000.0), Some(43_000.0), Some(1_000_000.0))
        );
        assert_eq!(
            TotalRule::of(Some("litre"), false, false).per_hour,
            Some(12_000.0)
        );
        assert_eq!(
            TotalRule::of(Some("cubic_metre"), false, false).per_hour,
            Some(12.0)
        );
        assert_eq!(TotalRule::of(Some("count"), false, false).per_hour, None);
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(1_000.0), wh(true));
        h.number(1, t0 + 10_000, Some(1_001.0), wh(true));
        h.number(1, t0 + 20_000, Some(999_999.0), wh(true));
        h.number(1, t0 + 30_000, Some(1_002.0), wh(true));
        // The reading at 10:00 closes the hour from 09:00.
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.sum, r.last, r.n, r.flags),
            (Some(2.0), Some(1_002.0), Some(3), flag::TOO_FAST)
        );
        // 3 kWh in half an hour: too fast for a plug, not for other energy.
        h.number(2, t0, Some(0.5), wh(true));
        h.number(2, t0 + 30 * MINUTE, Some(3_000.5), wh(true));
        assert_eq!(h.running_stats(2, true).unwrap().sum, Some(0.0));
        h.number(3, t0, Some(0.5), wh(false));
        h.number(3, t0 + 30 * MINUTE, Some(3_000.5), wh(false));
        assert_eq!(h.running_stats(3, true).unwrap().sum, Some(3_000.0));
        // A level that moved: 1.6, then 1600 and on from it. Held while the
        // readings go on from it for less than 2 minutes; then the jump is
        // not counted, and what came after it is.
        h.number(4, t0, Some(1.6), wh(true));
        h.number(4, t0 + 10_000, Some(1_600.0), wh(true));
        h.number(4, t0 + 20_000, Some(1_601.0), wh(true));
        let r = h.running_stats(4, true).unwrap();
        assert_eq!((r.sum, r.last, r.flags), (Some(0.0), Some(1.6), 0), "held: {r:?}");
        h.number(4, t0 + 10_000 + 2 * MINUTE, Some(1_603.0), wh(true));
        let r = h.running_stats(4, true).unwrap();
        assert_eq!(
            (r.sum, r.last, r.flags),
            (Some(3.0), Some(1_603.0), flag::TOO_FAST),
            "{r:?}"
        );
        // 1000 L in a minute: faster than 200 L/min.
        let litres = Some(StatKind::Total(TotalRule::of(Some("litre"), false, false)));
        h.number(5, t0, Some(10.0), litres);
        h.number(5, t0 + MINUTE, Some(1_010.0), litres);
        h.number(5, t0 + 2 * MINUTE, Some(150.0), litres);
        let r = h.running_stats(5, true).unwrap();
        assert_eq!((r.sum, r.flags), (Some(140.0), flag::TOO_FAST));
    }

    /// A total's reading older than the running period is dropped: it opens
    /// no period, and the running one says so.
    #[test]
    fn an_older_reading_of_a_total_is_dropped() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:30:00Z");
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 40 * MINUTE, Some(1_100.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_050.0), wh(false));
        h.number(1, t0 + 50 * MINUTE, Some(1_120.0), wh(false));
        let hour = at("2026-11-02T11:00:00Z");
        assert_eq!(sums(&h, 1), vec![(hour - HOUR, 0.0), (hour, 120.0)]);
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.flags, r.n), (flag::OLDER, Some(2)));
    }

    /// A total's reading is the meter's level at its moment, so it closes
    /// the period that ends at it, as its newest reading: readings at 10:00
    /// and 10:05 put their energy in the 5 minutes from 10:00, and one at
    /// 11:00 closes the hour from 10:00, which is no gap. A measurement's
    /// reading at 11:00 opens the hour from 11:00.
    #[test]
    fn a_total_s_reading_closes_the_period_that_ends_at_it() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 5 * MINUTE, Some(1_010.0), wh(false));
        let five = rows(&h, 1, false);
        assert_eq!(five.keys().copied().collect::<Vec<_>>(), [t0 - FIVE_MIN, t0]);
        assert_eq!(
            (five[&(t0 - FIVE_MIN)].sum, five[&(t0 - FIVE_MIN)].n),
            (Some(0.0), Some(1))
        );
        assert_eq!(
            (five[&t0].sum, five[&t0].n, five[&t0].last),
            (Some(10.0), Some(1), Some(1_010.0))
        );
        h.number(1, t0 + HOUR, Some(1_100.0), wh(false));
        let hours = rows(&h, 1, true);
        assert_eq!(hours.keys().copied().collect::<Vec<_>>(), [t0 - HOUR, t0]);
        let r = hours[&t0];
        assert_eq!(
            (r.sum, r.n, r.last, r.flags),
            (Some(100.0), Some(2), Some(1_100.0), 0)
        );
        assert_eq!(rows(&h, 1, false)[&(t0 + 55 * MINUTE)].sum, Some(90.0));
        // The next reading opens the hour from 11:00.
        h.number(1, t0 + HOUR + MINUTE, Some(1_105.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.start, r.sum, r.n), (t0 + HOUR, Some(5.0), Some(1)));
        assert_eq!(rows(&h, 1, true)[&t0].sum, Some(100.0));
        let m = Some(StatKind::Measurement);
        h.number(2, t0 + 30 * MINUTE, Some(20.0), m);
        h.number(2, t0 + HOUR, Some(21.0), m);
        let hours = rows(&h, 2, true);
        assert_eq!(hours.keys().copied().collect::<Vec<_>>(), [t0, t0 + HOUR]);
        assert_eq!(hours[&(t0 + HOUR)].mean, Some(21.0));
    }

    /// One or more whole hours with no reading: the energy between the
    /// readings is spread evenly over the time between them, each hour and
    /// each 5 minutes its share. A plug that stayed online and reports on
    /// change has no flag for it: its silence has no cause.
    #[test]
    fn a_gap_is_spread_over_its_hours() {
        let mut h = History::default();
        let t0 = at("2026-11-02T09:30:00Z");
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 2 * HOUR, Some(2_000.0), wh(false));
        let h9 = at("2026-11-02T09:00:00Z");
        assert_eq!(
            sums(&h, 1),
            vec![(h9, 250.0), (h9 + HOUR, 500.0), (h9 + 2 * HOUR, 250.0)]
        );
        assert!(rows(&h, 1, true).values().all(|r| r.flags == 0));
        let five = rows(&h, 1, false);
        let spread: Vec<&StatRow> = five
            .values()
            .filter(|r| close(r.sum.unwrap_or(0.0), 1_000.0 / 24.0))
            .collect();
        assert_eq!(spread.len(), 24, "09:30 to 11:30: {five:?}");
        let all: f64 = five.values().filter_map(|r| r.sum).sum();
        assert!(close(all, 1_000.0), "{all}");
        assert!(five.values().all(|r| r.flags == 0), "{five:?}");
        // A row of its own has no reading.
        assert_eq!(rows(&h, 1, true)[&(h9 + HOUR)].n, Some(0));
        // Less than a whole hour without a reading is no gap.
        h.number(2, at("2026-11-02T09:10:00Z"), Some(0.0), wh(false));
        h.number(2, at("2026-11-02T10:50:00Z"), Some(100.0), wh(false));
        assert_eq!(sums(&h, 2), vec![(h9, 0.0), (h9 + HOUR, 100.0)]);
    }

    /// A gap longer than 7 days puts its energy in the first hour after it:
    /// of a meter online and unchanged for 8 days, with no flag.
    #[test]
    fn a_gap_longer_than_a_week_goes_to_the_hour_after_it() {
        let mut h = History::default();
        let t0 = at("2026-11-02T09:30:00Z");
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 8 * DAY, Some(9_000.0), wh(false));
        let s = sums(&h, 1);
        assert_eq!(
            s,
            vec![(t0 - 30 * MINUTE, 0.0), (t0 + 8 * DAY - 30 * MINUTE, 8_000.0)]
        );
        assert_eq!(h.running_stats(1, true).unwrap().flags, 0);
    }

    /// A gap is a silence with a cause: a plug offline for an hour of
    /// three quiet ones has its spread marked, and one offline in eight
    /// days its gap; online again and quiet after its next reading, the
    /// silence after has no cause. A reading older than the one before
    /// leaves the cause for the reading that ends the silence. A value that
    /// could not be had gives a cause until a reading of that moment.
    #[test]
    fn a_gap_with_a_cause_is_marked() {
        let mut h = History::default();
        let t0 = at("2026-11-02T09:30:00Z");
        let h9 = at("2026-11-02T09:00:00Z");
        h.number(1, t0, Some(1_000.0), wh(true));
        h.unreachable(1);
        assert_eq!(h.cause_of(1), Some(i64::MAX));
        h.back(1, t0 + HOUR);
        assert_eq!(h.cause_of(1), Some(t0 + HOUR - BACK_SLACK));
        h.number(1, t0 - MINUTE, Some(990.0), wh(true));
        h.number(1, t0 + 3 * HOUR, Some(1_300.0), wh(true));
        let hours = rows(&h, 1, true);
        assert_eq!(
            hours.keys().copied().collect::<Vec<_>>(),
            (0..4).map(|i| h9 + i * HOUR).collect::<Vec<_>>()
        );
        assert!(hours.values().all(|r| r.flags & flag::SPREAD != 0), "{hours:?}");
        let five = rows(&h, 1, false);
        assert_eq!(
            five.values().filter(|r| r.flags & flag::SPREAD != 0).count(),
            36,
            "09:30 to 12:30: {five:?}"
        );
        // Quiet again for three hours, online: spread, no flag.
        h.number(1, t0 + 6 * HOUR, Some(1_600.0), wh(true));
        let later: Vec<u32> = rows(&h, 1, true)
            .range(h9 + 4 * HOUR..)
            .map(|(_, r)| r.flags)
            .collect();
        assert_eq!(later, [0, 0, 0], "{:?}", rows(&h, 1, true));
        // Offline in the eight days: the gap is marked.
        h.number(2, t0, Some(1_000.0), wh(false));
        h.unreachable(2);
        h.number(2, t0 + 8 * DAY, Some(9_000.0), wh(false));
        assert_eq!(h.running_stats(2, true).unwrap().flags, flag::GAP);
        // A silence with no reading of its own yet is no cause of a later
        // one: unreachable before the first reading.
        h.unreachable(3);
        h.number(3, t0, Some(1_000.0), wh(false));
        h.number(3, t0 + 3 * HOUR, Some(1_300.0), wh(false));
        assert!(rows(&h, 3, true).values().all(|r| r.flags == 0));
        // Not to be had at 10:00: the cause holds for a reading of 09:45
        // sent late, and ends with the reading of 10:00 after it.
        h.number(4, t0, Some(1_000.0), wh(false));
        h.unavailable(4, t0 + 30 * MINUTE);
        h.unavailable(4, t0 + 20 * MINUTE);
        assert_eq!(h.cause_of(4), Some(t0 + 30 * MINUTE));
        h.number(4, t0 + 15 * MINUTE, Some(1_010.0), wh(false));
        assert_eq!(h.cause_of(4), Some(t0 + 30 * MINUTE));
        h.number(4, t0 + 30 * MINUTE, Some(1_020.0), wh(false));
        assert_eq!(h.cause_of(4), None);
    }

    /// A core stopped in the middle of an hour and started again: its row
    /// goes on, so that nothing of the hour is lost, marked `restarted`.
    #[tokio::test(flavor = "current_thread")]
    async fn a_restart_mid_hour_loses_nothing() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let t0 = at("2026-11-02T10:00:00Z");
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        // The orderly stop writes the hour that runs.
        let p = h.take(true, t0 + 25 * MINUTE);
        db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
            .await
            .unwrap();
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        // The hour, its 5-minute rows (the readings at 10:05 and 10:20 close
        // the 5 minutes from 10:00 and from 10:15), and the run at the end
        // of the newest.
        assert_eq!(
            seeds
                .rows
                .iter()
                .map(|(hr, r)| (*hr, r.start))
                .collect::<Vec<_>>(),
            vec![(true, t0), (false, t0), (false, t0 + 15 * MINUTE)],
            "{seeds:?}"
        );
        assert_eq!(
            seeds.runs.iter().map(|r| (r.start, r.seen)).collect::<Vec<_>>(),
            vec![(t0 + 15 * MINUTE, t0 + 20 * MINUTE)]
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t0 + 40 * MINUTE, Some(1_250.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.sum, r.n, r.flags),
            (Some(250.0), Some(3), flag::RESTARTED),
            "{r:?}"
        );
        // The 5 minutes the core stopped in have ended: a new one counts on.
        let five: f64 = {
            let p = h.take(true, t0 + 45 * MINUTE);
            db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
                .await
                .unwrap();
            db.call(move |dbs| read_stats(dbs, 1, t0, t0 + HOUR, false, 100))
                .await
                .unwrap()
                .rows
                .iter()
                .filter_map(|r| r.sum)
                .sum()
        };
        assert!(close(five, 250.0), "{five}");
        let hours = db
            .call(move |dbs| read_stats(dbs, 1, t0, t0 + HOUR, true, 100))
            .await
            .unwrap()
            .rows;
        assert_eq!(hours.len(), 1);
        assert_eq!((hours[0].sum, hours[0].flags), (Some(250.0), flag::RESTARTED));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A net register (`statistics: net`) stopped in the middle of an hour
    /// and started again goes on as a total does: the stop keeps its
    /// 5-minute run (`stat_run`), the start is seeded from it and from the
    /// rows, and the hour loses nothing, a fall after the start included.
    #[tokio::test(flavor = "current_thread")]
    async fn a_net_register_restarted_mid_hour_loses_nothing() {
        let (db, dir) = temp_db();
        let t0 = at("2026-11-02T10:00:00Z");
        let net = Some(StatKind::Net(TotalRule::of(Some("watt_hour"), false, true)));
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), net);
        h.number(1, t0 + 20 * MINUTE, Some(1_300.0), net);
        write(&db, h.take(true, t0 + 25 * MINUTE)).await;
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        assert_eq!(
            seeds.runs.iter().map(|r| (r.start, r.seen)).collect::<Vec<_>>(),
            vec![(t0 + 15 * MINUTE, t0 + 20 * MINUTE)],
            "{seeds:?}"
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t0 + 40 * MINUTE, Some(1_100.0), net);
        h.number(1, t0 + 55 * MINUTE, Some(1_600.0), net);
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.sum, r.n, r.flags),
            (Some(600.0), Some(4), flag::RESTARTED),
            "{r:?}"
        );
        write(&db, h.take(true, t0 + 59 * MINUTE)).await;
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, 600.0), "{table}: {all}");
        }
        gone(db, dir);
    }

    /// A core stopped in a plug's quiet hours and started again: the
    /// silence the next reading ends had the core not running in it, so
    /// its spread is marked, though the run stored with the newest 5
    /// minutes says when the reading before came.
    #[tokio::test(flavor = "current_thread")]
    async fn a_restart_in_a_gap_marks_its_spread() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let t0 = at("2026-11-02T10:00:00Z");
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(true));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(true));
        let p = h.take(true, t0 + HOUR + 10 * MINUTE);
        db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
            .await
            .unwrap();
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        assert_eq!(seeds.runs.len(), 1, "{seeds:?}");
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t0 + 3 * HOUR + 20 * MINUTE, Some(1_400.0), wh(true));
        let hours = rows(&h, 1, true);
        assert_eq!(hours.len(), 4, "{hours:?}");
        assert!(hours.values().all(|r| r.flags & flag::SPREAD != 0), "{hours:?}");
        let all: f64 = hours.values().filter_map(|r| r.sum).sum();
        assert!(close(all, 400.0), "{all}");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A module that outlived the core sends its last reading again, at
    /// its own time, when it connects to the core started again: a repeat
    /// of the reading before, which is no reading of its stored hour and
    /// does not end the silence the core's stop is in. The gap's hours are
    /// marked `spread`, and the stored hour is not taken up again
    /// (`restarted`, one reading more).
    #[tokio::test(flavor = "current_thread")]
    async fn a_reading_sent_again_after_a_restart_is_a_repeat() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let t0 = at("2026-11-02T10:00:00Z");
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(true));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(true));
        let p = h.take(true, t0 + HOUR + 10 * MINUTE);
        db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
            .await
            .unwrap();
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(true));
        h.number(1, t0 + 3 * HOUR + 20 * MINUTE, Some(1_400.0), wh(true));
        let hours = rows(&h, 1, true);
        let flags: Vec<(i64, u32)> = hours.iter().map(|(t, r)| (*t, r.flags)).collect();
        assert_eq!(
            flags,
            (0..4).map(|i| (t0 + i * HOUR, flag::SPREAD)).collect::<Vec<_>>(),
            "{hours:?}"
        );
        assert_eq!(hours[&t0].n, Some(2), "{hours:?}");
        let all: f64 = hours.values().filter_map(|r| r.sum).sum();
        assert!(close(all, 400.0), "{all}");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// While the core runs: a plug offline for a moment, and its module
    /// sending the plug's last reading again when the plug is back. The
    /// repeat does not end the silence, which had a cause: its hours are
    /// marked `spread`.
    #[test]
    fn a_repeat_keeps_the_cause_of_a_silence() {
        let mut h = History::default();
        let t0 = at("2026-11-02T09:30:00Z");
        h.number(1, t0, Some(1_000.0), wh(true));
        h.unreachable(1);
        h.back(1, t0 + MINUTE);
        h.number(1, t0, Some(1_000.0), wh(true));
        h.number(1, t0 + 3 * HOUR, Some(1_300.0), wh(true));
        let hours = rows(&h, 1, true);
        assert_eq!(hours.len(), 4, "{hours:?}");
        assert!(hours.values().all(|r| r.flags == flag::SPREAD), "{hours:?}");
        assert_eq!(hours[&(t0 - 30 * MINUTE)].n, Some(1), "{hours:?}");
        // The same value at a later time is a reading: it ends the silence.
        h.unreachable(1);
        h.back(1, t0 + 3 * HOUR + MINUTE);
        h.number(1, t0 + 3 * HOUR + MINUTE, Some(1_300.0), wh(true));
        h.number(1, t0 + 6 * HOUR, Some(1_600.0), wh(true));
        let later: Vec<u32> = rows(&h, 1, true)
            .range(t0 + 4 * HOUR - 30 * MINUTE..)
            .map(|(_, r)| r.flags)
            .collect();
        assert_eq!(later, [0, 0, 0], "{:?}", rows(&h, 1, true));
    }

    /// A cause holds until its last moment: a reading stamped before it
    /// ends no silence. (2) The core stopped at 11:10 after readings at 10:05
    /// and 10:20, and started at 11:30; the module sends the plug's reading
    /// of 11:15, which it had while the core was down, then the plug reads
    /// at 13:20. (3) The core crashed at 11:10 after writing the 5 minutes
    /// of 10:05 and 10:20 at 10:56, and started at 11:12; the module sends
    /// the reading of 10:55 again, which the core lost, then 13:20. (4) The
    /// module's connection was lost from 09:45 to 12:30, and on its return
    /// it sends the plug's reading of 11:15, then 13:20. In each the hours
    /// 11:00 to 13:00 are marked `spread`, and the silence after the reading
    /// of 13:20, which is after the cause, is not.
    #[tokio::test(flavor = "current_thread")]
    async fn a_reading_before_a_cause_s_last_moment_leaves_the_cause() {
        let t = |s: &str| at(&format!("2026-11-02T{s}:00Z"));
        let flags = |h: &History| -> Vec<(i64, u32)> {
            rows(h, 1, true).iter().map(|(k, r)| (*k, r.flags)).collect()
        };
        let spread_from = |first: &str| {
            let first = t(first);
            move |f: &[(i64, u32)]| {
                f.iter()
                    .filter(|(k, _)| *k >= first && *k <= t("13:00"))
                    .all(|(_, x)| x & flag::SPREAD != 0)
                    && f.iter()
                        .filter(|(k, _)| *k > t("13:00"))
                        .all(|(_, x)| x & flag::SPREAD == 0)
            }
        };
        // (2)
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t("10:05"), Some(1_000.0), wh(true));
        h.number(1, t("10:20"), Some(1_100.0), wh(true));
        write(&db, h.take(true, t("11:10"))).await;
        let mut seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        seeds.started = t("11:30");
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t("11:15"), Some(1_150.0), wh(true));
        assert_eq!(h.cause_of(1), Some(t("11:30")));
        h.number(1, t("13:20"), Some(1_400.0), wh(true));
        h.number(1, t("16:20"), Some(1_500.0), wh(true));
        let f = flags(&h);
        assert!(spread_from("11:00")(&f), "2: {:?}", rows(&h, 1, true));
        assert_eq!(f.len(), 6, "2: {f:?}");
        gone(db, dir);
        // (3)
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t("10:05"), Some(1_000.0), wh(true));
        h.number(1, t("10:20"), Some(1_100.0), wh(true));
        h.number(1, t("10:55"), Some(1_150.0), wh(true));
        write(&db, h.take(false, t("10:56"))).await;
        let mut seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        seeds.started = t("11:12");
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t("10:55"), Some(1_150.0), wh(true));
        h.number(1, t("13:20"), Some(1_400.0), wh(true));
        h.number(1, t("16:20"), Some(1_500.0), wh(true));
        let f = flags(&h);
        assert!(spread_from("10:00")(&f), "3: {:?}", rows(&h, 1, true));
        assert_eq!(f[0], (t("10:00"), flag::RESTARTED | flag::SPREAD), "3: {f:?}");
        let all: f64 = rows(&h, 1, true).values().filter_map(|r| r.sum).sum();
        assert!(close(all, 500.0), "3: {all}");
        gone(db, dir);
        // (4)
        let mut h = History::default();
        h.number(1, t("09:30"), Some(1_000.0), wh(true));
        h.unreachable(1);
        h.back(1, t("12:30"));
        h.number(1, t("09:30"), Some(1_000.0), wh(true));
        h.number(1, t("11:15"), Some(1_150.0), wh(true));
        assert_eq!(h.cause_of(1), Some(t("12:30") - BACK_SLACK));
        h.number(1, t("13:20"), Some(1_400.0), wh(true));
        assert_eq!(h.cause_of(1), None);
        h.number(1, t("16:20"), Some(1_500.0), wh(true));
        let f = flags(&h);
        assert!(spread_from("09:00")(&f), "4: {:?}", rows(&h, 1, true));
        assert_eq!(f.len(), 8, "4: {f:?}");
    }

    /// The reading a device comes back with is stamped as the module hears
    /// it, a little before or after the core is told the device is online
    /// again: it ends the cause, so the silence after it, of a plug that
    /// stays online and still, is no gap with a cause. A reading the module
    /// had well before it said so leaves the cause.
    #[test]
    fn the_reading_a_device_comes_back_with_ends_its_cause() {
        let t = |s: &str| at(&format!("2026-11-02T{s}:00Z"));
        let flagged = |h: &History| -> Vec<i64> {
            rows(h, 1, true)
                .iter()
                .filter(|(_, r)| r.flags & flag::SPREAD != 0)
                .map(|(k, _)| *k)
                .collect()
        };
        for reading_first in [true, false] {
            let mut h = History::default();
            h.number(1, t("09:30"), Some(1_000.0), wh(true));
            h.unreachable(1);
            if reading_first {
                h.number(1, t("10:40"), Some(1_100.0), wh(true));
                h.back(1, t("10:40") + 20);
            } else {
                h.back(1, t("10:40") + 20);
                h.number(1, t("10:40"), Some(1_100.0), wh(true));
            }
            assert_eq!(h.cause_of(1), None, "reading first {reading_first}");
            h.number(1, t("15:20"), Some(1_400.0), wh(true));
            assert_eq!(flagged(&h), Vec::<i64>::new(), "reading first {reading_first}");
        }
        let mut h = History::default();
        h.number(1, t("09:30"), Some(1_000.0), wh(true));
        h.unreachable(1);
        h.number(1, t("10:30"), Some(1_100.0), wh(true));
        h.back(1, t("10:40"));
        assert_eq!(h.cause_of(1), Some(t("10:40") - BACK_SLACK));
        h.number(1, t("15:20"), Some(1_400.0), wh(true));
        assert_eq!(
            flagged(&h),
            [
                t("10:00"),
                t("11:00"),
                t("12:00"),
                t("13:00"),
                t("14:00"),
                t("15:00")
            ]
        );
    }

    /// Started again three hours later from rows without their run (an
    /// import): the energy since is spread evenly from the end of the
    /// newest stored 5 minutes, 10:20 (the reading at 10:20 closed the 5
    /// minutes from 10:15), to the reading after, the stored hour written
    /// again with its share of it.
    #[test]
    fn a_restart_after_three_hours_spreads() {
        let t0 = at("2026-11-02T10:00:00Z");
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        let stored: Vec<(bool, StatRow)> = h.take(true, t0 + 25 * MINUTE).stats;
        let newest = |hour: bool| {
            stored
                .iter()
                .filter(|(hr, _)| *hr == hour)
                .max_by_key(|(_, r)| r.start)
                .copied()
                .unwrap()
        };
        let mut h = History::default();
        h.seed(vec![newest(true), newest(false)]);
        h.number(1, t0 + 3 * HOUR + 30 * MINUTE, Some(1_400.0), wh(false));
        // 300 Wh over 190 minutes.
        let share = |min: f64| 300.0 * min / 190.0;
        let want = [
            (t0, 100.0 + share(40.0)),
            (t0 + HOUR, share(60.0)),
            (t0 + 2 * HOUR, share(60.0)),
            (t0 + 3 * HOUR, share(30.0)),
        ];
        let got = sums(&h, 1);
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(
            got.iter().zip(want).all(|(g, w)| g.0 == w.0 && close(g.1, w.1)),
            "{got:?}, not {want:?}"
        );
        assert!(rows(&h, 1, true).values().all(|r| r.flags == flag::SPREAD));
        let five: f64 = rows(&h, 1, false).values().filter_map(|r| r.sum).sum();
        assert!(close(five, 300.0), "{five}");
    }

    /// The hourly purge keeps 10 days of 5-minute rows, a 15-minute bucket
    /// of every value a batch, and every hourly row; a series asked further
    /// back reads hourly rows.
    #[tokio::test(flavor = "current_thread")]
    async fn the_purge_keeps_ten_days_of_five_minute_rows() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let now = homesm_base::time::now_ms();
        let old = now - 11 * DAY;
        let old = old - old.rem_euclid(HOUR);
        let new = now - 9 * DAY;
        let new = new - new.rem_euclid(HOUR);
        let many = 5_500;
        db.call(move |dbs| {
            let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
            for (v, t) in [(1, old), (1, new), (2, old), (2, new)] {
                tx.execute(
                    &format!("INSERT INTO stat_5min (q, value_id, start, sum, last) VALUES (?2 / {FIVE_BUCKET}, ?1, ?2, 1, 1)"),
                    params![v, t],
                )
                .map_err(|e| e.to_string())?;
                tx.execute(
                    &format!("INSERT INTO stat_hour (d, value_id, start, sum, last) VALUES (?2 / {HOUR_BUCKET}, ?1, ?2, 12, 1)"),
                    params![v, t],
                )
                .map_err(|e| e.to_string())?;
            }
            // More old rows of one value than a batch takes.
            for i in 0..many {
                tx.execute(
                    &format!("INSERT INTO stat_5min (q, value_id, start, sum) VALUES (?1 / {FIVE_BUCKET}, 3, ?1, 1)"),
                    params![old - (i + 1) * FIVE_MIN],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        let before = now - crate::KEEP_HISTORY_MS;
        let (mut calls, mut gone) = (0, 0);
        while let Some(n) = db.call(move |dbs| dbs.purge_stat_5min(before)).await.unwrap() {
            calls += 1;
            gone += n;
        }
        assert_eq!(gone as i64, 2 + many);
        // A bucket a call: as many calls as old buckets.
        let buckets: std::collections::BTreeSet<i64> = (0..many)
            .map(|i| old - (i + 1) * FIVE_MIN)
            .chain([old])
            .map(|t| t / FIVE_BUCKET)
            .collect();
        assert_eq!(calls, buckets.len(), "a bucket a call");
        let count = |table: &'static str| {
            db.call(move |dbs| {
                dbs.stats
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(|e| e.to_string())
            })
        };
        assert_eq!(count("stat_5min").await.unwrap(), 2, "the newer ones stay");
        assert_eq!(count("stat_hour").await.unwrap(), 4, "hourly rows stay for ever");
        // 5 minutes asked from 12 days back: hourly rows before 10 days.
        let read = db
            .call(move |dbs| read_stats(dbs, 1, now - 12 * DAY, now, false, 100))
            .await
            .unwrap();
        let kept = five_min_kept_from(now);
        assert!(read.hourly_before.is_some_and(|t| (t - kept).abs() <= HOUR));
        assert_eq!(read.rows.len(), 2);
        assert_eq!(
            (read.rows[0].start, read.rows[0].sum),
            (old, Some(12.0)),
            "hourly"
        );
        assert_eq!(
            (read.rows[1].start, read.rows[1].sum),
            (new, Some(1.0)),
            "5-minute"
        );
        let read = db
            .call(move |dbs| read_stats(dbs, 1, now - DAY, now, false, 100))
            .await
            .unwrap();
        assert_eq!(read.hourly_before, None);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A statistics file made before rows had `n`, `flags` and `high` is
    /// upgraded at start with none of them, its rows read with no flags.
    #[tokio::test(flavor = "current_thread")]
    async fn an_old_stats_file_gains_the_columns() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let t0 = at("2026-11-02T10:00:00Z");
        {
            let c = rusqlite::Connection::open(dir.join("stats.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE stat_5min (
                    value_id INTEGER NOT NULL, start INTEGER NOT NULL,
                    mean REAL, min REAL, max REAL, sum REAL, last REAL,
                    PRIMARY KEY (value_id, start)) WITHOUT ROWID;
                 CREATE TABLE stat_hour (
                    value_id INTEGER NOT NULL, start INTEGER NOT NULL,
                    mean REAL, min REAL, max REAL, sum REAL, last REAL,
                    PRIMARY KEY (value_id, start)) WITHOUT ROWID;",
            )
            .unwrap();
            c.execute(
                "INSERT INTO stat_hour (value_id, start, sum, last) VALUES (1, ?1, 40, 1040)",
                params![t0],
            )
            .unwrap();
        }
        let db = crate::db::Db::open(&dir).unwrap();
        let rows = db
            .call(move |dbs| read_stats(dbs, 1, t0, t0, true, 10))
            .await
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].sum, rows[0].n, rows[0].flags, rows[0].high),
            (Some(40.0), None, 0, None)
        );
        // And takes rows with them: the reading at 11:00 closes the hour
        // from 10:00, the one after it is the hour from 11:00's.
        let mut h = History::default();
        h.number(1, t0 + HOUR, Some(1_040.0), wh(false));
        h.number(1, t0 + HOUR + 1, Some(1_039.0), wh(false));
        let p = h.take(true, t0 + HOUR + 2);
        db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
            .await
            .unwrap();
        let r = db
            .call(move |dbs| read_stats(dbs, 1, t0 + HOUR, t0 + HOUR, true, 10))
            .await
            .unwrap()
            .rows;
        assert_eq!(
            (r[0].n, r[0].flags, r[0].high),
            (Some(1), flag::NOISE, Some(1_040.0))
        );
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A meter whose reading moves in steps of `res`, read every `every`
    /// ms from `from`, counting `watts` up to `to` and nothing for 3
    /// minutes after; it stands `ahead` into its first step at the first
    /// reading. Answers what the readings went up by, and every hour's row.
    #[allow(clippy::too_many_arguments)]
    fn stepped(
        h: &mut History,
        v: i64,
        kind: Option<StatKind>,
        watts: f64,
        res: f64,
        ahead: f64,
        every: i64,
        (from, to): (i64, i64),
    ) -> (f64, Vec<StatRow>) {
        let read = |t: i64| {
            let e = ahead + watts * (t.min(to) - from) as f64 / HOUR as f64;
            1_000.0 + (e / res).floor() * res
        };
        let mut t = from;
        while t <= to + 3 * MINUTE {
            h.number(v, t, Some(read(t)), kind);
            t += every;
        }
        let hours = rows(h, v, true).into_values().collect();
        (read(to) - read(from), hours)
    }

    /// A meter whose reading moves in steps, read far more often than it
    /// steps, counts every step: a step's time goes back to the reading
    /// that first showed the level before it, not to the last reading of
    /// that level. Its first step right after the first reading, and a
    /// part near its limit, count too, once the time since allows them.
    #[test]
    fn a_meter_read_often_in_steps_counts_every_step() {
        let t0 = at("2026-11-02T10:00:00Z");
        let whole = Some(StatKind::Total(TotalRule::of(Some("watt_hour"), false, true)));
        for (what, kind, watts, res, ahead, every) in [
            ("a plug, 2 kW, 10 Wh, 1 s", wh(true), 2_000.0, 10.0, 0.0, 1_000),
            ("its first step 1 s in", wh(true), 2_000.0, 10.0, 9.5, 1_000),
            ("a plug, 3.8 kW, 5 s", wh(true), 3_800.0, 10.0, 0.0, 5_000),
            ("the home, 5 kW, 100 Wh", whole, 5_000.0, 100.0, 0.0, 1_000),
            ("whole kWh, 5 kW, 2 s", whole, 5_000.0, 1_000.0, 999.0, 2_000),
            ("whole kWh, 300 W", whole, 300.0, 1_000.0, 999.0, 2_000),
        ] {
            let mut h = History::default();
            let (went_up, hours) = stepped(&mut h, 1, kind, watts, res, ahead, every, (t0, t0 + 2 * HOUR));
            let counted: f64 = hours.iter().filter_map(|r| r.sum).sum();
            assert!(went_up > 0.0, "{what}");
            assert!(
                close(counted, went_up),
                "{what}: {counted} of {went_up}: {hours:?}"
            );
            assert!(hours.iter().all(|r| r.flags == 0), "{what}: {hours:?}");
        }
    }

    /// A meter that stood still for hours does not take a spike as slow: a
    /// step's time reaches back at most 2 minutes before the reading before
    /// it, so the spike is dropped, and the reading after it counts on.
    #[test]
    fn a_spike_after_hours_standing_still_is_dropped() {
        let mut h = History::default();
        let t0 = at("2026-11-02T00:00:00Z");
        let mut t = t0;
        while t < t0 + 10 * HOUR {
            h.number(1, t, Some(1_000.0), wh(true));
            t += MINUTE;
        }
        h.number(1, t, Some(30_000.0), wh(true));
        h.number(1, t + MINUTE, Some(1_000.0), wh(true));
        h.number(1, t + 2 * MINUTE, Some(1_020.0), wh(true));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.sum, r.flags), (Some(20.0), flag::TOO_FAST), "{r:?}");
        let all: f64 = sums(&h, 1).iter().map(|x| x.1).sum();
        assert!(close(all, 20.0), "{all}");
    }

    /// A reading that comes late, older than the reading before it but in
    /// the period that runs, is dropped (`older`): it is no drop of the
    /// meter, and the climb back is not counted again.
    #[test]
    fn a_late_reading_within_the_period_is_dropped() {
        let mut h = History::default();
        let t0 = at("2026-11-02T10:00:00Z");
        h.number(1, t0, Some(5_000.0), wh(false));
        h.number(1, t0 + 6 * MINUTE, Some(5_300.0), wh(false));
        h.number(1, t0 + 3 * MINUTE, Some(5_150.0), wh(false));
        h.number(1, t0 + 8 * MINUTE, Some(5_310.0), wh(false));
        // The reading at 10:00 closes the hour from 09:00.
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.sum, r.flags, r.n),
            (Some(310.0), flag::OLDER, Some(2)),
            "{r:?}"
        );
        let five: f64 = rows(&h, 1, false).values().filter_map(|r| r.sum).sum();
        assert!(close(five, 310.0), "{five}");
        // All four in one 5 minutes.
        h.number(2, t0, Some(5_000.0), wh(false));
        h.number(2, t0 + 2 * MINUTE, Some(5_300.0), wh(false));
        h.number(2, t0 + MINUTE, Some(5_150.0), wh(false));
        h.number(2, t0 + 3 * MINUTE, Some(5_310.0), wh(false));
        let r = h.running_stats(2, false).unwrap();
        assert_eq!((r.sum, r.flags), (Some(310.0), flag::OLDER), "{r:?}");
    }

    /// A power cut after a gap was spread loses no energy: the rows of the
    /// gap's hours were written with the level the spread gives the meter
    /// at their end, so the newest of them, the seed after the cut, counts
    /// on from there; the hours and the 5 minutes add up to what the meter
    /// counted.
    #[tokio::test(flavor = "current_thread")]
    async fn a_power_cut_after_a_spread_gap_loses_no_energy() {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let t0 = at("2026-11-02T10:00:00Z");
        let write = |p: Pending| db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()));
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        // An orderly stop at 10:25.
        write(h.take(true, t0 + 25 * MINUTE)).await.unwrap();
        // Started at 13:25; the batch writes what ended.
        let mut h = History::default();
        h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
        h.number(1, t0 + 3 * HOUR + 30 * MINUTE, Some(1_400.0), wh(false));
        h.number(1, t0 + 3 * HOUR + 50 * MINUTE, Some(1_500.0), wh(false));
        write(h.take(false, t0 + 3 * HOUR + 51 * MINUTE)).await.unwrap();
        // The power is cut at 13:55: what runs is lost. Started again.
        let mut h = History::default();
        h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
        h.number(1, t0 + 4 * HOUR + 10 * MINUTE, Some(1_600.0), wh(false));
        write(h.take(true, t0 + 4 * HOUR + 11 * MINUTE)).await.unwrap();
        for table in ["stat_hour", "stat_5min"] {
            let all = db
                .call(move |dbs| {
                    dbs.stats
                        .query_row(
                            &format!("SELECT total(sum) FROM {table} WHERE value_id = 1"),
                            [],
                            |r| r.get::<_, f64>(0),
                        )
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap();
            assert!(close(all, 600.0), "{table}: {all} of 600");
        }
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An hour rebuilt after a power cut from 5-minute rows that are only a
    /// gap's share, with no reading and no flag (a plug that stayed online
    /// and still), is written when it ends: the hours hold what the 5
    /// minutes hold, hour by hour.
    #[tokio::test(flavor = "current_thread")]
    async fn a_power_cut_keeps_an_hour_rebuilt_from_a_share_alone() {
        let t0 = at("2026-11-02T17:00:00Z");
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0 + 10 * MINUTE, Some(10_000.0), wh(true));
        h.number(1, t0 + 3 * HOUR + 10 * MINUTE, Some(10_180.0), wh(true));
        // The batch writes the gap's shares up to 20:05.
        write(&db, h.take(false, t0 + 3 * HOUR + 10 * MINUTE + 30_000)).await;
        // The reading at 21:05 ends the hour from 20:00, and the power is cut
        // before the next batch.
        h.number(1, t0 + 4 * HOUR + 5 * MINUTE, Some(10_200.0), wh(true));
        drop(h);
        let mut h = History::default();
        h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
        // The module sends its last reading again, then reads on.
        h.number(1, t0 + 4 * HOUR + 5 * MINUTE, Some(10_200.0), wh(true));
        h.number(1, t0 + 4 * HOUR + 30 * MINUTE, Some(10_210.0), wh(true));
        write(&db, h.take(true, t0 + 4 * HOUR + 31 * MINUTE)).await;
        let hours = stored_by_hour(&db, "stat_hour").await;
        let fives = stored_by_hour(&db, "stat_5min").await;
        assert_eq!(hours.len(), fives.len(), "hourly {hours:?}, 5-minute {fives:?}");
        for ((t, x), (ft, fx)) in hours.iter().zip(&fives) {
            assert!(t == ft && close(*x, *fx), "hourly {hours:?}, 5-minute {fives:?}");
        }
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, 210.0), "{table}: {all} of 210");
        }
        gone(db, dir);
    }

    /// A stored row of a period after the clock (once written for a
    /// reading stamped in the future) is no seed: the readings of now
    /// count, from a fresh start.
    #[test]
    fn a_stored_row_after_the_clock_is_no_seed() {
        let now = homesm_base::time::now_ms();
        let hour = now - now.rem_euclid(HOUR);
        let ahead = hour + 365 * DAY;
        let mut h = History::default();
        h.seed(vec![
            (
                true,
                StatRow {
                    value_id: 1,
                    start: ahead,
                    sum: Some(1.0),
                    last: Some(1_001.0),
                    n: Some(1),
                    ..StatRow::default()
                },
            ),
            (
                false,
                StatRow {
                    value_id: 1,
                    start: ahead,
                    sum: Some(1.0),
                    last: Some(1_001.0),
                    n: Some(1),
                    ..StatRow::default()
                },
            ),
        ]);
        h.number(1, hour, Some(1_100.0), wh(false));
        h.number(1, hour + MINUTE, Some(1_200.0), wh(false));
        // The reading on the hour closes the hour before.
        let r = h.running_stats(1, true).unwrap();
        assert_eq!((r.start, r.sum, r.n), (hour, Some(100.0), Some(1)), "{r:?}");
    }

    /// A meter that reads 0 once (a reboot, a read error) and then its old
    /// level again never started again: what it counts is what it rose
    /// above its level before, for a part of any limit and readings of any
    /// pace, and the climb back says so (`suspect`). A counter that starts
    /// again for real and climbs back past its old level counts all of it.
    #[test]
    fn a_meter_back_from_a_false_zero_counts_only_its_rise() {
        let t0 = at("2026-11-02T10:00:00Z");
        for (what, kind, every) in [
            ("other energy, 60 s", wh(false), MINUTE),
            ("other energy, 10 s", wh(false), 10_000),
            ("other energy, 5 min", wh(false), 5 * MINUTE),
            ("a plug, 60 s", wh(true), MINUTE),
        ] {
            let mut h = History::default();
            h.number(1, t0, Some(40_000.0), kind);
            h.number(1, t0 + every, Some(0.0), kind);
            for k in 1..=18 {
                h.number(1, t0 + (k + 1) * every, Some(40_000.0 + 10.0 * k as f64), kind);
            }
            for hour in [true, false] {
                let rows = rows(&h, 1, hour);
                let counted: f64 = rows.values().filter_map(|r| r.sum).sum();
                assert!(
                    close(counted, 180.0),
                    "{what}, hourly {hour}: {counted}: {rows:?}"
                );
                let flags = rows.values().fold(0, |f, r| f | r.flags);
                assert_eq!(flags, flag::RESET | flag::SUSPECT, "{what}: {rows:?}");
            }
        }
        // Back after more readings of 0 and a few small ones: what those
        // counted is not counted again.
        let mut h = History::default();
        for (k, x) in [40_000.0, 0.0, 0.0, 3.0, 40_010.0, 40_020.0]
            .into_iter()
            .enumerate()
        {
            h.number(2, t0 + k as i64 * MINUTE, Some(x), wh(false));
        }
        assert_eq!(sums(&h, 2), vec![(t0 - HOUR, 0.0), (t0, 20.0)]);
        // A counter of the day: falls to 0, climbs back past yesterday's
        // level, and every step counts.
        let mut h = History::default();
        h.number(3, t0, Some(3_000.0), wh(false));
        for k in 0..=35 {
            h.number(3, t0 + (k + 1) * 10 * MINUTE, Some(100.0 * k as f64), wh(false));
        }
        let all: f64 = sums(&h, 3).iter().map(|x| x.1).sum();
        assert!(close(all, 3_500.0), "{:?}", sums(&h, 3));
        // Read once a day, back near its level a day later: counted.
        let mut h = History::default();
        h.number(4, t0, Some(3_000.0), wh(false));
        h.number(4, t0 + MINUTE, Some(0.0), wh(false));
        h.number(4, t0 + MINUTE + DAY + HOUR, Some(2_990.0), wh(false));
        let all: f64 = sums(&h, 4).iter().map(|x| x.1).sum();
        assert!(close(all, 2_990.0), "{:?}", sums(&h, 4));
    }

    /// Each period's `sum` of a value in a stored table, added up per hour.
    async fn stored_by_hour(db: &crate::db::Db, table: &'static str) -> Vec<(i64, f64)> {
        let rows = db
            .call(move |dbs| {
                let mut st = dbs
                    .stats
                    .prepare(&format!(
                        "SELECT start, sum FROM {table} WHERE value_id = 1 ORDER BY start"
                    ))
                    .map_err(|e| e.to_string())?;
                let rows = st
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?)))
                    .map_err(|e| e.to_string())?;
                Ok(rows.flatten().collect::<Vec<_>>())
            })
            .await
            .unwrap();
        let mut out: std::collections::BTreeMap<i64, f64> = std::collections::BTreeMap::new();
        for (start, sum) in rows {
            *out.entry(start - start.rem_euclid(HOUR)).or_default() += sum.unwrap_or(0.0);
        }
        out.into_iter().collect()
    }

    /// Started again after a gap, a stop in order or a power cut, the energy
    /// since is spread evenly from the last reading of the newest stored 5
    /// minutes (its run tells when that was), the same in the hourly and
    /// the 5-minute rows: they give the same hours. The hour the core
    /// stopped in takes its share, and after a power cut it is rebuilt from
    /// its 5-minute rows. With only an hourly row, the spread starts at the
    /// end of its hour.
    #[tokio::test(flavor = "current_thread")]
    async fn a_restart_after_a_gap_spreads_the_hours_as_the_five_minutes() {
        let t0 = at("2026-11-02T10:00:00Z");
        for orderly in [true, false] {
            let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
            std::fs::create_dir_all(dir.join("history")).unwrap();
            let db = crate::db::Db::open(&dir).unwrap();
            let write = |p: Pending| db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()));
            let mut h = History::default();
            h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
            h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
            // At 10:22 an orderly stop writes what runs; a power cut loses
            // it, after the batch wrote what ended.
            write(h.take(orderly, t0 + 22 * MINUTE)).await.unwrap();
            let mut h = History::default();
            h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
            h.number(1, t0 + 3 * HOUR + 30 * MINUTE, Some(1_400.0), wh(false));
            write(h.take(true, t0 + 3 * HOUR + 31 * MINUTE)).await.unwrap();
            let hours = stored_by_hour(&db, "stat_hour").await;
            let fives = stored_by_hour(&db, "stat_5min").await;
            // From 10:20 (10:05 after the cut, which lost the 5 minutes of
            // 10:20) to 13:30, evenly.
            let (from, all, before) = if orderly {
                (t0 + 20 * MINUTE, 300.0, 100.0)
            } else {
                (t0 + 5 * MINUTE, 400.0, 0.0)
            };
            let span = (t0 + 3 * HOUR + 30 * MINUTE - from) as f64;
            let share = |a: i64, b: i64| all * (b - a) as f64 / span;
            let want = [
                (t0, before + share(from, t0 + HOUR)),
                (t0 + HOUR, share(0, HOUR)),
                (t0 + 2 * HOUR, share(0, HOUR)),
                (t0 + 3 * HOUR, share(0, 30 * MINUTE)),
            ];
            for (what, got) in [("hourly", &hours), ("5-minute", &fives)] {
                assert_eq!(got.len(), 4, "orderly {orderly}, {what}: {got:?}");
                for ((t, x), (wt, wx)) in got.iter().zip(want) {
                    assert!(
                        *t == wt && (x - wx).abs() < 1e-6,
                        "orderly {orderly}, {what}: {got:?}, not {want:?}"
                    );
                }
            }
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
        // Only an hourly row stored: it stands for the 5 minutes too, from
        // the end of its hour. Its 5-minute rows gone, written as a batch
        // writes it with its last 5 minutes, which the purge then deletes;
        // or imported, as a package's import writes it with its pointer.
        for imported in [false, true] {
            let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
            std::fs::create_dir_all(dir.join("history")).unwrap();
            let db = crate::db::Db::open(&dir).unwrap();
            let total = |start: i64| StatRow {
                value_id: 1,
                start,
                mean: None,
                min: None,
                max: None,
                sum: Some(100.0),
                last: Some(1_100.0),
                n: Some(2),
                flags: 0,
                high: None,
            };
            let stored = Pending::stats_only(
                vec![(true, total(t0)), (false, total(t0 + 55 * MINUTE))],
                Vec::new(),
                Vec::new(),
            );
            db.call(move |dbs| {
                if imported {
                    dbs.stats
                        .execute(
                            &format!(
                                "INSERT OR IGNORE INTO stat_hour (d, value_id, start, mean, min, max, sum, last)
                                 VALUES (?1 / {HOUR_BUCKET}, 1, ?1, NULL, NULL, NULL, 100, 1100)"
                            ),
                            params![t0],
                        )
                        .map_err(|e| e.to_string())?;
                    set_pointer(&dbs.stats, true, 1, t0, t0 + HOUR).map_err(|e| e.to_string())?;
                } else {
                    History::flush_at(stored, dbs, t0 + HOUR).map_err(|e| e.0.clone())?;
                    while dbs.purge_stat_5min(t0 + HOUR)?.is_some() {}
                }
                Ok(())
            })
            .await
            .unwrap();
            assert!(
                stored_by_hour(&db, "stat_5min").await.is_empty(),
                "imported {imported}"
            );
            let mut h = History::default();
            h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
            h.number(1, t0 + 3 * HOUR + 30 * MINUTE, Some(1_400.0), wh(false));
            let p = h.take(true, t0 + 3 * HOUR + 31 * MINUTE);
            db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
                .await
                .unwrap();
            let after = |all: Vec<(i64, f64)>| all.into_iter().filter(|x| x.0 > t0).collect::<Vec<_>>();
            let want = vec![(t0 + HOUR, 120.0), (t0 + 2 * HOUR, 120.0), (t0 + 3 * HOUR, 60.0)];
            assert_eq!(
                after(stored_by_hour(&db, "stat_hour").await),
                want,
                "imported {imported}"
            );
            assert_eq!(
                stored_by_hour(&db, "stat_5min").await,
                want,
                "imported {imported}"
            );
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A statistics file of its own, in a folder removed by [`gone`].
    fn temp_db() -> (crate::db::Db, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("homesm-history-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        (crate::db::Db::open(&dir).unwrap(), dir)
    }

    fn gone(db: crate::db::Db, dir: std::path::PathBuf) {
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn write(db: &crate::db::Db, p: Pending) {
        db.call(move |dbs| History::flush(p, dbs).map_err(|e| e.0.clone()))
            .await
            .unwrap();
    }

    /// An orderly stop at `now`, and a start that goes on from what it
    /// wrote, for value 1.
    async fn restart(db: &crate::db::Db, h: &mut History, now: i64) -> History {
        write(db, h.take(true, now)).await;
        let mut h = History::default();
        h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
        h
    }

    /// What value 1's rows of a stored table add up to.
    async fn stored_total(db: &crate::db::Db, table: &'static str) -> f64 {
        db.call(move |dbs| {
            dbs.stats
                .query_row(
                    &format!("SELECT total(sum) FROM {table} WHERE value_id = 1"),
                    [],
                    |r| r.get::<_, f64>(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    }

    /// The energy of the whole home (43 kW).
    fn whole() -> Option<StatKind> {
        Some(StatKind::Total(TotalRule::of(Some("watt_hour"), false, true)))
    }

    /// A meter that read 0 once and was stopped before it came back: after
    /// the restart its level from before is still known, so it counts only
    /// what it rose above it, in both tables, a short stop or a long one.
    #[tokio::test(flavor = "current_thread")]
    async fn a_false_zero_before_a_restart_counts_only_the_rise() {
        let t0 = at("2026-11-02T10:00:00Z");
        for (what, kind, down) in [
            ("other energy, 3 min", wh(false), 3 * MINUTE),
            ("whole home, 3 h", whole(), 3 * HOUR),
        ] {
            let (db, dir) = temp_db();
            let mut h = History::default();
            h.number(1, t0 + 5 * MINUTE, Some(40_000.0), kind);
            h.number(1, t0 + 6 * MINUTE, Some(0.0), kind);
            let mut h = restart(&db, &mut h, t0 + 7 * MINUTE).await;
            h.number(1, t0 + 7 * MINUTE + down, Some(40_010.0), kind);
            h.number(1, t0 + 8 * MINUTE + down, Some(40_020.0), kind);
            write(&db, h.take(true, t0 + 9 * MINUTE + down)).await;
            for table in ["stat_hour", "stat_5min"] {
                let all = stored_total(&db, table).await;
                assert!(close(all, 20.0), "{what}, {table}: {all}");
            }
            gone(db, dir);
        }
    }

    /// A stored row of a period after the clock hides no stored row of
    /// now: the running hour stored at a stop goes on after the start.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stored_row_after_the_clock_hides_no_seed() {
        let now = homesm_base::time::now_ms();
        let hour = now - now.rem_euclid(HOUR) - HOUR;
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, hour + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, hour + 20 * MINUTE, Some(1_100.0), wh(false));
        write(&db, h.take(true, hour + 25 * MINUTE)).await;
        let ahead = hour + 30 * DAY;
        db.call(move |dbs| {
            for table in ["stat_hour", "stat_5min"] {
                dbs.stats
                    .execute(
                        &format!(
                            "INSERT INTO {table} ({}, value_id, start, sum, last, n) VALUES (?1 / {}, 1, ?1, 1, 900, 1)",
                            stat_bucket(table).0,
                            stat_bucket(table).1
                        ),
                        params![ahead],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
        let mut h = History::default();
        h.seed(db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap());
        h.number(1, hour + 40 * MINUTE, Some(1_150.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.start, r.sum, r.n, r.flags),
            (hour, Some(150.0), Some(3), flag::RESTARTED),
            "{r:?}"
        );
        gone(db, dir);
    }

    /// A run stored for a period after the clock (once written while the
    /// hub's clock ran ahead, then put right) is replaced by the next run
    /// written, so after a restart the total goes on from that: the module
    /// sending its last reading again at its own time is a repeat, as the
    /// run says when it came.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stored_run_after_the_clock_is_replaced() {
        let now = homesm_base::time::now_ms();
        let hour = now - now.rem_euclid(HOUR) - HOUR;
        let ahead = hour + 30 * DAY;
        let (db, dir) = temp_db();
        db.call(move |dbs| {
            dbs.stats
                .execute(
                    "INSERT INTO stat_run (value_id, start, run) VALUES (1, ?1, ?2)",
                    params![ahead, format!(r#"{{"seen":{},"at":{}}}"#, ahead + 1, ahead + 1)],
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        let last = hour + 20 * MINUTE + 30_000;
        let mut h = History::default();
        h.number(1, hour + 5 * MINUTE + 30_000, Some(1_000.0), wh(false));
        h.number(1, last, Some(1_100.0), wh(false));
        write(&db, h.take(true, hour + 25 * MINUTE)).await;
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        assert_eq!(
            seeds.runs.iter().map(|r| (r.start, r.seen)).collect::<Vec<_>>(),
            vec![(hour + 20 * MINUTE, last)],
            "{seeds:?}"
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, last, Some(1_100.0), wh(false));
        h.number(1, hour + 40 * MINUTE, Some(1_150.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.start, r.sum, r.n, r.flags),
            (hour, Some(150.0), Some(3), flag::RESTARTED),
            "{r:?}"
        );
        gone(db, dir);
    }

    /// A plug near its limit stopped for a few minutes, the stop across a
    /// 5-minute boundary or not: the first step after the start is timed
    /// from the last reading before the stop, as it would be had the core
    /// not stopped, so nothing is dropped as too fast.
    #[tokio::test(flavor = "current_thread")]
    async fn a_quick_restart_of_a_plug_near_its_limit_loses_nothing() {
        let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
        for (what, watts, last, back) in [
            ("3 kW, 10:56 to 11:00:10", 3_000.0, t("10:56:00"), t("11:00:10")),
            (
                "2.3 kW, 10:55:30 to 11:00:10",
                2_300.0,
                t("10:55:30"),
                t("11:00:10"),
            ),
            ("3 kW, 10:31 to 10:35:10", 3_000.0, t("10:31:00"), t("10:35:10")),
        ] {
            let (db, dir) = temp_db();
            let first = last - 6 * MINUTE;
            let level = |t: i64| 1_000.0 + watts * (t - first) as f64 / HOUR as f64;
            let mut h = History::default();
            let mut at = first;
            while at <= last {
                h.number(1, at, Some(level(at)), wh(true));
                at += 10_000;
            }
            let mut h = restart(&db, &mut h, last + 5_000).await;
            let mut at = back;
            while at <= back + 10 * MINUTE {
                h.number(1, at, Some(level(at)), wh(true));
                at += 10_000;
            }
            write(&db, h.take(true, back + 11 * MINUTE)).await;
            let rose = level(at - 10_000) - level(first);
            for table in ["stat_hour", "stat_5min"] {
                let all = stored_total(&db, table).await;
                assert!(close(all, rose), "{what}, {table}: {all} of {rose}");
            }
            gone(db, dir);
        }
    }

    /// The hour the core stopped in goes on from when its last reading came,
    /// as its 5 minutes do and as it would without the stop: a step held as
    /// too fast is still held, and a late reading older than the last one
    /// is dropped, so both tables give what the meter rose.
    #[tokio::test(flavor = "current_thread")]
    async fn the_hour_the_core_stopped_in_goes_on_as_its_five_minutes() {
        let t0 = at("2026-11-02T10:00:00Z");
        let s = |x: i64| t0 + x * 1_000;
        // A plug's jump of 1 kWh in 10 s, held as too fast at the stop.
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, s(1_200), Some(1_000.0), wh(true));
        h.number(1, s(1_210), Some(2_000.0), wh(true));
        let mut h = restart(&db, &mut h, s(1_220)).await;
        for (k, x) in [(1_260, 2_001.0), (1_320, 2_002.0), (1_380, 2_003.0)] {
            h.number(1, s(k), Some(x), wh(true));
        }
        write(&db, h.take(true, s(1_400))).await;
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, 3.0), "held step, {table}: {all}");
        }
        gone(db, dir);
        // A late reading after the start, older than the last one stored.
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 30 * MINUTE, Some(1_500.0), wh(false));
        let mut h = restart(&db, &mut h, t0 + 31 * MINUTE).await;
        h.number(1, t0 + 15 * MINUTE, Some(1_375.0), wh(false));
        h.number(1, t0 + 40 * MINUTE, Some(1_600.0), wh(false));
        write(&db, h.take(true, t0 + 41 * MINUTE)).await;
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, 600.0), "late reading, {table}: {all}");
        }
        gone(db, dir);
    }

    /// Stopped between two readings on a period's start, a total goes on
    /// from the run stored with the 5 minutes the first one closed: the
    /// reading at 10:00 is the hour from 09:00's newest, and those at 10:05
    /// and 11:00 after the start close the 5 minutes from 10:00 and the
    /// hour from 10:00. Nothing is counted twice or lost, and the module's
    /// sending the 10:00 reading again is a repeat.
    #[tokio::test(flavor = "current_thread")]
    async fn a_restart_between_two_readings_on_the_hour_loses_nothing() {
        let t0 = at("2026-11-02T10:00:00Z");
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0 - 30 * MINUTE, Some(900.0), wh(false));
        h.number(1, t0, Some(1_000.0), wh(false));
        write(&db, h.take(true, t0 + 2 * MINUTE)).await;
        let seeds = db.call(|dbs| read_seeds(dbs, &[1])).await.unwrap();
        assert_eq!(
            seeds.runs.iter().map(|r| (r.start, r.seen)).collect::<Vec<_>>(),
            vec![(t0 - FIVE_MIN, t0)],
            "{seeds:?}"
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, t0, Some(1_000.0), wh(false));
        h.number(1, t0 + 5 * MINUTE, Some(1_010.0), wh(false));
        h.number(1, t0 + HOUR, Some(1_100.0), wh(false));
        write(&db, h.take(true, t0 + HOUR + MINUTE)).await;
        assert_eq!(
            stored_by_hour(&db, "stat_hour").await,
            [(t0 - HOUR, 100.0), (t0, 100.0)]
        );
        assert_eq!(
            stored_by_hour(&db, "stat_5min").await,
            [(t0 - HOUR, 100.0), (t0, 100.0)]
        );
        let hours = db
            .call(move |dbs| read_stats(dbs, 1, t0 - HOUR, t0, true, 10))
            .await
            .unwrap()
            .rows;
        let got: Vec<_> = hours.iter().map(|r| (r.start, r.n, r.last, r.flags)).collect();
        assert_eq!(
            got,
            [
                (t0 - HOUR, Some(2), Some(1_000.0), 0),
                (t0, Some(2), Some(1_100.0), 0)
            ]
        );
        gone(db, dir);
    }

    // ------------------------------------------------------------------ stat_run and the seeds

    /// The seeds of value 1 read through `stat_run` at `now`, checked to be
    /// those the older program read by searching each total's rows (the same file,
    /// with no row a clock that ran ahead left).
    async fn seeds_as_before(db: &crate::db::Db, now: i64) -> Seeds {
        db.call(move |dbs| {
            let new = read_seeds_at(&dbs.stats, &[1], now)?;
            let old = read_seeds_keyed_by_value(&dbs.stats, &[1], now);
            assert_eq!(seeds_used(&new), seeds_used(&old));
            Ok(new)
        })
        .await
        .unwrap()
    }

    /// Value 1's pointers: the newest 5 minutes' start, whether a run goes
    /// with it, and the newest hour's start.
    async fn pointers(db: &crate::db::Db) -> Option<(Option<i64>, bool, Option<i64>)> {
        db.call(|dbs| {
            dbs.stats
                .query_row(
                    "SELECT start, run IS NOT NULL, h_start FROM stat_run WHERE value_id = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    }

    /// A batch written at `now` by the clock.
    async fn write_at(db: &crate::db::Db, p: Pending, now: i64) {
        db.call(move |dbs| History::flush_at(p, dbs, now).map_err(|e| e.0.clone()))
            .await
            .unwrap();
    }

    /// After a restart, a gap of 14 days puts its energy into the first
    /// hour after it, flagged `gap`, in both tables.
    #[tokio::test(flavor = "current_thread")]
    async fn a_gap_of_two_weeks_after_a_restart_goes_to_the_hour_after_it() {
        let t0 = at("2026-10-01T10:00:00Z");
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        write(&db, h.take(true, t0 + 25 * MINUTE)).await;
        let mut h = History::default();
        h.seed(seeds_as_before(&db, homesm_base::time::now_ms()).await);
        let back = t0 + 14 * DAY + 30 * MINUTE;
        h.number(1, back, Some(1_500.0), wh(false));
        write(&db, h.take(true, back + MINUTE)).await;
        for (table, start) in [("stat_hour", t0 + 14 * DAY), ("stat_5min", back - 5 * MINUTE)] {
            let r = db
                .call(move |dbs| {
                    dbs.stats
                        .query_row(
                            &format!("SELECT sum, flags FROM {table} WHERE value_id = 1 AND start = ?1"),
                            [start],
                            |r| Ok((r.get::<_, f64>(0)?, r.get::<_, u32>(1)?)),
                        )
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap();
            assert!(close(r.0, 400.0) && r.1 & flag::GAP != 0, "{table}: {r:?}");
            assert!(close(stored_total(&db, table).await, 500.0), "{table}");
        }
        assert_eq!(
            pointers(&db).await,
            Some((Some(back - 5 * MINUTE), true, Some(t0 + 14 * DAY)))
        );
        gone(db, dir);
    }

    /// A power cut mid-hour, and one across midnight, lose no energy: each
    /// table adds up to what the meter rose, and the seeds after the cut
    /// are those the older program read.
    #[tokio::test(flavor = "current_thread")]
    async fn a_power_cut_mid_hour_or_across_midnight_loses_no_energy() {
        for (what, t0) in [
            ("mid-hour", at("2026-10-01T10:00:00Z")),
            ("across midnight", at("2026-10-01T23:30:00Z")),
        ] {
            let (db, dir) = temp_db();
            let mut h = History::default();
            h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
            h.number(1, t0 + 25 * MINUTE, Some(1_100.0), wh(false));
            h.number(1, t0 + 40 * MINUTE, Some(1_200.0), wh(false));
            // The batch writes what ended; then the power is cut.
            write(&db, h.take(false, t0 + 41 * MINUTE)).await;
            let mut h = History::default();
            h.seed(seeds_as_before(&db, homesm_base::time::now_ms()).await);
            h.number(1, t0 + 50 * MINUTE, Some(1_300.0), wh(false));
            h.number(1, t0 + 100 * MINUTE, Some(1_400.0), wh(false));
            write(&db, h.take(true, t0 + 101 * MINUTE)).await;
            for table in ["stat_hour", "stat_5min"] {
                let all = stored_total(&db, table).await;
                assert!(close(all, 400.0), "{what}, {table}: {all} of 400");
            }
            gone(db, dir);
        }
    }

    /// A drop that lasted a day moves the base to a level equal to the last
    /// reading: the newest rows say so, and after a restart the next rise
    /// counts from it, as without the restart.
    #[tokio::test(flavor = "current_thread")]
    async fn a_rebase_at_an_unchanged_level_keeps_its_mark_after_a_restart() {
        let t0 = at("2026-10-01T10:00:00Z");
        let feed = |h: &mut History, upto: usize| {
            h.number(1, t0, Some(10_000.0), wh(false));
            for k in 0..upto as i64 {
                h.number(1, t0 + 10 * MINUTE + k * HOUR, Some(9_950.0), wh(false));
            }
        };
        let end = t0 + 10 * MINUTE + 24 * HOUR;
        // Without a restart.
        let mut alone = History::default();
        feed(&mut alone, 25);
        alone.number(1, end + 10 * MINUTE, Some(10_000.0), wh(false));
        let want: f64 = rows(&alone, 1, true).values().filter_map(|r| r.sum).sum();
        assert!(close(want, 50.0), "{want}");
        assert!(
            rows(&alone, 1, true)
                .values()
                .any(|r| r.flags & flag::REBASED != 0)
        );
        // With one right after the rebase.
        let (db, dir) = temp_db();
        let mut h = History::default();
        feed(&mut h, 25);
        write(&db, h.take(true, end + MINUTE)).await;
        let seeds = seeds_as_before(&db, homesm_base::time::now_ms()).await;
        assert!(
            seeds
                .rows
                .iter()
                .all(|(_, r)| r.high.is_none() && r.last == Some(9_950.0)),
            "{seeds:?}"
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, end + 10 * MINUTE, Some(10_000.0), wh(false));
        write(&db, h.take(true, end + 11 * MINUTE)).await;
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, want), "{table}: {all} of {want}");
        }
        gone(db, dir);
    }

    /// The share of a gap written after the newest run, for a later period,
    /// is the newest row: its pointer has no run, and the seeds are wave
    /// 36's. A late hourly row, older than the newest one, moves no
    /// pointer back, written by the core or brought in by a package.
    #[tokio::test(flavor = "current_thread")]
    async fn a_later_share_clears_the_run_and_an_older_row_moves_no_pointer() {
        let t0 = at("2026-10-01T10:00:00Z");
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        write(&db, h.take(false, t0 + 21 * MINUTE)).await;
        assert_eq!(pointers(&db).await, Some((Some(t0), true, None)));
        // Three hours later: the gap's shares up to 13:25 are written with
        // the run of the 5 minutes from 10:15, written after them.
        h.number(1, t0 + 3 * HOUR + 30 * MINUTE, Some(1_400.0), wh(false));
        let p = h.take(false, t0 + 3 * HOUR + 31 * MINUTE);
        assert!(p.runs.iter().any(|r| r.start == t0 + 15 * MINUTE), "{:?}", p.runs);
        write(&db, p).await;
        assert_eq!(
            pointers(&db).await,
            Some((Some(t0 + 3 * HOUR + 20 * MINUTE), false, Some(t0 + 2 * HOUR)))
        );
        let seeds = seeds_as_before(&db, homesm_base::time::now_ms()).await;
        assert!(seeds.runs.is_empty(), "{seeds:?}");
        // A late hourly row of the hour from 09:00, by the core and by an
        // import.
        let late = StatRow {
            value_id: 1,
            start: t0 - HOUR,
            sum: Some(5.0),
            last: Some(995.0),
            n: Some(1),
            ..StatRow::default()
        };
        let mut p = Pending::stats_only(vec![(true, late)], Vec::new(), Vec::new());
        p.stats.push((
            false,
            StatRow {
                start: t0 - 5 * MINUTE,
                ..late
            },
        ));
        write(&db, p).await;
        db.call(move |dbs| {
            set_pointer(&dbs.stats, true, 1, t0 - 2 * HOUR, homesm_base::time::now_ms())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        assert_eq!(
            pointers(&db).await,
            Some((Some(t0 + 3 * HOUR + 20 * MINUTE), false, Some(t0 + 2 * HOUR)))
        );
        gone(db, dir);
    }

    /// A total whose newest 5-minute row the purge deleted seeds as the older program
    /// seeded it: from its hourly row alone.
    #[tokio::test(flavor = "current_thread")]
    async fn a_total_whose_newest_five_minutes_were_purged_seeds_from_its_hour() {
        let now = homesm_base::time::now_ms();
        let t0 = now - now.rem_euclid(HOUR) - 12 * DAY;
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, t0 + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, t0 + 20 * MINUTE, Some(1_100.0), wh(false));
        write(&db, h.take(true, t0 + 25 * MINUTE)).await;
        let before = now - crate::KEEP_HISTORY_MS;
        while db
            .call(move |dbs| dbs.purge_stat_5min(before))
            .await
            .unwrap()
            .is_some()
        {}
        assert_eq!(
            pointers(&db).await,
            Some((Some(t0 + 15 * MINUTE), true, Some(t0)))
        );
        let seeds = seeds_as_before(&db, now).await;
        assert_eq!(
            seeds
                .rows
                .iter()
                .map(|(hour, r)| (*hour, r.start))
                .collect::<Vec<_>>(),
            vec![(true, t0)],
            "{seeds:?}"
        );
        gone(db, dir);
    }

    /// A clock that ran ahead left rows 30 days after the clock, written
    /// last: at the restart the pointers are after the clock, so the seeds
    /// are the newest rows by the clock, the running hour of now with its
    /// sum, restarted; the next rows written take the pointers back.
    #[tokio::test(flavor = "current_thread")]
    async fn rows_left_by_a_clock_that_ran_ahead_hide_no_seed() {
        let now = homesm_base::time::now_ms();
        let hour = now - now.rem_euclid(HOUR) - HOUR;
        let ahead = hour + 30 * DAY;
        let (db, dir) = temp_db();
        let mut h = History::default();
        h.number(1, hour + 5 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, hour + 20 * MINUTE, Some(1_100.0), wh(false));
        write(&db, h.take(true, hour + 25 * MINUTE)).await;
        // The clock 30 days ahead.
        let mut h = History::default();
        h.number(1, ahead + 5 * MINUTE, Some(1_100.0), wh(false));
        h.number(1, ahead + 20 * MINUTE, Some(1_120.0), wh(false));
        write_at(&db, h.take(true, ahead + 25 * MINUTE), ahead + 25 * MINUTE).await;
        assert_eq!(
            pointers(&db).await,
            Some((Some(ahead + 15 * MINUTE), true, Some(ahead)))
        );
        // Put right, the core starts again.
        let seeds = db
            .call(move |dbs| read_seeds_at(&dbs.stats, &[1], now))
            .await
            .unwrap();
        assert!(seeds.runs.is_empty(), "no run after the clock: {seeds:?}");
        assert!(
            seeds.rows.iter().all(|(_, r)| r.start <= hour + 15 * MINUTE),
            "{seeds:?}"
        );
        let mut h = History::default();
        h.seed(seeds);
        h.number(1, hour + 40 * MINUTE, Some(1_150.0), wh(false));
        let r = h.running_stats(1, true).unwrap();
        assert_eq!(
            (r.start, r.sum, r.n, r.flags),
            (hour, Some(150.0), Some(3), flag::RESTARTED),
            "{r:?}"
        );
        write(&db, h.take(true, hour + 41 * MINUTE)).await;
        assert_eq!(
            pointers(&db).await,
            Some((Some(hour + 35 * MINUTE), true, Some(hour)))
        );
        gone(db, dir);
    }

    /// Rows a clock 30 days ahead wrote stay in the tables at its times;
    /// the clock put right, real rows go on, and real time passes the stale
    /// rows' times. A power cut then, and a start: the seed is the last
    /// real row, not the stale rows now before the clock, and no energy is
    /// counted twice, in the hour rebuilt at the start or after it.
    #[tokio::test(flavor = "current_thread")]
    async fn real_time_passing_rows_left_by_a_clock_ahead_counts_nothing_twice() {
        let now = homesm_base::time::now_ms();
        let t = now - now.rem_euclid(HOUR) - 40 * DAY;
        let a = t + 30 * DAY;
        let (db, dir) = temp_db();
        // At real time t the clock says a: two readings, written.
        let mut h = History::default();
        h.number(1, a + 40 * MINUTE, Some(1_000.0), wh(false));
        h.number(1, a + 55 * MINUTE, Some(1_010.0), wh(false));
        write_at(&db, h.take(true, a + 56 * MINUTE), a + 56 * MINUTE).await;
        // Put right an hour later, the core starts with no seed by its clock.
        let seeds = db
            .call(move |dbs| read_seeds_at(&dbs.stats, &[1], t + HOUR))
            .await
            .unwrap();
        assert!(seeds.rows.is_empty() && seeds.runs.is_empty(), "{seeds:?}");
        // Real readings every half hour up to a + 30 min, a day a batch.
        let level = |at: i64| 1_020.0 + 5.0 * ((at - t - HOUR) / (30 * MINUTE)) as f64;
        let mut h = History::default();
        let mut at = t + HOUR;
        while at <= a + 30 * MINUTE {
            h.number(1, at, Some(level(at)), wh(false));
            if (at - t).rem_euclid(DAY) == 0 || at == a + 30 * MINUTE {
                write_at(&db, h.take(false, at + MINUTE), at + MINUTE).await;
            }
            at += 30 * MINUTE;
        }
        assert_eq!(
            pointers(&db).await,
            Some((Some(a - 5 * MINUTE), true, Some(a - HOUR))),
            "the last real rows"
        );
        // The power is cut; the start comes after the stale rows' times.
        let start = a + 2 * HOUR;
        let seeds = db
            .call(move |dbs| read_seeds_at(&dbs.stats, &[1], start))
            .await
            .unwrap();
        let newest = seeds
            .rows
            .iter()
            .filter(|(hour, _)| !hour)
            .map(|(_, r)| (r.start, r.last))
            .max_by_key(|x| x.0);
        assert_eq!(newest, Some((a - 5 * MINUTE, Some(level(a)))), "{seeds:?}");
        let mut h = History::default();
        h.seed(seeds);
        let last = a + 2 * HOUR + 40 * MINUTE;
        h.number(
            1,
            a + 2 * HOUR + 10 * MINUTE,
            Some(level(a + 30 * MINUTE) + 5.0),
            wh(false),
        );
        h.number(1, last, Some(level(a + 30 * MINUTE) + 10.0), wh(false));
        write_at(&db, h.take(true, last + MINUTE), last + MINUTE).await;
        // What the real readings rose, from the first after the start with
        // no seed; the stale rows' shares are written over.
        let rose = level(a + 30 * MINUTE) + 10.0 - 1_020.0;
        for table in ["stat_hour", "stat_5min"] {
            let all = stored_total(&db, table).await;
            assert!(close(all, rose), "{table}: {all} of {rose}");
        }
        gone(db, dir);
    }
}
