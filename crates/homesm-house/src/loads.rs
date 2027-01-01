//! What uses power and water in the house, minute by minute through a day,
//! and how the car, the battery and the grid close the balance.

use homesm_base::sun;
use homesm_base::time::{HOUR, MINUTE};

use crate::plan::{Place, Plan, Who};
use crate::weather::{self, unit};
use crate::{COUNT, Kind, Params, Run, Session, What};

/// Nodes the sun and the weather are worked out at; between them they move in a line.
const NODE: i64 = 10;
/// The car: what its battery holds, how full it is charged, what it charges
/// with on one phase, and the least a charge on the sun takes (6 A).
const CAR_WH: f64 = 60_000.0;
const CAR_LIMIT: f64 = 80.0;
const CAR_W: i32 = 3_680;
const CAR_MIN_W: i32 = 1_380;
const CAR_STEP_W: i32 = 230;
/// The most it takes from the sun left over: 8 A.
const CAR_SUN_W: i32 = 1_840;
/// The car charges at night from 23:30, for four hours at most: before a
/// working day whatever it lacks, after one that a free day follows what the
/// work took; between two free days it waits for the sun.
const NIGHT_FROM: u32 = 23 * 3600 + 1800;
const NIGHT_TO: u32 = 3 * 3600 + 1800;
const NIGHT_LEAST_WH: f64 = 600.0;
const FREE_LEAST_WH: f64 = 4_000.0;
/// Energy a working day, a trip to town and the way to the cabin and back take.
const WORK_WH: f64 = 5_200.0;
const TOWN_WH: f64 = 2_600.0;
const CABIN_WH: f64 = 31_000.0;
/// What the battery loses each way.
const ONE_WAY: f64 = 0.95;
/// Whole watts below which the battery rests.
const REST_W: i32 = 25;

/// One minute of the house: powers in whole watts, water in millilitres a minute.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Minute {
    pub p: [i32; COUNT],
    /// The battery's charge in %, the car's in %.
    pub level: f32,
    pub car: f32,
    pub outdoor: f32,
    pub cloud: f32,
}

impl Minute {
    pub const NOTHING: Minute = Minute {
        p: [0; COUNT],
        level: 0.0,
        car: 0.0,
        outdoor: 0.0,
        cloud: 0.0,
    };
}

/// What one day hands to the next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Carry {
    /// Energy in the home battery, Wh.
    pub battery: f64,
    /// What the car lacks to its limit, Wh from the socket.
    pub car: f64,
    /// Washing and dishes waiting, in machines full.
    pub wash: f64,
    pub dishes: f64,
    /// A charge that went on past midnight: when it began, what it took so
    /// far in watt-minutes, its last minute with power, its highest power.
    pub charge: Option<(i64, i64, i64, i32)>,
}

pub(crate) struct Sheet<'a> {
    pub plan: &'a Plan,
    pub rows: Vec<Minute>,
    pub runs: Vec<Run>,
    pub sessions: Vec<Session>,
    p: &'a Params,
}

fn line(a: f64, b: f64, of: i64) -> f64 {
    a + (b - a) * of as f64 / NODE as f64
}

