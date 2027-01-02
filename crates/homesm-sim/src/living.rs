//! The households the simulated devices are in: what each of their meters,
//! machines and sensors shows now, read from the crate `homesm-house`, whose
//! figures add up and whose people live a day.
//!
//! A device belongs to the household its id begins with. What it is there,
//! its role, follows from its type, and for plugs from the home file. All
//! devices are read at the same instant, so that the powers of one moment
//! are those of one house. A machine a person switched otherwise than the
//! household has it stays so for a while, and what it uses then is on the
//! grid's meter with everything else.

use std::sync::Mutex;

use homesm_base::Data;
use homesm_base::time::{HOUR, MINUTE, format_rfc3339};
use homesm_house::{Kind, Now, Params, Plan, Run, Sums, Weather, What};

pub use homesm_house::House;

use crate::ahead::unit;
use crate::home::{DeviceSpec, HouseSpec, Senses};
use crate::plan;
use crate::types::DeviceType;

/// How long a machine shows that it is done, until someone empties it.
const EMPTIED_AFTER: i64 = 40 * MINUTE;
/// How far back a machine's last run is looked for.
const RUNS_BACK: i64 = 12 * HOUR;
/// What the water carries for each litre and degree, in Wh, and how much
/// warmer it leaves the heat pump than it comes back.
const WATER_WH: f64 = 1.163;
const SPREAD_C: f64 = 5.0;
/// The car: what its battery holds in Wh, what it uses for each metre, and
/// what a charge loses on its way in.
const CAR_WH: f64 = 60_000.0;
const CAR_WH_M: f64 = 0.165;
const CAR_CHARGES: f64 = 0.92;
/// The cabin: kept from freezing, warm when they are there, the hours the
/// heating is ahead of them, and how fast it cools down once they left.
const CABIN_COLD: f64 = 8.0;
const CABIN_WARM: f64 = 20.2;
const CABIN_AHEAD: i64 = 5;
const CABIN_COOLS_H: f64 = 11.0;

/// What a device is in its household.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Grid,
    Solar,
    Battery,
    Home,
    HeatPump,
    HeatMeter,
    Water,
    GardenWater,
    HotWater,
    /// A load of nobody's day: off until someone or a rule switches it on.
    Extra,
    Charger,
    Car,
    /// A plug that is always on, and what hangs on it.
    Load(What),
    /// A plug that goes on and off with what hangs on it.
    Switched(What),
    /// A machine with programs that ends by itself.
    Machine(What),
    Coffee,
    Fridge,
    Oven,
    Cooktop,
    Hood,
    Tv,
    /// A sensor outside.
    Outdoor,
    /// The cabin's rooms, warm only when someone is there.
    CabinRoom {
        bedroom: bool,
    },
    /// How clean the grid's electricity is.
    Mix,
}

impl Role {
    /// Every name a role may have in the home file.
    pub fn named(name: &str) -> Option<Role> {
        Some(match name {
            "outdoor" => Role::Outdoor,
            "coffee" => Role::Coffee,
            "garden_water" => Role::GardenWater,
            n => match What::named(n)? {
                w @ (What::Kettle | What::Amplifier) => Role::Switched(w),
                w @ (What::Desk | What::DeskTwo | What::Freezer | What::Fridge | What::Tv) => Role::Load(w),
                _ => return None,
            },
        })
    }

