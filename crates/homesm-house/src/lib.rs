//! A simulated household whose figures add up: the powers of a house with a
//! solar roof, a battery, a heat pump and an electric car, its water, its
//! weather, and what its people do. The simulated module shows it live, and
//! the demo writes the year behind it from the same functions, so that both
//! agree.
//!
//! - Everything follows from [`Params`]: the same parameters give the same
//!   day always. Nothing is random, nothing reads a clock.
//! - A day is worked out minute by minute in whole watts, and the grid closes
//!   the balance of each minute exactly. Totals are sums of those minutes, so
//!   a total at any time is the sum of the hours before it.
//! - A house begins [`DAYS_BEHIND`] days before it is made and is worked out
//!   as far as it is asked, [`MAX_DAYS`] days at most. In memory it keeps the
//!   totals at the start of each day, the car's charges and the machines'
//!   runs, and one day's minutes.

mod lights;
mod loads;
mod plan;
mod weather;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use homesm_base::time::{DAY, HOUR, MINUTE};
use homesm_base::tz::TimeZone;

pub use lights::{Ends, Lamp, Lit};
use loads::{Carry, LEAK_DAYS, Minute, Sheet};
pub use plan::{Days, Out, Place, Plan, Who};
pub use weather::{Climate, GridMix, Weather};

/// A house's first day is this many days before the day it was made: a year,
/// and the month a year ago to compare this month with.
pub const DAYS_BEHIND: i64 = 400;
/// Days a house is worked out for at most; past them it stands still.
pub const MAX_DAYS: i64 = 4_000;

/// The people's days a house keeps, the last ones worked out: a month and
/// some around the day that is looked at, about 1 kB each. The simulated
/// module asks for the same few for each of its values.
const PLANS: usize = 40;

/// What is counted. Powers are in W and energies in Wh, water in L a minute
/// and in L. Every one is zero or more: what goes both ways is counted each
/// way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum What {
    /// What the roof makes.
    Solar,
    GridIn,
    GridOut,
    /// Into the battery, and out of it.
    BatteryIn,
    BatteryOut,
    /// All the house uses: the sum of the loads below, the car with them.
    Home,
    HeatPump,
    Car,
    /// Electric heating or cooling (the cabin, the studio).
    Heaters,
    Fridge,
    Freezer,
    Cooking,
    Kettle,
    Coffee,
    Dishwasher,
    Washer,
    Dryer,
    Lights,
    Tv,
    Desk,
    /// The studio's second desk.
    DeskTwo,
    /// The forgotten one.
    Amplifier,
    /// Everything with no name of its own.
    Rest,
    /// The heat the heat pump makes, and what of it goes to the rooms.
    Heat,
    HeatRooms,
    Water,
    /// What of the water goes to the garden.
    GardenWater,
}

/// How many [`What`] there are.
pub const COUNT: usize = What::ALL.len();

impl What {
    pub const ALL: [What; 27] = [
        What::Solar,
        What::GridIn,
        What::GridOut,
        What::BatteryIn,
        What::BatteryOut,
        What::Home,
        What::HeatPump,
        What::Car,
        What::Heaters,
        What::Fridge,
        What::Freezer,
        What::Cooking,
        What::Kettle,
        What::Coffee,
        What::Dishwasher,
        What::Washer,
        What::Dryer,
        What::Lights,
        What::Tv,
        What::Desk,
        What::DeskTwo,
        What::Amplifier,
        What::Rest,
        What::Heat,
        What::HeatRooms,
        What::Water,
        What::GardenWater,
    ];

