//! What goes by the clock: values that change at times of the day (`times:`
//! in the home file), at a written time, at the sun's, or at a moment of
//! the household's day (`homesm-house`): when they wake, leave, eat.
//!
//! All of it is a pure function of the wall clock: a module started at any
//! time finds the same day. Where the file gives a jitter, each day differs
//! by a few minutes, the same for the same time written, so that two values
//! written with one time change together.

use homesm_base::Data;
use homesm_base::sun::{self, SunDay, sun_day};
use homesm_base::time::{HOUR, MINUTE, SECOND, parse_time_of_day, weekday};
use homesm_base::tz::TimeZone;
use homesm_house::{Ends, House, Kind, Lamp, Place as Spot, Plan, What, Who};

use crate::ahead::{DRY, hour_of, unit};
use crate::home::{Place, Senses, TimeSpec};

/// Days looked back and ahead: a week and one more, so that what happens on
/// one day of the week is found.
const SPAN: i64 = 8;
/// Entries of one value at most.
pub const MAX_TIMES: usize = 24;
/// The longest jitter, and the longest a value stays before it goes back.
pub const MAX_JITTER_MIN: f64 = 240.0;
pub const MAX_FOR_S: f64 = 86_400.0;
/// People who pass a door together open it once.
const TOGETHER: i64 = 90 * SECOND;

/// How long snow lies after it fell, in hours.
const SNOW_LIES_H: i64 = 5 * 24;

/// Where and in whose day something happens.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub seed: u64,
    pub zone: &'a TimeZone,
    pub place: Place,
    pub house: Option<&'a House>,
}

/// When the car is away, from and to, and where it is then.
pub fn drives(plan: &Plan) -> Vec<(i64, i64, Spot)> {
    let away = plan.car_away();
    plan.out
        .iter()
        .filter(|o| o.who == Who::Mark && away.contains(&(o.from, o.to)))
        .map(|o| (o.from, o.to, o.place))
        .collect()
}

/// When people pass the door on their way out, and on their way in: those
/// who live there and those who visit. Who was out at midnight passed it on
/// another day.
fn doors(plan: &Plan) -> (Vec<i64>, Vec<i64>) {
    let (mut out, mut back) = (Vec::new(), Vec::new());
    for o in &plan.out {
        out.push(o.from);
        back.push(o.to);
    }
    for v in &plan.visits {
        back.push(v.from);
        out.push(v.to);
    }
    let tidy = |mut list: Vec<i64>| {
        list.retain(|t| *t > plan.start && *t < plan.end);
        list.sort_unstable();
        list.dedup_by(|b, a| *b - *a < TOGETHER);
        list
    };
    (tidy(out), tidy(back))
}

/// Whether someone is in the household at `t` as a sensor has it.
pub fn someone(house: &House, senses: Senses, t: i64) -> bool {
    let plan = house.planned(t);
    // The studio is a place people come to: open from the first to the last.
    if house.params().kind == Kind::Studio {
        let open = plan.wake.is_some_and(|w| t >= w) && plan.good_night.is_some_and(|g| t < g);
        return open && senses != Senses::Asleep;
    }
    let visited = plan.visits.iter().any(|v| (v.from..v.to).contains(&t));
    let home = !plan.away && !plan.empty_at(t);
    let asleep = plan.asleep_at(t);
    match senses {
        Senses::Up => visited || (home && !asleep),
        Senses::Asleep => home && asleep,
        Senses::Home => visited || home,
    }
}

/// Whether someone who visits the household is at its door at `t`: from two
/// minutes before they come in until a minute after.
pub fn at_the_door(house: &House, who: Who, t: i64) -> bool {
    let came = |v: &homesm_house::Out| v.who == who && (v.from - 2 * MINUTE..v.from + MINUTE).contains(&t);
    house.planned(t).visits.iter().any(came)
}

/// Whether snow lies there: at the cabin when some fell in the last days.
pub fn snowy(house: &House, t: i64) -> bool {
    house.params().kind == Kind::Cabin
        && (0..SNOW_LIES_H).step_by(3).any(|h| {
            let w = house.weather(t - h * HOUR);
            w.rain >= DRY && w.outdoor < 0.8
        })
}

// ------------------------------------------------------------------ days