    fn of(ty: DeviceType, kind: Kind, id: &str) -> Option<Role> {
        Some(match ty {
            DeviceType::GridMeter => Role::Grid,
            DeviceType::SolarInverter => Role::Solar,
            DeviceType::HomeBattery => Role::Battery,
            DeviceType::HomeMeter => Role::Home,
            DeviceType::HeatPump => Role::HeatPump,
            DeviceType::HeatMeter => Role::HeatMeter,
            DeviceType::WaterMeter => Role::Water,
            DeviceType::WaterHeater => Role::HotWater,
            DeviceType::Dehumidifier | DeviceType::Plug => Role::Extra,
            DeviceType::EvCharger => Role::Charger,
            DeviceType::Car => Role::Car,
            DeviceType::Washer => Role::Machine(What::Washer),
            DeviceType::Dryer => Role::Machine(What::Dryer),
            DeviceType::Dishwasher => Role::Machine(What::Dishwasher),
            DeviceType::CoffeeMaker => Role::Coffee,
            DeviceType::Fridge => Role::Fridge,
            DeviceType::Oven => Role::Oven,
            DeviceType::Cooktop => Role::Cooktop,
            DeviceType::Hood => Role::Hood,
            DeviceType::Tv => Role::Tv,
            DeviceType::PowerGrid => Role::Mix,
            DeviceType::ClimateSensor | DeviceType::Thermostat | DeviceType::RadiatorValve
                if kind == Kind::Cabin =>
            {
                Role::CabinRoom {
                    bedroom: id.contains("bed") || ty == DeviceType::RadiatorValve,
                }
            }
            _ => return None,
        })
    }

    /// What it uses of the household, and how much when a person switched it
    /// on, in W: none for what is not on the household's meter.
    fn uses(self, limit: f64) -> Option<(What, f64)> {
        Some(match self {
            Role::Charger => (What::Car, 230.0 * limit),
            Role::Load(w) | Role::Switched(w) => (
                w,
                match w {
                    What::Kettle => 1_980.0,
                    What::Amplifier => 18.0,
                    What::Freezer => 72.0,
                    What::Fridge => 58.0,
                    What::Tv => 104.0,
                    _ => 85.0,
                },
            ),
            Role::Machine(w) => (w, 420.0),
            Role::Coffee => (What::Coffee, 1_320.0),
            Role::Oven => (What::Cooking, 2_100.0),
            Role::Cooktop => (What::Cooking, 1_500.0),
            Role::Tv => (What::Tv, 104.0),
            _ => return None,
        })
    }

    /// What it uses while it is on, in W, on top of the household's own
    /// use: the heater's rod, for the model warms the water by the heat
    /// pump, and what nobody's day has.
    pub fn on_top(self) -> Option<f64> {
        match self {
            Role::HotWater => Some(2_000.0),
            Role::Extra => Some(60.0),
            _ => None,
        }
    }

    /// How long it stays on after a person started it, when it ends by itself.
    pub fn ends_after(self) -> Option<i64> {
        match self {
            Role::Machine(_) | Role::Coffee | Role::Oven => Some(self.lasts()),
            Role::Switched(What::Kettle) => Some(3 * MINUTE),
            _ => None,
        }
    }

    /// How long a program lasts that a person starts.
    fn lasts(self) -> i64 {
        match self {
            Role::Machine(What::Washer) => 112 * MINUTE,
            Role::Machine(What::Dryer) => 118 * MINUTE,
            Role::Machine(_) => 136 * MINUTE,
            Role::Coffee => 90_000,
            _ => 50 * MINUTE,
        }
    }

    /// The program it runs, as its maker names it.
    fn program(self) -> &'static str {
        match self {
            Role::Machine(What::Washer) => "Eco 40-60",
            Role::Machine(What::Dryer) => "Cotton",
            Role::Machine(_) => "Eco 50°",
            Role::Coffee => "Cappuccino",
            _ => "Hot air",
        }
    }

    /// What it does after `part` of a run (0 to 1).
    fn phase(self, part: f64) -> &'static str {
        let steps: &[(f64, &str)] = match self {
            Role::Machine(What::Washer) => &[(0.62, "Washing"), (0.84, "Rinsing"), (1.0, "Spinning")],
            Role::Machine(What::Dryer) => &[(0.9, "Drying"), (1.0, "Cooling down")],
            Role::Machine(_) => &[
                (0.12, "Rinsing off"),
                (0.55, "Washing"),
                (0.72, "Rinsing"),
                (1.0, "Drying"),
            ],
            Role::Coffee => &[(0.3, "Grinding"), (1.0, "Brewing")],
            _ => &[(0.22, "Heating up"), (1.0, "Baking")],
        };
        steps
            .iter()
            .find(|(to, _)| part < *to)
            .or(steps.last())
            .map_or("", |s| s.1)
    }
}