    pub fn name(self) -> &'static str {
        match self {
            What::Solar => "solar",
            What::GridIn => "grid_in",
            What::GridOut => "grid_out",
            What::BatteryIn => "battery_in",
            What::BatteryOut => "battery_out",
            What::Home => "home",
            What::HeatPump => "heat_pump",
            What::Car => "car",
            What::Heaters => "heaters",
            What::Fridge => "fridge",
            What::Freezer => "freezer",
            What::Cooking => "cooking",
            What::Kettle => "kettle",
            What::Coffee => "coffee",
            What::Dishwasher => "dishwasher",
            What::Washer => "washer",
            What::Dryer => "dryer",
            What::Lights => "lights",
            What::Tv => "tv",
            What::Desk => "desk",
            What::DeskTwo => "desk_two",
            What::Amplifier => "amplifier",
            What::Rest => "rest",
            What::Heat => "heat",
            What::HeatRooms => "heat_rooms",
            What::Water => "water",
            What::GardenWater => "garden_water",
        }
    }

    pub fn named(name: &str) -> Option<What> {
        What::ALL.into_iter().find(|w| w.name() == name)
    }

    /// What one of a minute's whole numbers is, in the unit of a power or flow.
    fn unit(self) -> f64 {
        match self {
            What::Water | What::GardenWater => 0.001,
            _ => 1.0,
        }
    }

    /// What a sum of a minute's whole numbers is, in Wh or L.
    fn sum_unit(self) -> f64 {
        match self {
            What::Water | What::GardenWater => 0.001,
            _ => 1.0 / 60.0,
        }
    }
}

/// Which of the story's homes it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Our house: four people, a roof, a battery, a heat pump, a car.
    Family,
    /// Grandma's flat.
    Flat,
    /// The cabin: empty but for the family's weekends there.
    Cabin,
    /// Eva's office.
    Studio,
}

impl Kind {
    pub fn named(name: &str) -> Option<Kind> {
        Some(match name {
            "family" => Kind::Family,
            "flat" => Kind::Flat,
            "cabin" => Kind::Cabin,
            "studio" => Kind::Studio,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    /// Wh it holds, W it takes and gives at most, % it keeps.
    pub capacity: f64,
    pub power: f64,
    pub reserve: f64,
    /// Since when it is there.
    pub since: i64,
}

/// What a house follows from.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub kind: Kind,
    pub seed: u64,
    /// When the demo was made: its "yesterday" and "three months ago" are
    /// counted from here. Keep it with the home, so that a restart goes on.
    pub made: i64,
    pub zone: TimeZone,
    pub latitude: f64,
    pub longitude: f64,
    pub climate: Climate,
    pub days: Days,
    /// The size of the solar roof, 0 for none.
    pub solar_kwp: f64,
    pub battery: Option<Battery>,
    pub car: bool,
}

/// The seed of the demo's story: one weather and one family for all its homes.
pub const STORY: u64 = 2_026;

impl Params {
    /// The story's home of a kind, made at `made`: its place, its roof, its battery.
    pub fn of(kind: Kind, made: i64) -> Params {
        let zone = TimeZone::named("Europe/London").unwrap_or_else(TimeZone::utc);
        let family = kind == Kind::Family;
        let made_day = zone.local_day(made);
        let cabin = kind == Kind::Cabin;
        Params {
            kind,
            seed: STORY,
            made,
            latitude: if cabin { 51.939 } else { 51.51 },
            longitude: if cabin { -3.269 } else { -0.13 },
            climate: if cabin {
                Climate::welsh_lake()
            } else {
                Climate::london()
            },
            days: Days::England,
            solar_kwp: if family { 6.0 } else { 0.0 },
            battery: family.then(|| Battery {
                capacity: 10_000.0,
                power: 5_000.0,
                reserve: 10.0,
                since: zone.at_day_time(made_day - 90, 12 * 3600),
            }),
            car: family,
            zone,
        }
    }

    /// The local day it was made on.
    pub fn made_day(&self) -> i64 {
        self.zone.local_day(self.made)
    }

    /// When Mia switched the forgotten amplifier off: yesterday before dinner.
    pub fn amplifier_until(&self) -> Option<i64> {
        (self.kind == Kind::Family).then(|| self.zone.at_day_time(self.made_day() - 1, 17 * 3600 + 24 * 60))
    }

    /// When the washing machine that leaked was started, twelve days ago.
    pub fn leak_at(&self) -> i64 {
        self.zone
            .at_day_time(self.made_day() - LEAK_DAYS, 13 * 3600 + 48 * 60)
    }
}

/// The house at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Now {
    pub t: i64,
    powers: [i32; COUNT],
    /// The home battery's charge in %; `None` without one.
    pub level: Option<f64>,
    /// The car's charge in %.
    pub car_level: f64,
    /// °C, and cloud cover in %.
    pub outdoor: f64,
    pub cloud: f64,
}

impl Now {
    /// The power in W, or the flow in L a minute.
    pub fn get(&self, what: What) -> f64 {
        f64::from(self.powers[what as usize]) * what.unit()
    }