/// A kind of day, or how it is at the time.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Word {
    /// Sunday is 0.
    Week(u32),
    School,
    NoSchool,
    Work,
    Free,
    Up,
    Empty,
    Dark,
    /// October to March, and May to September.
    Winter,
    Summer,
    /// No rain and no snow in the hour from then.
    Dry,
}

/// The days an entry is for: any of the lists, each with all of its words.
#[derive(Debug, Clone, Default, PartialEq)]
struct Days(Vec<Vec<Word>>);

const WEEK: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

impl Days {
    fn parse(text: Option<&str>) -> Result<Days, String> {
        let Some(text) = text else {
            return Ok(Days::default());
        };
        let word = |w: &str| {
            match w.trim() {
            "school" => Ok(Word::School),
            "no_school" => Ok(Word::NoSchool),
            "work" => Ok(Word::Work),
            "free" => Ok(Word::Free),
            "up" => Ok(Word::Up),
            "empty" => Ok(Word::Empty),
            "dark" => Ok(Word::Dark),
            "winter" => Ok(Word::Winter),
            "summer" => Ok(Word::Summer),
            "dry" => Ok(Word::Dry),
            w => WEEK
                .iter()
                .position(|d| *d == w)
                .map(|i| Word::Week(i as u32))
                .ok_or_else(|| {
                    format!(
                        "on: {w:?} is not one of mon to sun, school, no_school, work, free, up, empty, dark, dry, winter or summer"
                    )
                }),
        }
        };
        text.split(',')
            .map(|all| all.split('+').map(word).collect())
            .collect::<Result<_, _>>()
            .map(Days)
    }

    /// Whether it is for the time `t` of the local day `day`.
    fn at(&self, c: &Ctx, day: i64, plan: Option<&Plan>, t: i64) -> bool {
        let weekend = matches!(weekday(day), 0 | 6);
        let free = plan.map_or(weekend, |p| p.free);
        let school = plan.map_or(!weekend, |p| p.school);
        let is = |w: &Word| match w {
            Word::Week(n) => weekday(day) == *n,
            Word::School => school,
            Word::NoSchool => !school,
            Word::Work => !free,
            Word::Free => free,
            Word::Up => c.house.is_none_or(|h| someone(h, Senses::Up, t)),
            Word::Empty => c.house.is_none_or(|h| !someone(h, Senses::Home, t)),
            Word::Winter => matches!(c.zone.civil(t).month, 10..=12 | 1..=3),
            Word::Summer => matches!(c.zone.civil(t).month, 5..=9),
            Word::Dry => c.house.is_none_or(|h| hour_of(h, t).rain < DRY),
            Word::Dark => sun::elevation(t, c.place.latitude, c.place.longitude) < 1.0,
        };
        self.0.is_empty() || self.0.iter().any(|all| all.iter().all(is))
    }
}

// ------------------------------------------------------------------ times of a day