/// How often a value is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    /// What a person can change, as soon as it changes; as they left it
    /// while their change stays.
    State,
    /// As it changes, and again every ten minutes.
    Live,
    /// Every five minutes.
    Total,
}

/// What one of a device's values is now. A total counts from where its
/// meter stood.
#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
    pub every: Every,
}

/// A machine as a person left it: on or running, or not, and since when.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Left {
    pub on: bool,
    pub since: i64,
}

/// A household and how its devices belong to it.
pub struct Household {
    pub kind: Kind,
    pub house: House,
    prefix: Option<String>,
    /// The roles the home file gives, by device.
    pub roles: std::collections::BTreeMap<String, Role>,
    /// When the car was plugged in last, and what had been charged until then.
    plugged: Mutex<Option<(i64, f64)>>,
}

/// A household at one instant.
pub struct Sight {
    pub t: i64,
    now: Now,
    sums: Sums,
    plan: Plan,
    weather: Weather,
    runs: Vec<Run>,
    /// Whether the oven is on beside the hob.
    baking: bool,
    /// The cabin's main room, °C.
    room: f64,
    /// Whether the car is at home, and what it took since it came.
    car_home: bool,
    session: f64,
}

/// Every household of the home file.
pub struct Living {
    pub homes: Vec<Household>,
}

impl Living {
    /// The households of the file, made at `made`. Says what is wrong with it.
    pub fn new(spec: &HouseSpec, made: i64) -> Result<Living, String> {
        let mut homes = Vec::new();
        for (name, h) in &spec.homes {
            let kind = Kind::named(name)
                .ok_or_else(|| format!("house: {name} is not family, flat, cabin or studio"))?;
            let roles = h
                .roles
                .iter()
                .map(|(id, r)| {
                    Role::named(r)
                        .map(|role| (id.clone(), role))
                        .ok_or_else(|| format!("house: {name}: {r} is no role a device can have"))
                })
                .collect::<Result<_, _>>()?;
            homes.push(Household {
                kind,
                prefix: h.prefix.clone(),
                roles,
                house: House::new(Params::of(kind, made)),
                plugged: Mutex::new(None),
            });
        }
        // The one without a prefix has what no other has.
        homes.sort_by_key(|h| h.prefix.is_none());
        Ok(Living { homes })
    }

    /// The household a device is in, by its id.
    pub fn home_of(&self, id: &str) -> Option<usize> {
        self.homes
            .iter()
            .position(|h| h.prefix.as_ref().is_none_or(|p| id.starts_with(p.as_str())))
    }

    pub fn role(&self, spec: &DeviceSpec) -> Option<Role> {
        let h = self.homes.get(self.home_of(&spec.id)?)?;
        h.roles
            .get(&spec.id)
            .copied()
            .or_else(|| Role::of(spec.ty, h.kind, &spec.id))
    }

    /// The household whose day a carrier follows.
    pub fn of_carrier(&self, c: plan::Carrier) -> Option<&House> {
        self.homes.iter().find(|h| h.kind == c.of()).map(|h| &h.house)
    }
}

fn number(n: f64) -> Data {
    Data::Number(n)
}

fn text(s: &str) -> Data {
    Data::Text(s.into())
}

fn feed(capability: &'static str, value: &'static str, data: Data, every: Every) -> Feed {
    Feed {
        capability,
        value,
        data,
        every,
    }
}

impl Household {
    /// What the household is like at `t`.
    pub fn sight(&self, t: i64) -> Sight {
        let house = &self.house;
        let plan = house.plan(t);
        let now = house.at(t);
        // The oven begins before the hob does: is anything cooking then?
        let baking = plan.dinner.is_some_and(|d| {
            (d - 52 * MINUTE..d - 2 * MINUTE).contains(&t)
                && house.at(d - 45 * MINUTE).get(What::Cooking) > 50.0
        });
        let car = plan::drives(&plan);
        let car_home = !car.iter().any(|(a, b, _)| (*a..*b).contains(&t));
        let sums = house.sums(t);
        let session = if self.kind == Kind::Family && car_home {
            sums.get(What::Car) - self.charged_before(&plan, t)
        } else {
            0.0
        };
        Sight {
            t,
            now,
            sums,
            weather: house.weather(t),
            runs: house.runs(t - RUNS_BACK, t + 1),
            baking,
            room: if self.kind == Kind::Cabin {
                self.cabin(t)
            } else {
                0.0
            },
            car_home,
            session,
            plan,
        }
    }