    /// From the grid; below zero, to it.
    pub fn grid(&self) -> f64 {
        self.get(What::GridIn) - self.get(What::GridOut)
    }

    /// Into the battery; below zero, out of it.
    pub fn battery(&self) -> f64 {
        self.get(What::BatteryIn) - self.get(What::BatteryOut)
    }
}

/// What a time adds up to: energies in Wh, water in L.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sums([i64; COUNT]);

impl Sums {
    pub fn get(&self, what: What) -> f64 {
        self.0[what as usize] as f64 * what.sum_unit()
    }
}

/// An hour of the house.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hour {
    pub start: i64,
    pub sums: Sums,
    /// The battery's charge in %, at its least, its mean and its most.
    pub level: Option<[f64; 3]>,
    /// Means of the hour.
    pub outdoor: f64,
    pub cloud: f64,
}

/// One charge of the car.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Session {
    pub start: i64,
    pub end: i64,
    /// Wh.
    pub energy: f64,
    /// Its highest power in W.
    pub most: f64,
}

/// One run of a machine ([`What::Washer`], [`What::Dryer`],
/// [`What::Dishwasher`]) or of the garden's water ([`What::GardenWater`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    pub what: What,
    pub start: i64,
    pub end: i64,
}

struct State {
    /// For each day from the first: the sums before it, and what it was
    /// handed; and one more, for the day after the last one worked out.
    before: Vec<([i64; COUNT], Carry)>,
    sessions: Vec<Session>,
    runs: Vec<Run>,
    /// The days read last, the newest at the end: each by its place in
    /// `before`, with its first instant.
    days: Vec<(usize, i64, Vec<Minute>)>,
}

/// What the people of a household do on a local day (days since 1970), for
/// who needs no loads or weather: a [`House`] works out a year of them first.
pub fn plan_of(params: &Params, day: i64) -> Plan {
    plan::plan(params, day)
}

/// A house. See the crate's description.
pub struct House {
    params: Params,
    first: i64,
    /// How many days it holds, minute by minute.
    holds: usize,
    state: Mutex<State>,
    /// The people's days worked out last, [`PLANS`] at most.
    plans: Mutex<Vec<Arc<Plan>>>,
}

impl House {
    /// The house worked out up to the end of the day it was made on.
    pub fn new(params: Params) -> House {
        let first = params.made_day() - DAYS_BEHIND;
        let carry = Carry {
            battery: 0.0,
            car: 8_000.0,
            wash: 0.6,
            dishes: 0.5,
            charge: None,
        };
        let house = House {
            first,
            holds: 1,
            plans: Mutex::new(Vec::new()),
            state: Mutex::new(State {
                before: vec![([0; COUNT], carry)],
                sessions: Vec::new(),
                runs: Vec::new(),
                days: Vec::new(),
            }),
            params,
        };
        house.reach(&mut house.lock(), DAYS_BEHIND as usize);
        house
    }

    /// The house with its last `days` read held, for who reads the same
    /// ones again and again. A day takes about 200 KB; by itself it holds one.
    pub fn holding(mut self, days: usize) -> House {
        self.holds = days.clamp(1, DAYS_BEHIND as usize);
        self
    }

    pub fn params(&self) -> &Params {
        &self.params
    }