#[derive(Debug, Clone, Copy, PartialEq)]
enum Base {
    /// Seconds since midnight, home time.
    Clock(u32),
    Sunrise,
    Sunset,
    /// One of [`MOMENTS`].
    Moment(&'static str),
    /// `living_lit`, `living_unlit`: a lamp of the household's evening goes
    /// on, or off.
    Lamp(Lamp, bool),
}

impl Base {
    fn lamp(word: &str) -> Option<Base> {
        let (name, how) = word.rsplit_once('_')?;
        let on = match how {
            "lit" => true,
            "unlit" => false,
            _ => return None,
        };
        Lamp::named(name).map(|l| Base::Lamp(l, on))
    }
}

/// What a scene or a routine switches off is off a minute later here, so
/// that the change is theirs.
const AFTER_RULES: i64 = MINUTE;

/// The moments of a household's day. `out` and `back` are each time someone
/// passes the door, `car_out` and `car_back` each time the car does, `washer`
/// and `dryer` each time that machine begins; `empties` is when the last of
/// those who live there leaves, `cleans` and `cleaned` when a cleaner comes
/// to a house nobody is in, and goes.
const MOMENTS: [&str; 20] = [
    "wake",
    "breakfast",
    "leave",
    "noon",
    "home",
    "dinner",
    "story",
    "tv",
    "tv_end",
    "film",
    "good_night",
    "out",
    "back",
    "car_out",
    "car_back",
    "washer",
    "dryer",
    "empties",
    "cleans",
    "cleaned",
];

/// The machine whose beginning a moment is.
fn machine(name: &str) -> Option<What> {
    What::named(name).filter(|w| matches!(w, What::Washer | What::Dryer))
}

/// The cleaner's visits to a house none of its people are in.
fn cleans(plan: &Plan) -> impl Iterator<Item = &homesm_house::Out> {
    plan.visits
        .iter()
        .filter(|v| v.who == Who::Tom && plan.empty_at(v.from))
}

fn moment(plan: &Plan, name: &str) -> Vec<i64> {
    let within = |t: &i64| *t > plan.start && *t < plan.end;
    let one = match name {
        "wake" => plan.wake,
        "breakfast" => plan.breakfast,
        "leave" => plan.leave,
        "noon" => plan.noon,
        "home" => plan.home,
        "dinner" => plan.dinner,
        "story" => plan.story,
        "tv" => plan.tv.map(|t| t.0),
        "tv_end" => plan.tv.map(|t| t.1),
        "film" => plan.tv.map(|t| t.0).filter(|_| plan.film),
        "good_night" => plan.good_night,
        "out" => return doors(plan).0,
        "back" => return doors(plan).1,
        "empties" => return plan.empty.iter().map(|e| e.0).filter(within).collect(),
        "cleans" => return cleans(plan).map(|v| v.from).collect(),
        "cleaned" => return cleans(plan).map(|v| v.to).collect(),
        "car_out" => return drives(plan).iter().map(|d| d.0).filter(within).collect(),
        "car_back" => return drives(plan).iter().map(|d| d.1).filter(within).collect(),
        _ => None,
    };
    one.into_iter().collect()
}

/// A time of the day as it is written: `18:30`, `sunset`, `dinner-00:20`.
#[derive(Debug, Clone, PartialEq)]
struct At {
    base: Base,
    offset_ms: i64,
    jitter_ms: i64,
    days: Days,
}

impl At {
    fn parse(at: &str, on: Option<&str>, jitter_min: Option<f64>) -> Result<At, String> {
        let wrong = || {
            format!(
                "at: {at:?} is not a time like 18:30, sunset or dinner-00:20; the moments of a household's day are {}, and living_lit and living_unlit, the same of {}",
                MOMENTS.join(", "),
                Lamp::ALL.map(Lamp::name).join(", ")
            )
        };
        let (word, sign, off) = match at.rfind(['+', '-']) {
            Some(i) => (
                &at[..i],
                if at[i..].starts_with('-') { -1 } else { 1 },
                &at[i + 1..],
            ),
            None => (at, 1, "00:00"),
        };
        let word = word.trim();
        let base = match word {
            "sunrise" => Base::Sunrise,
            "sunset" => Base::Sunset,
            w => match MOMENTS.iter().find(|m| **m == w) {
                Some(m) => Base::Moment(m),
                None => match Base::lamp(w) {
                    Some(lamp) => lamp,
                    None => Base::Clock(parse_time_of_day(w).ok_or_else(wrong)?),
                },
            },
        };
        let off = parse_time_of_day(off.trim()).ok_or_else(wrong)?;
        let jitter = jitter_min.unwrap_or(0.0);
        if !(0.0..=MAX_JITTER_MIN).contains(&jitter) {
            return Err(format!("jitter_min is from 0 to {MAX_JITTER_MIN}"));
        }
        Ok(At {
            base,
            offset_ms: sign * i64::from(off) * SECOND,
            jitter_ms: (jitter * MINUTE as f64) as i64,
            days: Days::parse(on)?,
        })
    }