    /// What the car had taken when it was plugged in last, before `t`.
    fn charged_before(&self, today: &Plan, t: i64) -> f64 {
        let back = |p: &Plan| {
            plan::drives(p)
                .iter()
                .map(|d| d.1)
                .filter(|b| *b <= t && *b < p.end)
                .max()
        };
        let since = back(today)
            .or_else(|| {
                (1..30).find_map(|k| back(&self.house.planned(today.start + 12 * HOUR - k * 24 * HOUR)))
            })
            .unwrap_or(today.start);
        let mut kept = self
            .plugged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match *kept {
            Some((at, wh)) if at == since => wh,
            _ => {
                let wh = self.house.total(What::Car, since);
                *kept = Some((since, wh));
                wh
            }
        }
    }

    /// How warm the cabin's main room is: heated from hours before they
    /// come, and cold again a day after they left.
    fn cabin(&self, t: i64) -> f64 {
        let here = |t: i64| plan::someone(&self.house, Senses::Home, t);
        if here(t) {
            return CABIN_WARM + 0.4 * unit(3, 1, t.div_euclid(20 * MINUTE));
        }
        let cold = CABIN_COLD
            + 0.05 * self.house.weather(t).outdoor.clamp(-10.0, 25.0)
            + 0.3 * unit(3, 2, t.div_euclid(HOUR));
        // In summer nobody heats, and nothing is below what is outside.
        let cold = cold.max(self.house.at(t).outdoor - 1.5);
        let step = 20 * MINUTE;
        let coming = (1..=CABIN_AHEAD * 3).find(|k| here(t + k * step));
        let warmed = coming.map_or(0.0, |k| 1.0 - k as f64 / (CABIN_AHEAD * 3) as f64);
        let left = (1..=48).find(|k| here(t - k * HOUR));
        let still = left.map_or(0.0, |k| (-(k as f64) / CABIN_COOLS_H).exp());
        cold + (CABIN_WARM - cold).max(0.0) * warmed.max(still)
    }

