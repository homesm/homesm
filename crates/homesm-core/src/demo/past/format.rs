//! The file a story's past is written in (`demo/past.json`): for each home,
//! which meters of the simulated household stand behind which values, who is
//! in which room when, how its numbers behave, and what its doors, lamps
//! and blinds do on which day. What it says holds for every day; a different
//! few minutes each day come from the times themselves ([`super::times`]).

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_house::Ends;
use serde::Deserialize;

/// The format this program reads.
pub const FORMAT: u32 = 1;
/// Days of readings, states and entries at most, and of hourly rows.
pub const MAX_DAYS: i64 = 14;
pub const MAX_LONG_DAYS: i64 = 100;
/// Bills of a home.
const MAX_BILLS: usize = 6;
/// Homes, and lines of each list of one.
const MAX_HOMES: usize = 8;
const MAX_LINES: usize = 400;
const MAX_WHEN: usize = 40;
const MAX_EVERY: i64 = 24 * 60;

/// The story's past.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub format: u32,
    /// Days of readings, states and activity.
    pub days: i64,
    /// Days of hourly statistics of the numbers whose `keep` is `long`.
    pub long_days: i64,
    pub homes: Vec<Home>,
    #[serde(default, rename = "note")]
    _note: Option<String>,
}

/// One home's past.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Home {
    /// Its kept name, or its id.
    pub home: String,
    /// Its kind of household in the crate `homesm-house`.
    pub house: String,
    /// How many days the home is there for: nothing of it is from before.
    /// Left out: as long as its household.
    #[serde(default)]
    pub days: Option<i64>,
    /// Totals and what the household counts for them: a year of hours.
    #[serde(default)]
    pub meters: Vec<Meter>,
    /// The charger whose sessions are written, and the car it charges.
    #[serde(default)]
    pub charger: Option<Charger>,
    /// Who is in which room when.
    #[serde(default)]
    pub rooms: BTreeMap<String, Vec<Stay>>,
    #[serde(default)]
    pub numbers: Vec<Number>,
    #[serde(default)]
    pub others: Vec<Other>,
    #[serde(default)]
    pub states: Vec<Track>,
    /// The people whose presence is written.
    #[serde(default)]
    pub people: Vec<Person>,
    /// What a rule or a routine says through a speaker (`"routine:announce"`),
    /// and how many seconds that takes: the speaker plays for so long.
    #[serde(default)]
    pub says: BTreeMap<String, f64>,
    /// Whether the home's modes are written.
    #[serde(default)]
    pub modes: bool,
    /// The power hunt that runs.
    #[serde(default)]
    pub hunt: Option<Hunt>,
    /// Bills whose figures are the home's own, but for a little.
    #[serde(default)]
    pub bills: Vec<Bill>,
}

/// A power hunt, started so many days ago at a time of the home's day: its
/// number is what the home drew all the time in the week before.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hunt {
    pub by: String,
    pub days: i64,
    pub time: String,
    /// The children who take part, in their order.
    pub joined: Vec<String>,
}

/// The bill of a whole month, entered so many days after its end.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bill {
    pub by: String,
    /// How many months ago: 1 is the last whole one.
    pub month: i64,
    /// Its amount and its energy over the home's own figures: 1 is the same.
    pub times: f64,
    pub entered: i64,
}

/// `"sim:grid_meter energy_meter.imported"`: a device, its part after a `/`
/// when it is not `main`, and one of its values. A device without `sim:` is
/// one the story made (a group, a schedule), by its kept name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct Of {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
}