    /// When it is on the local day `day`.
    fn on(&self, c: &Ctx, day: i64, plan: Option<&Plan>) -> Vec<i64> {
        let bases = match self.base {
            Base::Clock(s) => vec![c.zone.at_day_time(day, s)],
            Base::Moment(m) => match (machine(m), c.house, plan) {
                (Some(what), Some(house), Some(p)) => house
                    .runs(p.start, p.end)
                    .iter()
                    .filter(|r| r.what == what && r.start >= p.start)
                    .map(|r| r.start)
                    .collect(),
                _ => plan.map(|p| moment(p, m)).unwrap_or_default(),
            },
            Base::Lamp(lamp, on) => plan
                .into_iter()
                .flat_map(|p| p.lit(lamp))
                .map(|l| match (on, l.ends) {
                    (true, _) => l.from,
                    (false, Ends::Hand(_)) => l.to,
                    (false, Ends::Film | Ends::Night) => l.to + AFTER_RULES,
                })
                .collect(),
            sun => match sun_day(day, c.place.latitude, c.place.longitude, 0.833) {
                SunDay::RisesAndSets { rise, .. } if sun == Base::Sunrise => vec![rise],
                SunDay::RisesAndSets { set, .. } => vec![set],
                _ => Vec::new(),
            },
        };
        let salt = match self.base {
            Base::Clock(s) => u64::from(s),
            Base::Sunrise => 100_001,
            Base::Sunset => 100_002,
            Base::Moment(m) => 200_000 + m.bytes().map(u64::from).sum::<u64>(),
            Base::Lamp(lamp, on) => 300_000 + lamp as u64 * 2 + u64::from(on),
        };
        let by = unit(c.seed, 1_000 + salt, day) * 2.0 - 1.0;
        let moved = self.offset_ms + (self.jitter_ms as f64 * by) as i64;
        bases
            .into_iter()
            .map(|t| t + moved)
            .filter(|t| self.days.at(c, day, plan, *t))
            .collect()
    }
}

// ------------------------------------------------------------------ a value's times

/// One entry of a value's `times:`.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    at: At,
    to: Data,
    /// How long it stays before the value goes back to what it was.
    for_ms: Option<i64>,
}

/// A value's `times:`, read and checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Times(Vec<Entry>);

/// What the times say at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Says {
    /// The value; `None` where nothing stands: the value it starts with.
    pub to: Option<Data>,
    /// Since when, for work that goes on for a while.
    pub since: i64,
    /// When they say something else.
    pub next: Option<i64>,
}

impl Times {
    pub fn parse(list: &[TimeSpec]) -> Result<Times, String> {
        if list.len() > MAX_TIMES {
            return Err(format!("more than {MAX_TIMES} times"));
        }
        list.iter()
            .map(|t| {
                if t.for_s.is_some_and(|s| !(1.0..=MAX_FOR_S).contains(&s)) {
                    return Err(format!("for_s is from 1 to {MAX_FOR_S}"));
                }
                Ok(Entry {
                    at: At::parse(&t.at, t.on.as_deref(), t.jitter_min)?,
                    to: t.to.clone(),
                    for_ms: t.for_s.map(|s| (s * 1000.0) as i64),
                })
            })
            .collect::<Result<_, _>>()
            .map(Times)
    }

    /// The values it sets, for checking them.
    pub fn values(&self) -> impl Iterator<Item = &Data> {
        self.0.iter().map(|e| &e.to)
    }

    pub fn says(&self, c: &Ctx, now: i64) -> Says {
        let today = c.zone.local_day(now);
        let mut events: Vec<(i64, usize)> = Vec::new();
        for day in today - SPAN..=today + SPAN {
            let plan = c.house.map(|h| h.planned(c.zone.at_day_time(day, 0) + 12 * HOUR));
            for (i, e) in self.0.iter().enumerate() {
                events.extend(e.at.on(c, day, plan.as_deref()).into_iter().map(|t| (t, i)));
            }
            // The next one is all that is wanted of the days ahead.
            if day >= today && events.iter().any(|(t, _)| *t > now) {
                break;
            }
        }
        events.sort_unstable();
        let mut standing: Option<(&Data, i64)> = None;
        let mut brief: Option<(&Data, i64, i64)> = None;
        let mut next: Option<i64> = None;
        for (t, i) in events {
            if t > now {
                next = Some(t);
                break;
            }
            let Some(e) = self.0.get(i) else { continue };
            match e.for_ms {
                Some(ms) => brief = Some((&e.to, t, t + ms)),
                None => {
                    standing = Some((&e.to, t));
                    brief = None;
                }
            }
        }
        let stands = standing.map(|(d, _)| d.clone());
        match brief {
            Some((d, since, end)) if end > now => Says {
                to: Some(d.clone()),
                since,
                next: Some(next.map_or(end, |n| n.min(end))),
            },
            // Back again.
            Some((_, _, end)) => Says {
                to: stands,
                since: end,
                next,
            },
            None => Says {
                to: stands,
                since: standing.map_or(now, |(_, t)| t),
                next,
            },
        }
    }
}