    /// What a device shows, and by how many W it differs from the household
    /// because a person left it so (`left`). `swing` is what all of them
    /// differ by, on the grid's meter; `limit` a charger's amperes, and
    /// `charger` what the charger gives the car now.
    pub fn feeds(
        &self,
        s: &Sight,
        role: Role,
        left: Option<Left>,
        limit: f64,
        swing: f64,
        charger: Option<f64>,
    ) -> (Vec<Feed>, f64) {
        use Every::{Live, State, Total};
        let model = |w: What| s.now.get(w);
        let total = |w: What| number(s.sums.get(w));
        // What it uses: the household's, or what a person made of it.
        let (watts, mut more) = match role.uses(limit) {
            Some((what, on)) => {
                let m = if role == Role::Oven && !s.baking || role == Role::Cooktop && self.only_oven(s) {
                    0.0
                } else {
                    model(what)
                };
                let w = match left {
                    Some(l) if l.on => {
                        if m > 5.0 {
                            m
                        } else {
                            on
                        }
                    }
                    Some(_) => 0.0,
                    None => m,
                };
                (w, w - m)
            }
            None => (0.0, 0.0),
        };
        let power = |w: f64| feed("power_measurement", "power", number(w), Live);
        let took = |w: What| feed("energy_meter", "imported", total(w), Total);
        let out = match role {
            Role::Grid => {
                // The small things of a house are never quite still.
                let ripple = (unit(11, 4, s.t.div_euclid(10_000)) - 0.5) * 26.0;
                vec![
                    power(s.now.grid() + swing + ripple),
                    took(What::GridIn),
                    feed("energy_meter", "exported", total(What::GridOut), Total),
                ]
            }
            Role::Home => {
                let ripple = unit(12, 4, s.t.div_euclid(10_000)) * 6.0;
                vec![power(model(What::Home) + swing + ripple), took(What::Home)]
            }
            Role::Solar => vec![
                power(-model(What::Solar)),
                feed("energy_meter", "exported", total(What::Solar), Total),
            ],
            Role::Battery => {
                let level = s.now.level.unwrap_or(10.0);
                let w = s.now.battery();
                let reserve = self.house.params().battery.map_or(10.0, |b| b.reserve);
                let state = match w {
                    w if w > 0.0 => "charging",
                    w if w < 0.0 => "discharging",
                    _ if level >= 99.0 => "full",
                    _ if level <= reserve + 0.5 => "empty",
                    _ => "idle",
                };
                vec![
                    power(w),
                    feed("energy_storage", "level", number(level), Live),
                    feed("energy_storage", "state", text(state), Live),
                    feed("energy_storage", "reserve", number(reserve), Live),
                    took(What::BatteryIn),
                    feed("energy_meter", "exported", total(What::BatteryOut), Total),
                ]
            }
            Role::HeatPump => {
                // For the rooms: the hot water is no heating.
                let on = model(What::HeatRooms) > 0.0;
                let room = if self.house.heats(s.t) {
                    21.3 + 0.5 * day_curve(s, 17.0)
                } else {
                    self.house.unheated(s.t)
                };
                vec![
                    power(model(What::HeatPump)),
                    took(What::HeatPump),
                    feed("heat_meter", "power", number(model(What::Heat)), Live),
                    feed("heat_meter", "energy", total(What::Heat), Total),
                    feed(
                        "thermostat",
                        "action",
                        text(if on { "heating" } else { "idle" }),
                        Live,
                    ),
                    feed("temperature_measurement", "temperature", number(room), Live),
                ]
            }
            Role::HeatMeter => {
                let heat = model(What::Heat);
                // Warmer water the colder it is outside.
                let supply = if heat > 0.0 {
                    (37.0 - 0.35 * s.now.outdoor).clamp(30.0, 46.0)
                } else {
                    27.5
                };
                let back = if heat > 0.0 { supply - SPREAD_C } else { 27.0 };
                let litres = s.sums.get(What::Heat) / (WATER_WH * SPREAD_C);
                vec![
                    feed("heat_meter", "power", number(heat), Live),
                    feed("heat_meter", "energy", total(What::Heat), Total),
                    feed("heat_meter", "volume", number(litres), Total),
                    feed(
                        "heat_meter",
                        "flow",
                        number(heat / (WATER_WH * SPREAD_C * 60.0)),
                        Live,
                    ),
                    feed("heat_meter", "supply_temperature", number(supply), Live),
                    feed("heat_meter", "return_temperature", number(back), Live),
                ]
            }
            Role::Water => vec![
                feed("water_meter", "volume", total(What::Water), Total),
                feed("water_meter", "flow", number(model(What::Water)), Live),
            ],
            Role::GardenWater => {
                let open = model(What::GardenWater) > 0.0;
                vec![
                    feed(
                        "valve",
                        "state",
                        text(if open { "open" } else { "closed" }),
                        State,
                    ),
                    feed("valve", "level", number(if open { 100.0 } else { 0.0 }), State),
                ]
            }
            Role::HotWater => {
                // Boiled up before the day begins, and used until the next.
                let h = (s.t - s.plan.start) as f64 / HOUR as f64;
                let since = if h >= 5.0 { h - 5.0 } else { h + 19.0 };
                let warm = if (3.8..5.0).contains(&h) {
                    46.5 + (h - 3.8) / 1.2 * 8.0
                } else {
                    54.5 - 8.0 * (since / 24.0).powf(0.8)
                };
                vec![feed("temperature_measurement", "temperature", number(warm), Live)]
            }
            Role::Extra => Vec::new(),
            Role::Charger => {
                let state = match (s.car_home, watts > 0.0) {
                    (false, _) => "available",
                    (_, true) => "charging",
                    _ if s.now.car_level >= 79.0 => "suspended_by_car",
                    _ => "suspended_by_charger",
                };
                vec![
                    feed("ev_charger", "state", text(state), State),
                    feed("ev_charger", "plugged", Data::Bool(s.car_home), Live),
                    feed(
                        "ev_charger",
                        "power",
                        number(if s.car_home { watts } else { 0.0 }),
                        Live,
                    ),
                    feed("ev_charger", "session_energy", number(s.session), Total),
                    feed("ev_charger", "energy", total(What::Car), Total),
                ]
            }
            Role::Car => {
                let given = charger.unwrap_or(model(What::Car));
                let w = match (s.car_home, left) {
                    (false, _) => 0.0,
                    (_, Some(l)) if l.on => 230.0 * limit,
                    (_, Some(_)) => 0.0,
                    (_, None) => given,
                };
                if s.car_home {
                    more = w - given;
                }
                let level = s.now.car_level;
                let charging = match (s.car_home, w > 0.0) {
                    (false, _) => "disconnected",
                    (_, true) => "charging",
                    _ if level >= 79.0 => "complete",
                    _ => "plugged",
                };
                // What it took since the first day, less what is in it now.
                let driven = (s.sums.get(What::Car) * CAR_CHARGES - level / 100.0 * CAR_WH) / CAR_WH_M;
                vec![
                    feed("vehicle", "charging", text(charging), State),
                    feed("vehicle", "charge_power", number(w), State),
                    feed("vehicle", "charge_level", number(level), Live),
                    feed(
                        "vehicle",
                        "range",
                        number(level / 100.0 * CAR_WH / CAR_WH_M),
                        Live,
                    ),
                    feed("vehicle", "odometer", number(driven.max(0.0)), Total),
                    feed(
                        "vehicle",
                        "inside_temperature",
                        number(if s.car_home {
                            (s.now.outdoor * 0.4 + 9.0).max(6.0)
                        } else {
                            20.5
                        }),
                        Live,
                    ),
                ]
            }
            Role::Load(w) => vec![
                feed("onoff", "on", Data::Bool(true), State),
                power(watts),
                took(w),
            ],
            Role::Switched(w) => vec![
                feed("onoff", "on", Data::Bool(watts > 5.0), State),
                power(if watts > 0.0 { watts } else { 0.3 }),
                took(w),
            ],
            Role::Fridge => vec![
                feed(
                    "temperature_measurement",
                    "temperature",
                    number(4.2 + 0.9 * unit(13, 1, s.t.div_euclid(20 * MINUTE)) - 0.4),
                    Live,
                ),
                power(model(What::Fridge)),
                took(What::Fridge),
            ],
            Role::Machine(w) => {
                let run = s.runs.iter().filter(|r| r.what == w).max_by_key(|r| r.start);
                let mut out = program(s.t, role, run.map(|r| (r.start, r.end)), left);
                out.extend([power(watts), took(w)]);
                out
            }
            Role::Coffee => {
                // The model's hot plate stays on a while; the cup is ready before.
                let minute = s.t - s.t.rem_euclid(MINUTE);
                let run = (model(What::Coffee) > 500.0).then_some((minute, minute + 90_000));
                let mut out = program(s.t, role, run, left);
                out.extend([power(watts), took(What::Coffee)]);
                out
            }
            Role::Oven => {
                let run = s
                    .plan
                    .dinner
                    .filter(|_| s.baking)
                    .map(|d| (d - 52 * MINUTE, d - 2 * MINUTE));
                let mut out = program(s.t, role, run, left);
                let hot = run.is_some() || left.is_some_and(|l| l.on);
                out.push(feed(
                    "temperature_measurement",
                    "temperature",
                    number(match run {
                        Some((a, _)) => (22.0 + (s.t - a) as f64 / MINUTE as f64 * 16.0).min(180.0),
                        None if hot => 180.0,
                        None => 21.0 + unit(14, 1, s.t.div_euclid(30 * MINUTE)),
                    }),
                    Live,
                ));
                out
            }
            Role::Cooktop => vec![
                feed("onoff", "on", Data::Bool(watts > 50.0), State),
                power(watts),
                took(What::Cooking),
            ],
            Role::Hood => vec![feed(
                "onoff",
                "on",
                Data::Bool(model(What::Cooking) > 50.0 && !self.only_oven(s)),
                State,
            )],
            Role::Tv => {
                let on = watts > 50.0;
                vec![
                    feed("onoff", "on", Data::Bool(on), State),
                    feed(
                        "media_playback",
                        "state",
                        text(if on { "playing" } else { "off" }),
                        State,
                    ),
                    power(if on { watts } else { 0.4 }),
                    took(What::Tv),
                ]
            }
            Role::Outdoor => vec![
                feed(
                    "temperature_measurement",
                    "temperature",
                    number(s.now.outdoor),
                    Live,
                ),
                feed(
                    "humidity_measurement",
                    "humidity",
                    number(s.weather.humidity),
                    Live,
                ),
            ],
            Role::CabinRoom { bedroom } => {
                let warm = if bedroom { s.room - 1.1 } else { s.room };
                let heats = model(What::Heaters) > 100.0;
                vec![
                    feed("temperature_measurement", "temperature", number(warm), Live),
                    feed(
                        "humidity_measurement",
                        "humidity",
                        number(
                            (74.0 - 1.6 * (warm - 6.0)).clamp(38.0, 80.0)
                                + 3.0 * unit(15, 1, s.t.div_euclid(HOUR)),
                        ),
                        Live,
                    ),
                    feed(
                        "thermostat",
                        "action",
                        text(if heats { "heating" } else { "idle" }),
                        Live,
                    ),
                ]
            }
            Role::Mix => {
                let mix = self.house.grid_mix(s.t);
                vec![
                    feed("grid_mix", "renewable", number(mix.renewable), Live),
                    feed("grid_mix", "fossil_free", number(mix.fossil_free), Live),
                    feed("carbon_intensity", "intensity", number(mix.intensity), Live),
                ]
            }
        };
        (out, more)
    }