    /// The first instant of its first day: every total is 0 there.
    pub fn begins(&self) -> i64 {
        self.params.zone.at_day_time(self.first, 0)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Works a day out from what it was handed.
    fn work(&self, day: usize, mut carry: Carry) -> (i64, Worked, Carry) {
        let plan = plan::plan(&self.params, self.first + day as i64);
        let mut sheet = Sheet::new(&self.params, &plan);
        sheet.loads(&mut carry);
        sheet.close(&mut carry);
        (plan.start, (sheet.rows, sheet.runs, sheet.sessions), carry)
    }

    /// Works the days out up to and with `day`.
    fn reach(&self, s: &mut State, day: usize) {
        while s.before.len() <= day + 1 {
            let n = s.before.len() - 1;
            let Some((mut sums, carry)) = s.before.last().copied() else {
                return;
            };
            let (at, (rows, runs, sessions), carry) = self.work(n, carry);
            for r in &rows {
                for (sum, p) in sums.iter_mut().zip(r.p) {
                    *sum += i64::from(p);
                }
            }
            s.before.push((sums, carry));
            s.runs.extend(runs);
            s.sessions.extend(sessions);
            self.hold(s, (n, at, rows));
        }
    }

    fn hold(&self, s: &mut State, day: (usize, i64, Vec<Minute>)) {
        if s.days.len() >= self.holds {
            s.days.drain(..=s.days.len() - self.holds);
        }
        s.days.push(day);
    }

    /// The day that holds `t`, by its place, held to what a house covers.
    fn day_of(&self, t: i64) -> usize {
        (self.params.zone.local_day(t) - self.first).clamp(0, MAX_DAYS - 1) as usize
    }

    /// The minutes of the day of `t`: its place, its first instant and its rows.
    fn day<'a>(&self, s: &'a mut State, t: i64) -> (usize, i64, &'a [Minute]) {
        let n = self.day_of(t);
        self.reach(s, n);
        let held = s.days.iter().rposition(|d| d.0 == n);
        let i = held.unwrap_or_else(|| {
            let carry = s.before[n].1;
            let (at, (rows, _, _), _) = self.work(n, carry);
            self.hold(s, (n, at, rows));
            s.days.len() - 1
        });
        match s.days.get(i) {
            Some((n, at, rows)) => (*n, *at, rows),
            None => (n, t, &[]),
        }
    }

    /// The house at `t`.
    pub fn at(&self, t: i64) -> Now {
        let mut s = self.lock();
        let (_, at, rows) = self.day(&mut s, t);
        // Past the last day it covers a house stands still.
        let i = ((t - at) / MINUTE).max(0) as usize;
        let r = rows.get(i).or(rows.last()).copied().unwrap_or(Minute::NOTHING);
        Now {
            t,
            powers: r.p,
            level: self.level(t, r.level),
            car_level: f64::from(r.car),
            outdoor: f64::from(r.outdoor),
            cloud: f64::from(r.cloud),
        }
    }

    fn level(&self, t: i64, level: f32) -> Option<f64> {
        let b = self.params.battery?;
        (t >= b.since).then_some(f64::from(level))
    }

    /// Everything counted from the house's first instant to `t`, exactly the
    /// sum of its minutes, the running one by its part.
    pub fn sums(&self, t: i64) -> Sums {
        let mut s = self.lock();
        let (n, at, rows) = self.day(&mut s, t);
        let passed = (t - at).clamp(0, rows.len() as i64 * MINUTE);
        let whole = (passed / MINUTE) as usize;
        let mut sums = [0i64; COUNT];
        for r in &rows[..whole] {
            for (sum, p) in sums.iter_mut().zip(r.p) {
                *sum += i64::from(p);
            }
        }
        if let Some(r) = rows.get(whole) {
            for (sum, p) in sums.iter_mut().zip(r.p) {
                *sum += i64::from(p) * (passed % MINUTE) / MINUTE;
            }
        }
        for (sum, before) in sums.iter_mut().zip(s.before[n].0) {
            *sum += before;
        }
        Sums(sums)
    }

    /// One total at `t` since the house's first instant, Wh or L: what a
    /// meter shows that was new then.
    pub fn total(&self, what: What, t: i64) -> f64 {
        self.sums(t).get(what)
    }

    /// The whole hour that holds `t`.
    pub fn hour(&self, t: i64) -> Hour {
        let start = t - t.rem_euclid(HOUR);
        self.span(start, start + HOUR)
    }