// ------------------------------------------------------------------ people on their way

/// Who carries a device: one of the household's people, or the car.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    Person(Who),
    Car,
}

impl Carrier {
    pub fn named(name: &str) -> Option<Carrier> {
        match name {
            "car" => Some(Carrier::Car),
            n => Who::named(n).map(Carrier::Person),
        }
    }

    /// The kind of household whose day has them.
    pub fn of(self) -> Kind {
        match self {
            Carrier::Person(Who::Vera) => Kind::Flat,
            _ => Kind::Family,
        }
    }
}

/// Where someone is at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Whereabouts {
    pub latitude: f64,
    pub longitude: f64,
    /// The place they are at, `None` at home; on the way, where to or from.
    pub place: Option<Spot>,
    pub on_the_way: bool,
    /// When to look again.
    pub next: i64,
}

/// How often a place is told, at rest and on the way.
pub const AT_REST_MS: i64 = 10 * MINUTE;
pub const ON_THE_WAY_MS: i64 = MINUTE;

/// Metres between two places not far from each other.
pub fn metres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let north = (b.0 - a.0) * 111_195.0;
    let east = (b.1 - a.1) * 111_195.0 * a.0.to_radians().cos();
    north.hypot(east)
}

/// Where the people of a household are when they are at home.
pub fn home_of(house: &House) -> (f64, f64) {
    match house.params().kind {
        Kind::Flat => Spot::Grandma.position(),
        _ => (house.params().latitude, house.params().longitude),
    }
}

/// How long a way takes: through the town, or over the motorway, with two
/// minutes for the door and the parking.
fn takes(m: f64) -> i64 {
    let speed = if m < 6_000.0 { 7.0 } else { 19.0 };
    ((m / speed + 120.0) * SECOND as f64) as i64
}

/// A point of a way through `stops`, `f` of it gone (0 to 1). A street is
/// never straight: between two stops it bends to one side and back.
fn along(stops: &[(f64, f64)], f: f64) -> (f64, f64) {
    let whole: f64 = stops.windows(2).map(|w| metres(w[0], w[1])).sum();
    let mut left = f.clamp(0.0, 1.0) * whole;
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        let m = metres(a, b);
        if left > m {
            left -= m;
            continue;
        }
        let f = if m > 0.0 { left / m } else { 1.0 };
        let bend = 0.12 * (std::f64::consts::PI * f).sin();
        let narrow = a.0.to_radians().cos().max(0.05);
        let (north, east) = (b.0 - a.0, b.1 - a.1);
        return (
            a.0 + north * f + east * narrow * bend,
            a.1 + east * f - north / narrow * bend,
        );
    }
    stops.last().copied().unwrap_or_default()
}

