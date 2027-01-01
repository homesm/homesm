//! How the numbers of a home behaved: temperatures that follow the heating,
//! the sun and the weather outside, CO₂ by who is in the room, light, and
//! the powers of the household. Each is asked for its points oldest first,
//! as a room's air is what it was a moment before.

use std::collections::{BTreeMap, HashMap};

use homesm_base::time::{DAY, HOUR, MINUTE};
use homesm_house::{What, Who};

use super::format::{Like, Stay};
use super::times::{Day, Household, Span, chance, number_of};

/// CO₂ of the air outside, in ppm.
const FRESH: f64 = 420.0;
/// What a room that is lived in does not fall below while nobody heats, °C.
const UNHEATED: f64 = 20.0;
/// The longest step a room's air is worked out in.
const STEP: i64 = 10 * MINUTE;

/// The days a home's past goes by, and who is in which room on them.
pub struct Days<'a> {
    pub home: Household<'a>,
    first: i64,
    days: Vec<Day>,
    rooms: HashMap<&'a str, Vec<Vec<Span>>>,
}

impl<'a> Days<'a> {
    pub fn of(
        home: Household<'a>,
        first: i64,
        days: Vec<Day>,
        rooms: &'a BTreeMap<String, Vec<Stay>>,
    ) -> Result<Days<'a>, String> {
        let mut by_room = HashMap::new();
        for (name, stays) in rooms {
            let mut all = Vec::with_capacity(days.len());
            for day in &days {
                let mut of_day = Vec::new();
                for (i, stay) in stays.iter().enumerate() {
                    let who: Vec<Who> = stay
                        .who
                        .iter()
                        .map(|w| Who::named(w).ok_or_else(|| format!("{w:?} is nobody of the household")))
                        .collect::<Result<_, _>>()?;
                    for (j, w) in stay.when.iter().enumerate() {
                        let n = number_of(name) ^ ((i * 100 + j) as u64);
                        for s in home.spans(w, day, n)? {
                            of_day.extend(who.iter().map(|w| Span { who: Some(*w), ..s }));
                        }
                    }
                }
                all.push(of_day);
            }
            by_room.insert(name.as_str(), all);
        }
        Ok(Days {
            home,
            first,
            days,
            rooms: by_room,
        })
    }

    /// The day `t` is in; the first or the last of them outside.
    pub fn at(&self, t: i64) -> &Day {
        &self.days[self.index(t)]
    }

    fn index(&self, t: i64) -> usize {
        let n = self.home.zone().local_day(t) - self.first;
        (n.max(0) as usize).min(self.days.len() - 1)
    }

    /// The first of them.
    pub fn first(&self) -> i64 {
        self.first
    }

    pub fn all(&self) -> &[Day] {
        &self.days
    }

    pub fn has_room(&self, room: &str) -> bool {
        self.rooms.contains_key(room)
    }

    /// Who is in a room at `t`: those of its stay who are in this home.
    pub fn in_room(&self, room: &str, t: i64) -> impl Iterator<Item = Who> + '_ {
        let i = self.index(t);
        let mut seen: Vec<Who> = Vec::new();
        self.rooms
            .get(room)
            .into_iter()
            .flat_map(move |all| all[i].iter())
            .filter(move |s| (s.from..s.to).contains(&t))
            .filter_map(|s| s.who)
            .filter(move |w| {
                let new = !seen.contains(w);
                seen.push(*w);
                new && self.home.is_here(*w, &self.days[i], t)
            })
    }

    /// Whether nobody is at home, and whether they sleep.
    fn empty(&self, t: i64) -> bool {
        self.at(t).plan.empty_at(t)
    }
    fn asleep(&self, t: i64) -> bool {
        self.at(t).plan.asleep_at(t)
    }
    fn dark(&self, t: i64) -> bool {
        self.home.house.weather(t).sun < 25.0
    }
}

/// A number on its way through the past.
pub struct Series<'a> {
    days: &'a Days<'a>,
    like: &'a Like,
    noise: f64,
    of: u64,
    powers: Vec<(What, f64)>,
    /// What it was at the last point, and when that was.
    was: Option<(i64, f64)>,
}