    /// From `start` to `end`, whole minutes of at most a day: an hour or a part of one.
    pub fn span(&self, start: i64, end: i64) -> Hour {
        let mut s = self.lock();
        let mut out = Hour {
            start,
            sums: Sums([0; COUNT]),
            level: None,
            outdoor: 0.0,
            cloud: 0.0,
        };
        let mut minutes = 0;
        let mut level = (f64::MAX, 0.0, f64::MIN, 0);
        let end = end.min(start + DAY);
        let mut t = start;
        while t < end {
            let (_, at, rows) = self.day(&mut s, t);
            let from = ((t - at) / MINUTE).max(0) as usize;
            let to = (((end - at) / MINUTE).max(0) as usize).min(rows.len());
            if from >= to {
                break;
            }
            for (i, r) in rows[from..to].iter().enumerate() {
                for (sum, p) in out.sums.0.iter_mut().zip(r.p) {
                    *sum += i64::from(p);
                }
                out.outdoor += f64::from(r.outdoor);
                out.cloud += f64::from(r.cloud);
                minutes += 1;
                if let Some(l) = self.level(at + (from + i) as i64 * MINUTE, r.level) {
                    level = (level.0.min(l), level.1 + l, level.2.max(l), level.3 + 1);
                }
            }
            t = at + to as i64 * MINUTE;
        }
        if minutes > 0 {
            out.outdoor /= f64::from(minutes);
            out.cloud /= f64::from(minutes);
        }
        if level.3 > 0 {
            out.level = Some([level.0, level.1 / f64::from(level.3), level.2]);
        }
        out
    }

    /// The car's charges that began from `from` to before `to`, oldest
    /// first. One that is not over by the end of the last day asked for is
    /// left out.
    pub fn sessions(&self, from: i64, to: i64) -> Vec<Session> {
        let mut s = self.lock();
        // A night's charge ends the day after.
        let n = self.day_of(to) + 1;
        self.reach(&mut s, n);
        s.sessions
            .iter()
            .filter(|x| (from..to).contains(&x.start))
            .copied()
            .collect()
    }

    /// The machines' runs that began from `from` to before `to`.
    pub fn runs(&self, from: i64, to: i64) -> Vec<Run> {
        let mut s = self.lock();
        let n = self.day_of(to);
        self.reach(&mut s, n);
        s.runs
            .iter()
            .filter(|x| (from..to).contains(&x.start))
            .copied()
            .collect()
    }

    /// What the people do on the local day that holds `t`.
    pub fn plan(&self, t: i64) -> Plan {
        Plan::clone(&self.planned(t))
    }

    /// The same, as it is kept.
    pub fn planned(&self, t: i64) -> Arc<Plan> {
        let day = self.params.zone.local_day(t);
        let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = plans.iter().rev().find(|p| p.day == day) {
            return p.clone();
        }
        let p = Arc::new(plan::plan(&self.params, day));
        if plans.len() >= PLANS {
            plans.remove(0);
        }
        plans.push(p.clone());
        p
    }

    /// Where one of the family is at `t`; `None`: at home.
    pub fn out_at(&self, who: Who, t: i64) -> Option<Place> {
        self.plan(t).out_at(who, t)
    }

    /// Whether the rooms are heated on the local day that holds `t`: never
    /// in the warm months, nor on a mild day before or after them.
    pub fn heats(&self, t: i64) -> bool {
        let zone = &self.params.zone;
        let noon = zone.at_day_time(zone.local_day(t), 12 * 3600);
        weather::heats(&self.params.climate, self.params.seed, noon)
    }

    /// How warm a lived-in room is that is not heated, in °C: warmer than
    /// outside by its people, its machines and the sun, slow to follow, and
    /// with the windows open on hot days.
    pub fn unheated(&self, t: i64) -> f64 {
        weather::unheated(&self.params.climate, self.params.seed, self.params.longitude, t)
    }

    /// The weather at `t`, at any time.
    pub fn weather(&self, t: i64) -> Weather {
        let p = &self.params;
        weather::weather(&p.climate, p.seed, p.latitude, p.longitude, t)
    }

    /// What the grid's power is made of at `t`, at any time.
    pub fn grid_mix(&self, t: i64) -> GridMix {
        weather::grid_mix(self.params.seed, t, &self.weather(t))
    }
}

/// A day's minutes, the machines' runs and the charges that ended.
type Worked = (Vec<Minute>, Vec<Run>, Vec<Session>);

#[cfg(test)]
mod tests;