    /// Whether what cooks now is the oven alone.
    fn only_oven(&self, s: &Sight) -> bool {
        s.baking
            && s.plan
                .dinner
                .is_some_and(|d| !(d - 34 * MINUTE..d - 4 * MINUTE).contains(&s.t))
    }
}

/// From -1 to 1 over the day, highest at `peak`.
fn day_curve(s: &Sight, peak: f64) -> f64 {
    let h = (s.t - s.plan.start) as f64 / HOUR as f64;
    ((h - peak) / 24.0 * std::f64::consts::TAU).cos()
}

/// What a machine with programs shows: the household's last run, from and
/// to, or the program a person started or stopped.
fn program(t: i64, role: Role, run: Option<(i64, i64)>, left: Option<Left>) -> Vec<Feed> {
    let run = match left {
        Some(l) if l.on => Some((l.since, l.since + role.lasts())),
        Some(_) => None,
        None => run,
    };
    let (state, on) = match run {
        Some((a, b)) if (a..b).contains(&t) => ("running", Some((a, b))),
        Some((_, b)) if t < b + EMPTIED_AFTER => ("finished", None),
        _ => ("idle", None),
    };
    let part = on.map(|(a, b)| (t - a) as f64 / (b - a).max(1) as f64);
    let or_none = |d: Option<Data>| d.unwrap_or(Data::Null);
    let of = |value: &'static str, data: Data, every: Every| feed("operational_state", value, data, every);
    let mut out = vec![
        of("state", text(state), Every::State),
        of("phase", or_none(part.map(|p| text(role.phase(p)))), Every::Live),
        of(
            "progress",
            or_none(part.map(|p| number((p * 100.0).floor()))),
            Every::Live,
        ),
        of(
            "ends_at",
            or_none(on.map(|(_, b)| Data::Text(format_rfc3339(b)))),
            Every::Live,
        ),
    ];
    // The one it has chosen, also at rest; a person's stays while theirs runs.
    out.push(of("program", text(role.program()), Every::State));
    out
}