impl<'a> Sheet<'a> {
    /// The day with its weather and what the roof gives.
    pub fn new(p: &'a Params, plan: &'a Plan) -> Sheet<'a> {
        let minutes = (plan.end - plan.start) / MINUTE;
        let noon = weather::noon_height(p.latitude, p.longitude, plan.start + 12 * HOUR);
        let node = |n: i64| {
            let t = plan.start + n * NODE * MINUTE;
            let cloud = weather::cloud(&p.climate, p.seed, t);
            let outdoor = weather::outdoor(&p.climate, p.seed, p.longitude, t, cloud);
            let clear = if p.solar_kwp > 0.0 {
                weather::clear_sun(sun::elevation(t, p.latitude, p.longitude), noon)
            } else {
                0.0
            };
            (cloud, outdoor, clear)
        };
        let mut rows = Vec::with_capacity(minutes as usize);
        let mut a = node(0);
        for n in 0..=(minutes - 1) / NODE {
            let b = node(n + 1);
            for m in 0..NODE.min(minutes - n * NODE) {
                let t = plan.start + (n * NODE + m) * MINUTE;
                let (cloud, outdoor) = (line(a.0, b.0, m), line(a.1, b.1, m));
                let clear = line(a.2, b.2, m);
                let mut row = Minute {
                    outdoor: outdoor as f32,
                    cloud: (cloud * 100.0) as f32,
                    ..Minute::NOTHING
                };
                if clear > 1.0 {
                    let plane = clear * weather::through(p.seed, t, cloud);
                    // Hot panels give less; wires and the inverter take their share.
                    let warm = 1.0 - 0.0035 * (outdoor + plane * 0.028 - 25.0);
                    let w = p.solar_kwp * plane * 0.66 * warm;
                    row.p[What::Solar as usize] = w.min(p.solar_kwp * 900.0).max(0.0) as i32;
                }
                rows.push(row);
            }
            a = b;
        }
        Sheet {
            plan,
            rows,
            runs: Vec::new(),
            sessions: Vec::new(),
            p,
        }
    }

    fn index(&self, t: i64) -> i64 {
        (t - self.plan.start).div_euclid(MINUTE)
    }

    /// Adds `f(minute since from)` to `what` for `minutes` from `from`, as far as the day goes.
    fn put(&mut self, what: What, from: i64, minutes: i64, f: impl Fn(i64) -> f64) {
        let at = self.index(from);
        for m in 0..minutes {
            if let Some(row) = usize::try_from(at + m).ok().and_then(|i| self.rows.get_mut(i)) {
                row.p[what as usize] += f(m).max(0.0).round() as i32;
            }
        }
    }

    /// The same for the minutes from one instant to another.
    fn between(&mut self, what: What, from: i64, to: i64, f: impl Fn(i64) -> f64) {
        self.put(what, from, (to - from) / MINUTE, f);
    }

    fn unit(&self, salt: u64) -> f64 {
        unit(self.p.seed, 500 + salt, self.plan.day)
    }

    /// Water for a few minutes.
    fn water(&mut self, from: i64, minutes: i64, litres_a_minute: f64) {
        self.put(What::Water, from, minutes, |_| litres_a_minute * 1000.0);
    }

    /// A compressor's cycles through the whole day: `on_w` for a part of
    /// each `period` minutes.
    fn cycles(&mut self, what: What, salt: u64, period: i64, part: f64, on_w: f64) {
        let first = self.plan.start.div_euclid(MINUTE);
        let seed = self.p.seed;
        self.put(what, self.plan.start, self.rows.len() as i64, |m| {
            let n = (first + m).div_euclid(period);
            let of = (first + m).rem_euclid(period) as f64 / period as f64;
            let part = part * (0.85 + 0.3 * unit(seed, salt, n));
            if of < part { on_w } else { 0.0 }
        });
    }

    /// Whether it is dark enough for lamps at a minute of the day.
    fn dark(&self) -> Vec<bool> {
        let (lat, lon) = (self.p.latitude, self.p.longitude);
        let mut out = Vec::with_capacity(self.rows.len());
        for (i, r) in self.rows.iter().enumerate() {
            if i % 10 == 0 {
                let t = self.plan.start + i as i64 * MINUTE;
                // Under thick clouds lamps go on earlier.
                let height = sun::elevation(t, lat, lon);
                out.push(height < 1.0 + 4.0 * f64::from(r.cloud) / 100.0);
            } else {
                out.push(out.last().copied().unwrap_or(false));
            }
        }
        out
    }

    /// Lamps while people are up at home and it is dark: `evening` watts, changing by the quarter.
    fn lights(&mut self, evening: f64) {
        let Some(night) = self.plan.good_night.or(self.plan.wake) else {
            return;
        };
        let dark = self.dark();
        let (seed, start) = (self.p.seed, self.plan.start);
        let wake = self.plan.wake.unwrap_or(start);
        for (i, dark) in dark.into_iter().enumerate() {
            let t = start + i as i64 * MINUTE;
            if !dark || t < wake || t >= night || self.plan.empty_at(t) {
                continue;
            }
            let quarter = t.div_euclid(15 * MINUTE);
            let w = evening * (0.55 + 0.8 * unit(seed, 60, quarter));
            if let Some(r) = self.rows.get_mut(i) {
                r.p[What::Lights as usize] += w as i32;
            }
        }
    }

    /// The start of `minutes` with the most sun among a few late mornings and noons.
    fn sunniest(&self, minutes: i64, from_hour: i64) -> (i64, f64) {
        let mut best = (0, -1.0);
        for quarter in 0..12 {
            let t = self.plan.start + from_hour * HOUR + quarter * 15 * MINUTE;
            let i = self.index(t).max(0) as usize;
            let sum: i64 = self
                .rows
                .iter()
                .skip(i)
                .take(minutes as usize)
                .map(|r| i64::from(r.p[What::Solar as usize]))
                .sum();
            let mean = sum as f64 / minutes as f64;
            if mean > best.1 {
                best = (t, mean);
            }
        }
        best
    }

    fn run(&mut self, what: What, start: i64, minutes: i64) {
        self.runs.push(Run {
            what,
            start,
            end: start + minutes * MINUTE,
        });
    }

    // -------------------------------------------------------------- the houses

    pub fn loads(&mut self, carry: &mut Carry) {
        match self.p.kind {
            Kind::Family => self.family(carry),
            Kind::Flat => self.flat(),
            Kind::Cabin => self.cabin(),
            Kind::Studio => self.studio(),
        }
    }

    fn family(&mut self, carry: &mut Carry) {
        let plan = self.plan;
        let (start, all) = (plan.start, self.rows.len() as i64);
        let seed = self.p.seed;
        // Router, network, NAS, televisions and chargers asleep, pumps, the alarm.
        let hour = move |m: i64, salt: u64| unit(seed, salt, (start / MINUTE + m).div_euclid(20));
        self.put(What::Rest, start, all, |m| 122.0 + 14.0 * hour(m, 61));
        self.cycles(What::Fridge, 62, 47, 0.30, 68.0);
        self.cycles(What::Freezer, 63, 58, 0.36, 74.0);
        if let Some(until) = self.p.amplifier_until() {
            let to = until.min(plan.end);
            self.between(What::Amplifier, start, to.max(start), |_| 18.0);
        }
        self.heat_pump();
        self.garden();
        if plan.away {
            return;
        }
        // Someone is up: small things here and there.
        let night = plan.good_night.unwrap_or(plan.end);
        if let Some(wake) = plan.wake {
            for m in 0..all {
                let t = start + m * MINUTE;
                if t >= wake && t < night && !plan.empty_at(t) {
                    let w = 18.0 + 64.0 * hour(m, 64);
                    if let Some(r) = self.rows.get_mut(m as usize) {
                        r.p[What::Rest as usize] += w as i32;
                    }
                }
            }
            // The bathroom: hair dryer, two showers.
            self.put(What::Rest, wake + 14 * MINUTE, 5, |_| 1_150.0);
            self.water(wake + 5 * MINUTE, 6, 8.0);
            self.water(wake + 17 * MINUTE, 5, 8.5);
        }
        if let Some(b) = plan.breakfast {
            self.kettle(b);
            self.coffee(b + 3 * MINUTE);
            if plan.free {
                self.kettle(b + 130 * MINUTE);
                self.coffee(b + 95 * MINUTE);
                self.put(What::Cooking, b, 9, |_| 1_100.0);
            }
        }
        if let Some(n) = plan.noon {
            self.coffee(n + 14 * MINUTE);
            // A small lunch.
            self.put(What::Cooking, n + 10 * MINUTE, 11, |m| {
                if m % 3 == 2 { 200.0 } else { 1_100.0 }
            });
        }
        if plan.free && !plan.away && plan.wake.is_some() {
            let lunch = start + 11 * HOUR + 40 * MINUTE;
            if !plan.empty_at(lunch) {
                self.put(
                    What::Cooking,
                    lunch,
                    38,
                    |m| if m % 5 > 2 { 350.0 } else { 1_700.0 },
                );
                self.water(lunch + 40 * MINUTE, 5, 5.0);
            }
        }
        if let Some(h) = plan.home
            && !plan.empty_at(h + 6 * MINUTE)
        {
            self.kettle(h + 6 * MINUTE);
        }
        if let Some(d) = plan.dinner {
            self.put(What::Cooking, d - 34 * MINUTE, 30, |m| {
                if m % 4 == 3 { 300.0 } else { 1_650.0 }
            });
            if self.unit(1) < 0.42 {
                // The oven heats up, then holds.
                self.put(What::Cooking, d - 52 * MINUTE, 50, |m| {
                    if m < 9 || m % 6 < 2 { 2_250.0 } else { 40.0 }
                });
            }
            self.water(d - 30 * MINUTE, 6, 5.0);
            self.water(d + 34 * MINUTE, 7, 5.0);
            // The children's bath or shower, and a shower later.
            if self.unit(2) < 0.4 {
                self.water(d + 48 * MINUTE, 9, 11.0);
            } else {
                self.water(d + 50 * MINUTE, 7, 7.5);
            }
            self.water(night - 34 * MINUTE, 6, 8.0);
        }
        if let Some(s) = plan.story
            && self.unit(3) < 0.7
        {
            self.kettle(s + 34 * MINUTE);
        }
        self.lights(64.0);
        if let Some((from, to)) = plan.tv {
            self.between(What::Tv, from, to, |m| 104.0 + 12.0 * hour(m, 65));
        }
        if plan.free
            && let Some(b) = plan.breakfast
        {
            // Saturday morning cartoons.
            self.put(What::Tv, b - 20 * MINUTE, 52, |_| 108.0);
        }
        self.desk();
        self.wash(carry);
        // Toilets and taps through the day.
        for n in 0..19 {
            let m = (unit(seed, 66, plan.day * 32 + n) * all as f64) as i64;
            let t = start + m * MINUTE;
            let asleep = plan.asleep_at(t) && n % 4 != 0;
            if !asleep && !plan.empty_at(t) {
                self.water(t, 1, if n % 3 == 0 { 3.5 } else { 7.0 });
            }
        }
    }

    fn kettle(&mut self, at: i64) {
        self.put(What::Kettle, at, 3, |_| 1_980.0);
        self.water(at - MINUTE, 1, 1.2);
    }

    fn coffee(&mut self, at: i64) {
        self.put(What::Coffee, at, 2, |_| 1_320.0);
        self.put(What::Coffee, at + 2 * MINUTE, 12, |_| 38.0);
    }

    /// The desk at home: a working day at it, an evening hour, a little asleep.
    fn desk(&mut self) {
        let plan = self.plan;
        self.put(What::Desk, plan.start, self.rows.len() as i64, |_| 4.0);
        for (from, to) in &plan.desk {
            self.between(What::Desk, *from, *to, |m| 92.0 + ((m / 11) % 4) as f64 * 9.0);
        }
        if let Some(from) = plan.evening_desk(self.p) {
            self.put(What::Desk, from, 70, |m| 74.0 + ((m / 9) % 3) as f64 * 8.0);
        }
    }

    /// The washing machine, the dryer and the dishwasher, at noon when the
    /// sun is out: a full machine waits a day or two for it.
    fn wash(&mut self, carry: &mut Carry) {
        let plan = self.plan;
        carry.wash += 0.66;
        carry.dishes += if plan.free { 1.0 } else { 0.85 };
        if plan.wake.is_none() && plan.home.is_none() {
            return;
        }
        // Back from the cabin on Sunday evening: tomorrow.
        if plan.wake.is_none() {
            carry.wash += 0.5;
            return;
        }
        let kwp = self.p.solar_kwp.max(1.0);
        let leaked = plan.day == self.p.made_day() - LEAK_DAYS;
        let (at, sun) = self.sunniest(80, 10);
        let sunny = sun > 330.0 * kwp;
        if leaked || carry.wash >= 2.0 || (carry.wash >= 1.0 && sunny) {
            let at = if leaked { self.p.leak_at() } else { at };
            // The machine that leaked was stopped by its valve.
            let minutes = if leaked { 22 } else { 112 };
            carry.wash -= if leaked { 0.0 } else { 1.0 };
            self.put(What::Washer, at, minutes, |m| match m {
                0..=6 => 60.0,
                7..=25 => 2_050.0,
                104.. => 420.0,
                _ if m % 7 < 4 => 190.0,
                _ => 30.0,
            });
            self.water(at + MINUTE, 3, 5.0);
            if !leaked {
                self.water(at + 48 * MINUTE, 3, 5.5);
                self.water(at + 76 * MINUTE, 3, 5.5);
            }
            self.run(What::Washer, at, minutes);
            let outside = self
                .rows
                .get(self.index(at) as usize)
                .is_some_and(|r| r.outdoor > 15.0);
            if !leaked && (!outside || self.unit(5) < 0.25) {
                // Someone is home to move it: after noon.
                let from = (at + 125 * MINUTE).max(plan.noon.map_or(0, |n| n + 25 * MINUTE));
                let out = plan.empty.iter().find(|(a, b)| (*a..*b).contains(&from));
                let from = out.map_or(from, |(_, back)| back + 8 * MINUTE);
                self.put(What::Dryer, from, 118, |m| {
                    if m > 108 {
                        160.0
                    } else {
                        690.0 + ((m / 13) % 3) as f64 * 40.0
                    }
                });
                self.run(What::Dryer, from, 118);
            }
        }
        if carry.dishes >= 0.95 {
            let (at, _) = self.sunniest(100, 11);
            let at = at + 20 * MINUTE;
            carry.dishes = (carry.dishes - 1.0).max(0.0);
            self.put(What::Dishwasher, at, 136, |m| match m {
                9..=23 | 88..=98 => 1_900.0,
                0..=100 => 62.0,
                _ => 8.0,
            });
            self.water(at + 2 * MINUTE, 2, 2.5);
            self.water(at + 84 * MINUTE, 2, 2.5);
            self.run(What::Dishwasher, at, 136);
        }
    }

    /// The garden's water before sunrise on dry, warm days.
    fn garden(&mut self) {
        let noon = self.rows.get(self.rows.len() / 2);
        let dry = noon.is_some_and(|r| r.cloud < 62.0 && r.outdoor > 17.5);
        if dry {
            let from = self.plan.start + 5 * HOUR + 40 * MINUTE;
            self.put(What::Water, from, 24, |_| 12_000.0);
            self.put(What::GardenWater, from, 24, |_| 12_000.0);
            self.run(What::GardenWater, from, 24);
        }
    }

    /// Heating by the outdoor temperature with a night setback, and the hot
    /// water at the end of the night's tariff. Below its least power the
    /// heat pump runs a part of each hour.
    fn heat_pump(&mut self) {
        const LOSS_W_A_K: f64 = 142.0;
        const LEAST_HEAT: f64 = 2_600.0;
        const MOST_HEAT: f64 = 9_000.0;
        const HOT_WATER_HEAT: f64 = 5_200.0;
        let (p, plan) = (self.p, self.plan);
        let mean = weather::mean(&p.climate, p.seed, plan.start + 12 * HOUR);
        let heating = weather::heats(&p.climate, p.seed, plan.start + 12 * HOUR);
        // Hot water for those who were home the evening before, and a
        // little against the cold of the pipes.
        let yesterday = crate::plan::plan(p, plan.day - 1);
        let litres = match (yesterday.dinner.is_some(), plan.away) {
            (true, _) => 118.0 + 40.0 * self.unit(6),
            (false, false) => 45.0,
            (false, true) => 0.0,
        };
        let boil_from = plan.start + 3 * HOUR + 50 * MINUTE;
        let boil = (litres * 46.5 / HOT_WATER_HEAT * 60.0) as i64;
        let first = plan.start.div_euclid(MINUTE);
        let empty_now = plan.away || (plan.wake.is_none() && plan.home.is_some());
        for i in 0..self.rows.len() {
            let t = plan.start + i as i64 * MINUTE;
            let Some(r) = self.rows.get_mut(i) else { return };
            let outdoor = f64::from(r.outdoor);
            let lift = |supply: f64| (supply - outdoor).max(12.0);
            // The share of an ideal machine between outdoors and the water it heats.
            let cop = |supply: f64| (0.43 * (supply + 273.0) / lift(supply)).clamp(1.8, 5.6);
            if (boil_from..boil_from + boil * MINUTE).contains(&t) {
                let w = HOT_WATER_HEAT / cop(52.0);
                r.p[What::Heat as usize] = HOT_WATER_HEAT as i32;
                r.p[What::HeatPump as usize] = w as i32 + 30;
                continue;
            }
            let mut w = 9.0;
            if heating {
                let hour = (t - plan.start) as f64 / HOUR as f64;
                // The whole house follows slowly: half the day's swing.
                let felt = 0.5 * outdoor + 0.5 * mean;
                let sun = f64::from(r.p[What::Solar as usize]) / p.solar_kwp.max(1.0) / 1000.0;
                let setback = match hour {
                    _ if empty_now => -4.0,
                    h if !(4.6..22.5).contains(&h) => -3.5,
                    h if h < 7.2 => 3.0,
                    _ if plan.empty_at(t) => -0.8,
                    _ => 0.0,
                };
                let need = LOSS_W_A_K * (16.8 + setback - felt - 3.0 * sun);
                let heat = if need <= 150.0 {
                    0.0
                } else if need < LEAST_HEAT {
                    let of = (first + i as i64).rem_euclid(56) as f64 / 56.0;
                    if of < need / LEAST_HEAT { LEAST_HEAT } else { 0.0 }
                } else {
                    need.min(MOST_HEAT)
                };
                w += 24.0;
                if heat > 0.0 {
                    let supply = 33.0 + (5.0 - outdoor).max(0.0) * 0.45;
                    w += heat / cop(supply);
                    r.p[What::Heat as usize] = heat as i32;
                    r.p[What::HeatRooms as usize] = heat as i32;
                }
            }
            r.p[What::HeatPump as usize] = w as i32;
        }
    }

    fn flat(&mut self) {
        let plan = self.plan;
        let (start, all, seed) = (plan.start, self.rows.len() as i64, self.p.seed);
        self.put(What::Rest, start, all, |m| {
            21.0 + 6.0 * unit(seed, 61, (start / MINUTE + m) / 30)
        });
        self.cycles(What::Fridge, 62, 51, 0.28, 60.0);
        if let Some(b) = plan.breakfast {
            self.kettle(b);
        }
        if let Some(n) = plan.noon {
            self.put(What::Cooking, n - 35 * MINUTE, 28, |m| {
                if m % 4 == 3 { 100.0 } else { 1_150.0 }
            });
            self.kettle(n + 150 * MINUTE);
        }
        if let Some(d) = plan.dinner {
            self.put(What::Cooking, d - 15 * MINUTE, 10, |_| 800.0);
            if self.unit(7) < 0.6 {
                self.kettle(d + 40 * MINUTE);
            }
        }
        if let Some((from, to)) = plan.tv {
            self.between(What::Tv, from, to, |_| 78.0);
        }
        self.lights(26.0);
    }

    fn cabin(&mut self) {
        let plan = self.plan;
        let (start, all) = (plan.start, self.rows.len() as i64);
        self.put(What::Rest, start, all, |_| 14.0);
        // Electric heating: 8 °C against the frost, 20 °C from the afternoon
        // they come.
        let first = start.div_euclid(MINUTE);
        let heating = weather::heats(&self.p.climate, self.p.seed, start + 12 * HOUR);
        let warm_from = plan.home.map_or(start, |h| h - 5 * HOUR);
        for i in 0..self.rows.len() {
            let t = start + i as i64 * MINUTE;
            let here = !plan.away
                && t >= warm_from
                && plan.empty.last().is_none_or(|(a, b)| *b < plan.end || t < *a);
            let inside = if here { 19.0 } else { 7.0 };
            let Some(r) = self.rows.get_mut(i) else { return };
            let need = 72.0 * (inside - f64::from(r.outdoor));
            let of = (first + i as i64).rem_euclid(30) as f64 / 30.0;
            if heating && need > 0.0 && of < need / 2_400.0 {
                r.p[What::Heaters as usize] = 2_400;
            }
        }
        if plan.away {
            return;
        }
        self.cycles(What::Fridge, 62, 49, 0.32, 58.0);
        if let Some(b) = plan.breakfast {
            self.kettle(b);
            self.put(What::Cooking, b + 4 * MINUTE, 10, |_| 1_200.0);
        }
        if let Some(d) = plan.dinner {
            self.put(What::Cooking, d - 40 * MINUTE, 36, |m| {
                if m % 4 == 3 { 200.0 } else { 1_500.0 }
            });
        }
        self.lights(38.0);
    }

    fn studio(&mut self) {
        let plan = self.plan;
        let (start, all, seed) = (plan.start, self.rows.len() as i64, self.p.seed);
        self.put(What::Rest, start, all, |m| {
            58.0 + 8.0 * unit(seed, 61, (start / MINUTE + m) / 30)
        });
        self.cycles(What::Fridge, 62, 53, 0.27, 52.0);
        self.put(What::Desk, start, all, |_| 3.0);
        self.put(What::DeskTwo, start, all, |_| 3.0);
        let (Some(from), Some(to)) = (plan.wake, plan.good_night) else {
            return;
        };
        self.between(What::DeskTwo, from + 25 * MINUTE, to - 4 * MINUTE, |m| {
            88.0 + ((m / 12) % 4) as f64 * 7.0
        });
        // Eva's own desk, on the mornings she comes.
        let family = crate::plan::plan(
            &Params {
                kind: Kind::Family,
                ..self.p.clone()
            },
            plan.day,
        );
        if let Some(o) = family
            .out
            .iter()
            .find(|o| o.who == Who::Eva && o.place == Place::Studio)
        {
            self.between(What::Desk, o.from + 16 * MINUTE, o.to - 14 * MINUTE, |m| {
                104.0 + ((m / 10) % 4) as f64 * 8.0
            });
        }
        if let Some(b) = plan.breakfast {
            self.coffee(b);
            self.coffee(b + 130 * MINUTE);
            self.coffee(b + 260 * MINUTE);
        }
        if self.unit(8) < 0.5 {
            self.put(What::Tv, from + 100 * MINUTE, 55, |_| 96.0);
        }
        self.lights(85.0);
        // Cooling above 26 °C, warming below 6 °C beside the building's own heating.
        for i in 0..self.rows.len() {
            let t = start + i as i64 * MINUTE;
            let Some(r) = self.rows.get_mut(i) else { return };
            let outdoor = f64::from(r.outdoor);
            if t >= from && t < to {
                let w = 95.0 * (outdoor - 25.0).max(0.0) + 40.0 * (6.0 - outdoor).max(0.0);
                if w > 60.0 {
                    r.p[What::Heaters as usize] = w.min(1_100.0) as i32;
                }
            }
        }
    }

    // -------------------------------------------------------------- the balance

    /// When the car is away, and what each absence takes.
    fn drives(&self) -> Vec<(i64, i64, f64)> {
        let mut out: Vec<(i64, i64, f64)> = Vec::new();
        for o in &self.plan.out {
            let driver = o.who == Who::Mark;
            let wh = match o.place {
                Place::Work => WORK_WH,
                Place::Football | Place::Pool => TOWN_WH,
                // On foot when he runs; the trips of the weekend take the car.
                Place::Town if self.plan.free => TOWN_WH,
                Place::Cabin => CABIN_WH / 2.0,
                _ => continue,
            };
            if driver {
                out.push((o.from, o.to, wh));
            }
        }
        out
    }

    /// The car, the battery and the grid, minute by minute: the car takes
    /// its need at night, and on free days what the sun leaves over; the
    /// battery takes the rest of the sun and gives it back to the house;
    /// the grid closes the balance.
    pub fn close(&mut self, carry: &mut Carry) {
        const LOADS: std::ops::RangeInclusive<usize> = What::HeatPump as usize..=What::Rest as usize;
        let (p, plan) = (self.p, self.plan);
        let drives = if p.car { self.drives() } else { Vec::new() };
        let half = plan.start + 12 * HOUR;
        let night_to = p.zone.at_day_time(plan.day, NIGHT_TO);
        let night_from = p.zone.at_day_time(plan.day, NIGHT_FROM);
        // From when it charges in the night after a day.
        let least = |day: i64| match (p.days.free(day), p.days.free(day + 1)) {
            (_, false) => NIGHT_LEAST_WH,
            (false, true) => FREE_LEAST_WH,
            (true, true) => f64::INFINITY,
        };
        let (least_before, least_after) = (least(plan.day - 1), least(plan.day));
        let mut amps_w = 0;
        for i in 0..self.rows.len() {
            let t = plan.start + i as i64 * MINUTE;
            let Some(r) = self.rows.get_mut(i) else { return };
            let house: i32 = r.p[LOADS].iter().sum();
            let solar = r.p[What::Solar as usize];
            // The car.
            let mut away = false;
            for (from, to, wh) in &drives {
                if (*from..*to).contains(&t) {
                    away = true;
                    // The way there and the way back; to the cabin one of them a day.
                    let way = if *wh > 10_000.0 { 80 } else { 22 } * MINUTE;
                    let whole = *from <= plan.start || *to >= plan.end;
                    let going = t < *from + way && *from > plan.start;
                    let coming = t >= *to - way && *to < plan.end;
                    if going || coming {
                        let part = if whole { 1.0 } else { 0.5 };
                        carry.car += wh * part / (way / MINUTE) as f64;
                    }
                }
            }
            let mut car = 0;
            if p.car && !away {
                let begun = carry.charge.is_some();
                let night = t < night_to || t >= night_from;
                let least = if t < half { least_before } else { least_after };
                if night && carry.car > if begun { 30.0 } else { least } {
                    car = CAR_W.min((carry.car * 60.0) as i32).max(1);
                } else if plan.free && t < half + 5 * HOUR && carry.car > if begun { 30.0 } else { 2_500.0 } {
                    // The current is set every ten minutes, from the sun left over.
                    if i % 10 == 0 {
                        let left = solar - house;
                        amps_w = if left >= CAR_MIN_W {
                            left.min(CAR_SUN_W) / CAR_STEP_W * CAR_STEP_W
                        } else {
                            0
                        };
                    }
                    car = amps_w.min((carry.car * 60.0) as i32);
                } else {
                    amps_w = 0;
                }
            }
            carry.car = (carry.car - f64::from(car) / 60.0).max(0.0);
            r.p[What::Car as usize] = car;
            if car > 0 {
                let c = carry.charge.get_or_insert((t, 0, t, 0));
                c.1 += i64::from(car);
                c.2 = t + MINUTE;
                c.3 = c.3.max(car);
            }
            // Over: the car drives off, is full, or the sun left it for an hour.
            if let Some((from, sum, last, most)) = carry.charge
                && (away || carry.car <= 30.0 || t - last > HOUR)
            {
                self.sessions.push(Session {
                    start: from,
                    end: last,
                    energy: sum as f64 / 60.0,
                    most: f64::from(most),
                });
                carry.charge = None;
            }
            r.car = (CAR_LIMIT - carry.car * 0.92 / CAR_WH * 100.0).max(6.0) as f32;
            // The battery.
            let home = house + car;
            let (mut charge, mut give) = (0, 0);
            if let Some(b) = p.battery.filter(|b| t >= b.since) {
                let least = b.capacity * b.reserve / 100.0;
                if carry.battery < least {
                    carry.battery = least;
                }
                let left = solar - home;
                // It does not feed the car.
                let lack = house - solar;
                if left > REST_W {
                    let room = (b.capacity - carry.battery) * 60.0 / ONE_WAY;
                    charge = left.min(b.power as i32).min(room as i32).max(0);
                } else if lack > REST_W {
                    let holds = (carry.battery - least) * 60.0 * ONE_WAY;
                    give = lack.min(b.power as i32).min(holds as i32).max(0);
                }
                carry.battery += (f64::from(charge) * ONE_WAY - f64::from(give) / ONE_WAY) / 60.0;
                r.level = (carry.battery / b.capacity * 100.0) as f32;
            }
            r.p[What::BatteryIn as usize] = charge;
            r.p[What::BatteryOut as usize] = give;
            r.p[What::Home as usize] = home;
            // The grid.
            let net = home + charge - solar - give;
            r.p[What::GridIn as usize] = net.max(0);
            r.p[What::GridOut as usize] = (-net).max(0);
        }
    }
}

/// The story's washing machine leaked this many days ago.
pub(crate) const LEAK_DAYS: i64 = 12;