impl TryFrom<String> for Of {
    type Error = String;
    fn try_from(s: String) -> Result<Of, String> {
        let bad = || format!("{s:?} is no value: it is written \"sim:hall_lamp onoff.on\"");
        let (device, value) = s.split_once(' ').ok_or_else(bad)?;
        let (device, part) = device.split_once('/').unwrap_or((device, "main"));
        let (capability, value) = value.split_once('.').ok_or_else(bad)?;
        if [device, part, capability, value].iter().any(|x| x.is_empty()) {
            return Err(bad());
        }
        Ok(Of {
            device: device.into(),
            part: part.into(),
            capability: capability.into(),
            value: value.into(),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meter {
    pub of: Of,
    /// What of the household it counts, added up; nothing for one that
    /// stands still.
    pub what: Vec<String>,
    /// How much of its unit each Wh or litre is.
    #[serde(default = "one")]
    pub times: f64,
}

/// Every number of the home's simulated devices with this name that the
/// file does not name itself: batteries, how well radios are heard.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Other {
    /// `battery.level`.
    pub value: String,
    pub every: i64,
    pub like: Like,
    #[serde(default)]
    pub noise: f64,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Charger {
    pub device: String,
    pub car: String,
}

/// Someone in a room.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stay {
    pub when: Vec<When>,
    /// Who: as many of them as are at home then.
    pub who: Vec<String>,
}

/// When something is so. Each `[from, to]` is a time of the day plan
/// ([`super::times`]); `each` gives the spans of something that happens
/// several times a day, `from` and `to` then counted from its beginning.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    /// `school`, `work`, `free`, `no_school`, `film` or `no_film` (whether
    /// they watch one in the evening), or days of the week.
    #[serde(default)]
    pub on: Option<String>,
    /// `11..03`: from November to March.
    #[serde(default)]
    pub months: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub each: Option<String>,
    /// Of `each` `living_lit`, a lamp of the evening: only when it goes off
    /// by this.
    #[serde(default)]
    pub until: Option<Until>,
    /// Of `each` `spare`: when the house has so many W to spare.
    #[serde(default)]
    pub watts: Option<f64>,
    /// The share of the days, or of the times of `each`, it happens on.
    #[serde(default)]
    pub chance: Option<f64>,
    /// Only the part of it when it is dark outside.
    #[serde(default)]
    pub dark: bool,
    /// Only when it is dry outside as it begins.
    #[serde(default)]
    pub dry: bool,
    /// Only while someone who lives here is at home, or, `false`, when
    /// nobody is as it begins.
    #[serde(default)]
    pub home: Option<bool>,
    /// With `home`: it ends so many minutes, up to twice as many, before the
    /// last of them leaves, as a door is shut.
    #[serde(default)]
    pub shut: Option<f64>,
    /// Again and again within the span: every so many minutes, for so many.
    #[serde(default)]
    pub every: Option<f64>,
    #[serde(default, rename = "for")]
    pub lasts: Option<f64>,
    /// The state while it lasts, over the track's `is`.
    #[serde(default)]
    pub is: Option<Data>,
    /// What began it and what ended it: a person's kept name, `rule:<id>`,
    /// `scene:<id>`, `routine:<id>`, `device:<kept name>`, or `who`, the
    /// person of `each`.
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub end_by: Option<String>,
    /// A state that follows for so many minutes, before the rest.
    #[serde(default)]
    pub then: Option<(Data, f64)>,
}

/// What a lamp of the evening goes off by: whoever switches it, the film
/// that begins, or "Good night".
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    Hand,
    Film,
    Night,
}

impl Until {
    pub fn is(self, ends: Ends) -> bool {
        match ends {
            Ends::Hand(_) => self == Until::Hand,
            Ends::Film => self == Until::Film,
            Ends::Night => self == Until::Night,
        }
    }
}

/// A value of a few states, or a number that is set: what it is by itself,
/// and when it is something else.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub of: Of,
    pub rest: Data,
    #[serde(default)]
    pub is: Option<Data>,
    #[serde(default)]
    pub when: Vec<When>,
    /// In place of `when`, for a group: on while the same value of any of
    /// these devices is.
    #[serde(default)]
    pub any: Vec<String>,
    /// Hours on are kept for a year, for an estimate of what it uses.
    #[serde(default)]
    pub year: bool,
    /// Its level while it is on, for that estimate, in percent.
    #[serde(default)]
    pub level: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub person: String,
    /// The person of the household it is.
    pub who: String,
    /// The device that tells it, as the log names it.
    #[serde(default)]
    pub by: Option<String>,
    /// The values that say whether they are at home.
    #[serde(default)]
    pub sources: Vec<Of>,
}

/// A number and how it behaves.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Number {
    pub of: Of,
    /// A point every so many minutes.
    #[serde(default = "ten")]
    pub every: i64,
    /// How far back its hourly statistics go.
    #[serde(default)]
    pub keep: Keep,
    pub like: Like,
    /// How far it strays from it.
    #[serde(default)]
    pub noise: f64,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

/// How far back hours are kept: the days of readings, `long_days`, or as
/// far as the household goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Keep {
    #[default]
    Short,
    Long,
    Year,
}