impl<'a> Series<'a> {
    /// `now` is what the value reads at the past's end.
    pub fn of(days: &'a Days<'a>, like: &'a Like, noise: f64, name: &str) -> Result<Series<'a>, String> {
        let mut powers = Vec::new();
        match like {
            Like::Power(all) => {
                for (name, sign) in all {
                    let what = What::named(name).ok_or_else(|| format!("no household has {name:?}"))?;
                    powers.push((what, *sign));
                }
            }
            Like::Room { room, .. }
            | Like::Co2 { room, .. }
            | Like::Humidity { room, .. }
            | Like::Light { room, .. }
                if !days.has_room(room) =>
            {
                return Err(format!("{room:?} is not among the home's rooms"));
            }
            Like::Mean(_) | Like::Sum(_) => return Err("it is worked out of others, which are not".into()),
            Like::Level(what) if !matches!(what.as_str(), "battery" | "car") => {
                return Err(format!("{what:?} has no level: battery or car"));
            }
            _ => {}
        }
        Ok(Series {
            days,
            like,
            noise,
            of: number_of(name),
            powers,
            was: None,
        })
    }

    /// How long before the first point asked for it has to begin, so that a
    /// room's air has settled.
    pub fn begins_before(&self) -> i64 {
        match self.like {
            Like::Room { .. } => 2 * DAY,
            Like::Co2 { .. } | Like::Humidity { .. } => 12 * HOUR,
            _ => 0,
        }
    }

    /// Whether what it reads now comes from elsewhere than the household, so
    /// that the past has to be led to it.
    pub fn is_led(&self) -> bool {
        !matches!(self.like, Like::Power(_) | Like::Level(_) | Like::Drain(_))
    }

    /// Its value at `t`, which is never before the last one asked for; none
    /// where it had none (the home battery before there was one).
    pub fn at(&mut self, t: i64, until: i64) -> Option<f64> {
        let v = match self.was {
            // In steps, so that no point far from the last one is too coarse.
            Some((last, _)) if self.begins_before() > 0 => {
                let mut x = last;
                let mut v = None;
                while x < t {
                    x = (x + STEP).min(t);
                    v = self.next(x, until);
                }
                v
            }
            _ => self.next(t, until),
        }?;
        let stray = chance(self.of, t.div_euclid(DAY), (t.rem_euclid(DAY) / MINUTE) as usize) * 2.0 - 1.0;
        Some(v + stray * self.noise)
    }

    fn next(&mut self, t: i64, until: i64) -> Option<f64> {
        let d = self.days;
        let house = d.home.house;
        // The hours since the last point, and what it was.
        let (h, was) = match self.was {
            Some((last, v)) => ((t - last) as f64 / HOUR as f64, Some(v)),
            None => (0.0, None),
        };
        let v = match self.like {
            Like::Power(_) => {
                let now = house.at(t);
                self.powers.iter().map(|(w, sign)| now.get(*w) * sign).sum()
            }
            Like::Level(what) => {
                let now = house.at(t);
                if what == "car" { now.car_level } else { now.level? }
            }
            Like::Weather { what, times, plus } => {
                let w = house.weather(t);
                let x = match what.as_str() {
                    "outdoor" => w.outdoor,
                    "cloud" => w.cloud,
                    "humidity" => w.humidity,
                    "rain" => w.rain,
                    "wind" => w.wind,
                    "wind_from" => w.wind_from,
                    "pressure" => w.pressure,
                    _ => w.sun,
                };
                x * times + plus
            }
            Like::Grid(what) => {
                let mix = house.grid_mix(t);
                match what.as_str() {
                    "renewable" => mix.renewable,
                    "fossil_free" => mix.fossil_free,
                    _ => mix.intensity,
                }
            }
            Like::Room {
                set,
                night,
                away,
                sun,
                heats,
                keeps,
                before,
                ..
            } => {
                let w = house.weather(t);
                let ahead = t + (before * HOUR as f64) as i64;
                let want = if d.empty(t) && d.empty(ahead) {
                    *away
                } else if d.asleep(t) {
                    *night
                } else {
                    *set
                };
                let was = was.unwrap_or(want.max((w.outdoor + 3.5).min(25.0)));
                // They open the windows when it is warmer inside.
                let keeps = if was > 24.5 && w.outdoor < was {
                    8.0
                } else {
                    *keeps
                };
                let mut v = was + (w.outdoor + 3.5 - was) * (h / keeps).min(1.0) + sun * w.sun / 1000.0 * h;
                // In the warm months nobody heats, and a room that is lived
                // in does not fall below what its people make of it.
                let holds = if house.heats(t) { want } else { want.min(UNHEATED) };
                if v < holds {
                    v = (v + heats * h).min(holds);
                }
                v.min(27.5)
            }
            Like::Co2 { room, each, airs } => {
                let people = d.in_room(room, t).count() as f64;
                let level = FRESH + people * each / airs;
                match was {
                    Some(was) => level + (was - level) * (-airs * h).exp(),
                    None => FRESH + 60.0,
                }
            }
            Like::Humidity { room, base, shower } => {
                let w = house.weather(t);
                let people = d.in_room(room, t).count() as f64;
                let calm = base + (w.outdoor - 8.0) * 0.5 + (w.humidity - 75.0) * 0.08;
                let level = calm + people * 1.2 + if people > 0.0 { *shower } else { 0.0 };
                let speed = if level > was.unwrap_or(calm) { 3.0 } else { 0.9 };
                match was {
                    Some(was) => level + (was - level) * (-speed * h).exp(),
                    None => calm,
                }
            }
            Like::Light { room, window, lamp } => {
                let w = house.weather(t);
                let plan = &d.at(t).plan;
                let on = d.dark(t) && !d.asleep(t) && d.in_room(room, t).any(|w| !plan.sleeps_at(w, t));
                window * (w.sun / 800.0).powf(0.8) + if on { *lamp } else { 0.0 }
            }
            Like::Day { low, high, peak } => {
                let c = d.home.zone().civil(t);
                let hour = f64::from(c.hour) + f64::from(c.minute) / 60.0;
                let wave = ((hour - peak) / 24.0 * std::f64::consts::TAU).cos();
                low + (high - low) * (wave + 1.0) / 2.0
            }
            Like::Mean(_) | Like::Sum(_) => return None,
            // From what it is now.
            Like::Drain(month) => (until - t) as f64 / (30 * DAY) as f64 * month,
            Like::Busy { rest, person, film } => {
                let day = d.at(t);
                let up = |w: &&Who| d.home.is_here(**w, day, t) && !day.plan.sleeps_at(**w, t);
                let awake = if d.asleep(t) {
                    0
                } else {
                    Who::FAMILY.iter().chain(&[Who::Vera]).filter(up).count()
                };
                let films = day.plan.tv.is_some_and(|(a, b)| (a..b).contains(&t));
                let many = person * awake as f64 + if films { *film } else { 0.0 };
                // Now more, now less, each quarter of an hour.
                let burst = chance(self.of ^ 7, t.div_euclid(15 * MINUTE), 0);
                rest * (0.7 + 0.6 * burst) + many * (0.25 + 1.5 * burst * burst)
            }
        };
        self.was = Some((t, v));
        Some(v)
    }
}