/// Where a person or the car is at `now`, as the household's day has it.
pub fn whereabouts(house: &House, who: Carrier, now: i64) -> Whereabouts {
    let plan = house.planned(now);
    let ways: Vec<(i64, i64, Spot)> = match who {
        Carrier::Car => drives(&plan),
        Carrier::Person(w) => plan
            .out
            .iter()
            .filter(|o| o.who == w)
            .map(|o| (o.from, o.to, o.place))
            .collect(),
    };
    let home = home_of(house);
    let rest = |at: (f64, f64), place: Option<Spot>, change: i64| Whereabouts {
        latitude: at.0,
        longitude: at.1,
        place,
        on_the_way: false,
        next: change.min(now + AT_REST_MS),
    };
    let Some((from, to, place)) = ways.iter().copied().find(|(a, b, _)| (*a..*b).contains(&now)) else {
        let next = ways.iter().map(|w| w.0).filter(|t| *t > now).min();
        return rest(home, None, next.unwrap_or(plan.end));
    };
    // From one place straight to the next, without coming home.
    let before = ways.iter().find(|w| w.1 == from).map(|w| w.2);
    let after = ways.iter().any(|w| w.0 == to);
    // Eva takes the children along on her way out, and fetches them on her
    // way home.
    let children = |at: fn(&homesm_house::Out) -> i64, t: i64| {
        plan.out
            .iter()
            .filter(|o| who == Carrier::Person(Who::Eva) && matches!(o.who, Who::Mia | Who::Leo))
            .find(|o| at(o) == t && o.place != place)
            .map(|o| o.place.position())
    };
    let stops: Vec<(f64, f64)> = [
        Some(before.map_or(home, Spot::position)),
        children(|o| o.from, from),
        Some(place.position()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let far: f64 = stops.windows(2).map(|w| metres(w[0], w[1])).sum();
    let ms = takes(far).min((to - from) * 45 / 100).max(1);
    let back: Vec<(f64, f64)> = [Some(place.position()), children(|o| o.to, to), Some(home)]
        .into_iter()
        .flatten()
        .collect();
    let far: f64 = back.windows(2).map(|w| metres(w[0], w[1])).sum();
    let back_ms = takes(far).min((to - from) * 45 / 100).max(1);
    // Who was away at midnight already, or stays over the next one, is there.
    let (leaving, coming) = (from > plan.start, to < plan.end && !after);
    let on_the_way = |f: f64, stops: &[(f64, f64)], end: i64| {
        let (latitude, longitude) = along(stops, f);
        Whereabouts {
            latitude,
            longitude,
            place: Some(place),
            on_the_way: true,
            next: end.min(now + ON_THE_WAY_MS),
        }
    };
    if leaving && now - from < ms {
        return on_the_way((now - from) as f64 / ms as f64, &stops, from + ms);
    }
    if coming && to - now <= back_ms {
        return on_the_way(1.0 - (to - now) as f64 / back_ms as f64, &back, to);
    }
    let next = if coming { to - back_ms } else { to.min(plan.end) };
    rest(place.position(), Some(place), next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::parse_rfc3339;
    use homesm_house::Params;
    use std::sync::OnceLock;

    fn ms(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    /// The story's family, made on a Wednesday between the years.
    fn family() -> &'static House {
        static HOUSE: OnceLock<House> = OnceLock::new();
        HOUSE.get_or_init(|| House::new(Params::of(Kind::Family, ms("2026-12-30T10:00:00Z"))))
    }

    fn zone() -> &'static TimeZone {
        static ZONE: OnceLock<TimeZone> = OnceLock::new();
        ZONE.get_or_init(|| TimeZone::named("Europe/London").unwrap())
    }

    fn ctx(house: Option<&House>) -> Ctx<'_> {
        Ctx {
            seed: 7,
            zone: zone(),
            place: Place::default(),
            house,
        }
    }

    fn times(yaml: &str) -> Times {
        let list: Vec<TimeSpec> = serde_saphyr::from_str(yaml).unwrap();
        Times::parse(&list).unwrap()
    }

    #[test]
    fn a_value_goes_by_the_clock_whenever_the_module_starts() {
        let t = times("[{at: '18:30', to: true}, {at: '22:50', to: false}]");
        let before = t.says(&ctx(None), ms("2027-01-07T18:29:59Z"));
        assert_eq!(before.to, Some(Data::Bool(false)));
        assert_eq!(before.next, Some(ms("2027-01-07T18:30:00Z")));
        let on = t.says(&ctx(None), ms("2027-01-07T18:30:00Z"));
        assert_eq!(on.to, Some(Data::Bool(true)));
        assert_eq!(
            (on.since, on.next),
            (ms("2027-01-07T18:30:00Z"), Some(ms("2027-01-07T22:50:00Z")))
        );
        // The home's clock moves with the summer time.
        assert_eq!(
            t.says(&ctx(None), ms("2027-07-07T17:31:00Z")).to,
            Some(Data::Bool(true))
        );
    }

    #[test]
    fn a_door_opens_for_a_moment_and_shuts_again() {
        let t = times("[{at: '07:35', to: true, for_s: 40, on: mon}]");
        let at = ms("2027-01-11T07:35:10Z");
        let open = t.says(&ctx(None), at);
        assert_eq!(
            (open.to, open.next),
            (Some(Data::Bool(true)), Some(ms("2027-01-11T07:35:40Z")))
        );
        // Nothing stands: back to the value it starts with, until next week.
        let shut = t.says(&ctx(None), ms("2027-01-11T07:36:00Z"));
        assert_eq!((shut.to, shut.next), (None, Some(ms("2027-01-18T07:35:00Z"))));
    }

    #[test]
    fn a_season_has_its_own_times() {
        let t = times(
            "[{at: '12:00', to: 80, on: summer, for_s: 3600}, {at: '12:00', to: 20, on: winter, for_s: 3600}]",
        );
        let says = |at: &str| t.says(&ctx(None), ms(at)).to;
        assert_eq!(says("2027-07-07T11:30:00Z"), Some(Data::Number(80.0)));
        assert_eq!(says("2027-01-07T12:30:00Z"), Some(Data::Number(20.0)));
        assert_eq!(says("2027-04-07T11:30:00Z"), None);
    }

    /// A lamp goes on just before the washer begins, each time it does.
    #[test]
    fn a_machine_s_beginning_is_a_moment() {
        let t = times("[{at: washer-00:07, to: true, for_s: 900}]");
        let from = ms("2026-12-31T01:00:00Z");
        let runs: Vec<_> = family()
            .runs(from, from + 14 * 24 * HOUR)
            .into_iter()
            .filter(|r| r.what == What::Washer)
            .collect();
        assert!(runs.len() > 2, "{runs:?}");
        for r in runs {
            let says = |at: i64| t.says(&ctx(Some(family())), at).to;
            assert_eq!(says(r.start), Some(Data::Bool(true)));
            assert_eq!(says(r.start - 8 * MINUTE), None);
            assert_eq!(says(r.start + 9 * MINUTE), None);
        }
    }

    /// A lamp of the evening is on exactly while the household has it on;
    /// "Good night" itself comes a minute before.
    #[test]
    fn a_lamp_is_on_as_the_household_has_it() {
        let t = times("[{at: living_lit, to: true}, {at: living_unlit, to: false}]");
        let (from, mut on) = (ms("2026-12-10T13:00:00Z"), 0);
        for d in 0..10 {
            for l in family().plan(from + d * 24 * HOUR).lit(Lamp::Living) {
                let says = |at: i64| t.says(&ctx(Some(family())), at).to;
                assert_ne!(says(l.from - 1), Some(Data::Bool(true)), "{l:?}");
                assert_eq!(says(l.from), Some(Data::Bool(true)), "{l:?}");
                assert_eq!(says(l.to - 1), Some(Data::Bool(true)), "{l:?}");
                let rule = if matches!(l.ends, Ends::Hand(_)) {
                    0
                } else {
                    MINUTE
                };
                assert_eq!(says(l.to + rule), Some(Data::Bool(false)), "{l:?}");
                on += 1;
            }
        }
        assert!(on > 20, "{on}");
        for bad in ["attic_lit", "living_on", "living_"] {
            assert!(At::parse(bad, None, None).is_err(), "{bad}");
        }
    }

    #[test]
    fn jitter_differs_by_day_and_is_shared_by_the_same_time() {
        let c = ctx(None);
        let door = At::parse("07:35", None, Some(6.0)).unwrap();
        let later = At::parse("07:35+00:10", None, Some(6.0)).unwrap();
        let day = zone().local_day(ms("2027-01-07T13:00:00Z"));
        let mut seen = std::collections::HashSet::new();
        for d in day..day + 20 {
            let (a, b) = (door.on(&c, d, None)[0], later.on(&c, d, None)[0]);
            let sharp = zone().at_day_time(d, 7 * 3600 + 35 * 60);
            assert!((a - sharp).abs() <= 6 * MINUTE);
            assert_eq!(b - a, 10 * MINUTE);
            seen.insert(a - sharp);
        }
        assert!(seen.len() > 15, "the days differ");
        for bad in ["25:00", "dawn", "18:30+x", ""] {
            assert!(At::parse(bad, None, None).is_err(), "{bad}");
        }
        assert!(At::parse("18:30", None, Some(-1.0)).is_err());
        assert!(At::parse("18:30", Some("someday"), None).is_err());
    }

    #[test]
    fn times_follow_the_sun_and_the_household() {
        let c = ctx(Some(family()));
        let day = |date: &str| zone().local_day(ms(&format!("{date}T12:00:00Z")));
        let at = |at: &str, on: Option<&str>, date: &str| {
            let plan = family().plan(ms(&format!("{date}T12:00:00Z")));
            At::parse(at, on, None).unwrap().on(&c, day(date), Some(&plan))
        };
        let hour = |t: i64| zone().civil(t).hour;
        assert_eq!(hour(at("sunset+00:15", None, "2027-01-07")[0]), 16);
        assert_eq!(hour(at("sunset+00:15", None, "2027-06-21")[0]), 21);
        // Dinner is in the dark in winter, and in the light in June.
        let plan = family().plan(ms("2027-01-07T13:00:00Z"));
        let dinner = plan.dinner.unwrap();
        assert_eq!(
            at("dinner-00:20", Some("dark"), "2027-01-07"),
            [dinner - 20 * MINUTE]
        );
        assert!(at("dinner-00:20", Some("dark"), "2027-06-10").is_empty());
        // A school day has its way out in the morning; the holidays have none.
        assert_eq!(at("leave", Some("school"), "2027-01-07"), [plan.leave.unwrap()]);
        assert!(at("leave", Some("school"), "2026-12-30").is_empty());
        assert!(!at("back", None, "2027-01-07").is_empty());
        assert_eq!(at("car_out", None, "2027-01-07")[0], plan.leave.unwrap());
    }

    #[test]
    fn a_sensor_has_someone_near_while_they_are_up() {
        let h = family();
        let night = ms("2027-01-07T03:00:00Z");
        assert!(!someone(h, Senses::Up, night) && someone(h, Senses::Asleep, night));
        // Everyone is out on a school day's morning, but on Thursdays Tom cleans.
        let tuesday = ms("2027-01-12T10:30:00Z");
        assert!(!someone(h, Senses::Home, tuesday));
        assert!(someone(h, Senses::Up, ms("2027-01-14T10:30:00Z")));
        assert!(someone(h, Senses::Up, ms("2027-01-12T19:00:00Z")));
    }

    #[test]
    fn people_are_where_their_day_has_them_and_never_jump() {
        let h = family();
        let all = [
            Carrier::Person(Who::Eva),
            Carrier::Person(Who::Mark),
            Carrier::Person(Who::Mia),
            Carrier::Person(Who::Leo),
            Carrier::Car,
        ];
        let at = |who: Carrier, t: &str| whereabouts(h, who, ms(t)).place;
        let school_day = "2027-01-12";
        assert_eq!(at(all[2], &format!("{school_day}T09:00:00Z")), Some(Spot::School));
        assert_eq!(at(all[1], &format!("{school_day}T09:00:00Z")), Some(Spot::Work));
        assert_eq!(at(all[4], &format!("{school_day}T09:00:00Z")), Some(Spot::Work));
        assert_eq!(at(all[0], &format!("{school_day}T18:00:00Z")), None);
        // Eva takes the children there, works in the morning and fetches them.
        let spot = |who: Carrier, t: &str| at(who, &format!("{school_day}T{t}:00Z"));
        for (t, eva, mia) in [
            ("08:20", None, None),
            ("11:00", Some(Spot::Studio), Some(Spot::School)),
            ("14:00", None, Some(Spot::School)),
            ("15:20", Some(Spot::School), Some(Spot::School)),
            ("15:45", None, None),
        ] {
            assert_eq!((spot(all[0], t), spot(all[2], t)), (eva, mia), "{t}");
        }
        // Nobody sits at school between the years.
        assert_ne!(at(all[2], "2026-12-30T09:00:00Z"), Some(Spot::School));
        for who in all {
            let mut last: Option<(f64, f64)> = None;
            let mut t = ms("2027-01-11T01:00:00Z");
            while t < ms("2027-01-18T01:00:00Z") {
                let w = whereabouts(h, who, t);
                assert!(w.next > t, "always looks ahead");
                let here = (w.latitude, w.longitude);
                if let Some(l) = last {
                    // Two minutes at 90 km/h.
                    let m = metres(l, here);
                    assert!(m < 3_000.0, "{who:?} moved {m} m in two minutes");
                }
                last = Some(here);
                t += 2 * MINUTE;
            }
        }
    }

    #[test]
    fn the_driver_is_in_the_car() {
        let h = family();
        let (from, to) = (ms("2027-01-12T07:00:00Z"), ms("2027-01-12T19:00:00Z"));
        let mut t = from;
        while t < to {
            let (m, c) = (
                whereabouts(h, Carrier::Person(Who::Mark), t),
                whereabouts(h, Carrier::Car, t),
            );
            // But for a run before dinner, on foot.
            if m.place != Some(Spot::Town) {
                assert_eq!((m.latitude, m.longitude), (c.latitude, c.longitude));
            }
            t += MINUTE;
        }
    }
}