fn ten() -> i64 {
    10
}

/// What a number is like.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Like {
    /// Something of the household's power, in W, each with its sign.
    Power(BTreeMap<String, f64>),
    /// The home battery's level, or the car's.
    Level(String),
    /// Something of the weather, times and plus something.
    Weather {
        what: String,
        #[serde(default = "one")]
        times: f64,
        #[serde(default)]
        plus: f64,
    },
    /// Something of what the grid's power is made of: `renewable`,
    /// `fossil_free` or `intensity`.
    Grid(String),
    /// A room's temperature: heated to `set` by day, `night` at night and
    /// `away` while nobody is here; the sun and the people warm it.
    Room {
        room: String,
        set: f64,
        night: f64,
        away: f64,
        #[serde(default)]
        sun: f64,
        /// K an hour the heating gives, hours the room keeps its warmth, and
        /// hours before someone comes that it is warmed again.
        #[serde(default = "warms")]
        heats: f64,
        #[serde(default = "keeps")]
        keeps: f64,
        #[serde(default)]
        before: f64,
    },
    /// A room's CO₂ in ppm, by who is in it: `each` ppm an hour from each
    /// person, `airs` times an hour of fresh air.
    Co2 {
        room: String,
        each: f64,
        airs: f64,
    },
    /// Humidity indoors: the outdoor air warmed to the room, and what the
    /// people add; `shower` after a shower.
    Humidity {
        room: String,
        base: f64,
        #[serde(default)]
        shower: f64,
    },
    /// Light in a room in lux: the day's through its windows, its lamps'.
    Light {
        room: String,
        window: f64,
        lamp: f64,
    },
    /// A wave of the day: highest at `peak`, an hour.
    Day {
        low: f64,
        high: f64,
        peak: f64,
    },
    /// The mean, or the sum, of other numbers of the home the file names.
    Mean(Vec<Of>),
    Sum(Vec<Of>),
    /// What it is now, which it fell to by so much a month: a battery's
    /// level; 0 for what stays as it is.
    Drain(f64),
    /// What a home's network or a machine in it does: so much by itself, so
    /// much for each person awake at home, so much more while a film runs.
    Busy {
        rest: f64,
        person: f64,
        film: f64,
    },
}

fn one() -> f64 {
    1.0
}
fn warms() -> f64 {
    0.8
}
fn keeps() -> f64 {
    60.0
}

/// Reads and checks the file.
pub fn read(doc: &serde_json::Value) -> Result<File, String> {
    let f: File = serde_json::from_value(doc.clone()).map_err(|e| e.to_string())?;
    if f.format != FORMAT {
        return Err(format!(
            "it is of format {}, this program reads {FORMAT}",
            f.format
        ));
    }
    if !(1..=MAX_DAYS).contains(&f.days) || !(f.days..=MAX_LONG_DAYS).contains(&f.long_days) {
        return Err(format!(
            "days is 1 to {MAX_DAYS} and long_days up to {MAX_LONG_DAYS}, no fewer than days"
        ));
    }
    if f.homes.len() > MAX_HOMES {
        return Err(format!("it holds more than {MAX_HOMES} homes"));
    }
    for h in &f.homes {
        let whens = h
            .states
            .iter()
            .map(|t| &t.when)
            .chain(h.rooms.values().flatten().map(|s| &s.when));
        if h.meters.len().max(h.numbers.len()).max(h.states.len()) > MAX_LINES
            || h.rooms.len().max(h.people.len()) > MAX_WHEN
            || whens.into_iter().any(|w| w.len() > MAX_WHEN)
        {
            return Err(format!("{} has more than this program writes", h.home));
        }
        if h.bills.len() > MAX_BILLS || h.bills.iter().any(|b| !(1..=12).contains(&b.month)) {
            return Err(format!(
                "{}: at most {MAX_BILLS} bills, of the last 12 months",
                h.home
            ));
        }
        if h.others.len() > MAX_WHEN || h.others.iter().any(|o| !(5..=MAX_EVERY).contains(&o.every)) {
            return Err(format!(
                "{}: at most {MAX_WHEN} others, a point every 5 minutes to a day",
                h.home
            ));
        }
        if let Some(n) = h.numbers.iter().find(|n| !(5..=60).contains(&n.every)) {
            return Err(format!("{}: a point every 5 to 60 minutes", n.of.device));
        }
    }
    Ok(f)
}
