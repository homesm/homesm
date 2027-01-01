//! The times a story's past names, on a household's days: `wake+0:10~5` is
//! ten minutes after they get up, up to five minutes sooner or later, the
//! same few minutes for the same thing on the same day whenever it is asked.
//! The day itself is the household's ([`homesm_house::plan`]).

use homesm_base::sun::{SunDay, sun_day};
use homesm_base::time::{HOUR, MINUTE, civil_from_days};
use homesm_base::tz::TimeZone;
use homesm_house::{Ends, House, Kind, Lamp, Lit, Place, Plan, What, Who};

use super::super::days::Kind as DayKind;
use super::format::When;

/// The rain in mm an hour from which an hour is wet, as the simulated
/// weather has it.
const DRY: f64 = 0.05;
/// How often it is looked whether the house has something to spare, and how
/// long a load stays on and off at least.
const SPARE_EVERY: i64 = 2 * MINUTE;
const SPARE_ON: i64 = 20 * MINUTE;
const SPARE_OFF: i64 = 10 * MINUTE;
/// The battery's level in % below which what fills it is not to spare.
const LOW: f64 = 30.0;

/// A number from 0 to 1 that is the same for the same thing on the same day.
pub fn chance(what: u64, day: i64, n: usize) -> f64 {
    let mut x = what
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((day as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add((n as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
    for m in [0xFF51_AFD7_ED55_8CCD, 0xC4CE_B9FE_1A85_EC53_u64] {
        x ^= x >> 33;
        x = x.wrapping_mul(m);
    }
    x ^= x >> 33;
    (x >> 11) as f64 / (1_u64 << 53) as f64
}

/// A thing's own number, from its name.
pub fn number_of(name: &str) -> u64 {
    name.bytes().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// A span of time, and whose it is where that is known.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Span {
    pub from: i64,
    pub to: i64,
    pub who: Option<Who>,
    /// Who ends it, where that is another.
    pub ends: Option<Who>,
}

impl Span {
    fn of((from, to): (i64, i64)) -> Span {
        Span {
            from,
            to,
            ..Span::default()
        }
    }
}

/// One day of a home as its past goes by it.
pub struct Day {
    pub plan: Plan,
    pub kind: DayKind,
    /// The first and the last of the day's light; none when the sun does not
    /// say.
    sunrise: i64,
    sunset: i64,
    /// Who lives here is out: the household's own list, whoever's home it is.
    outs: Vec<Span>,
    /// Someone comes or goes: once for those who go together.
    leaves: Vec<Span>,
    arrives: Vec<Span>,
}

/// What a home's past needs of the household: its house, and the family's
/// plan where only that tells who is in it (the studio).
pub struct Household<'a> {
    pub house: &'a House,
    pub family: &'a House,
}

/// A lamp of the evening, and who switches it.
fn lit(l: &Lit) -> Span {
    Span {
        from: l.from,
        to: l.to,
        who: Some(l.who),
        ends: match l.ends {
            Ends::Hand(who) => Some(who),
            Ends::Film | Ends::Night => None,
        },
    }
}

impl Household<'_> {
    /// The rain of the hour `t` is in, in mm, as the weather's own hours say.
    fn rain(&self, t: i64) -> f64 {
        let hour = t - t.rem_euclid(HOUR);
        let quarter = |q: i64| self.house.weather(hour + q * HOUR / 4 + HOUR / 8).rain;
        (0..4).map(quarter).sum::<f64>() / 4.0
    }

    pub fn zone(&self) -> &TimeZone {
        &self.house.params().zone
    }

    pub fn kind(&self) -> Kind {
        self.house.params().kind
    }

    /// Who lives here, or uses it.
    fn people(&self) -> &'static [Who] {
        match self.kind() {
            Kind::Family | Kind::Cabin => &Who::FAMILY,
            Kind::Flat => &[Who::Vera],
            Kind::Studio => &[Who::Eva],
        }
    }

    /// When `who` is here on the day of `plan`.
    fn here(&self, who: Who, plan: &Plan) -> Vec<(i64, i64)> {
        let there = |place: Place| -> Vec<(i64, i64)> {
            let f = self.family.plan(plan.start + 12 * HOUR);
            f.out
                .iter()
                .filter(|o| o.who == who && o.place == place)
                .map(|o| (o.from.max(plan.start), o.to.min(plan.end)))
                .collect()
        };
        match self.kind() {
            Kind::Studio => there(Place::Studio),
            Kind::Family | Kind::Flat | Kind::Cabin => {
                let mut t = plan.start;
                let mut out = Vec::new();
                for o in plan.out.iter().filter(|o| o.who == who) {
                    if o.from > t {
                        out.push((t, o.from));
                    }
                    t = t.max(o.to);
                }
                if t < plan.end {
                    out.push((t, plan.end));
                }
                out
            }
        }
    }

    /// Whether `who` is in this home at `t`, or on a visit.
    pub fn is_here(&self, who: Who, day: &Day, t: i64) -> bool {
        if self.people().contains(&who) {
            return !day
                .outs
                .iter()
                .any(|o| o.who == Some(who) && (o.from..o.to).contains(&t));
        }
        day.plan
            .visits
            .iter()
            .any(|o| o.who == who && (o.from..o.to).contains(&t))
    }

    /// Every moment `who` comes or goes on a day.
    pub fn passes(&self, who: Who, day: &Day) -> Vec<i64> {
        let mut out: Vec<i64> = day
            .outs
            .iter()
            .filter(|o| o.who == Some(who))
            .flat_map(|o| [o.from, o.to])
            .filter(|t| (day.plan.start..day.plan.end).contains(t))
            .collect();
        out.sort_unstable();
        out
    }

    pub fn day(&self, number: i64, kind: DayKind) -> Day {
        let plan = self.house.plan(self.zone().at_day_time(number, 12 * 3600));
        // The same sun as the simulated devices': its upper edge on the horizon.
        let p = self.house.params();
        let (sunrise, sunset) = match sun_day(plan.day, p.latitude, p.longitude, 0.833) {
            SunDay::RisesAndSets { rise, set, .. } => (rise, set),
            _ => (plan.start + 8 * HOUR, plan.start + 16 * HOUR),
        };
        let (mut outs, mut leaves, mut arrives) = (Vec::new(), Vec::new(), Vec::new());
        for who in self.people() {
            let mut t = plan.start;
            for (a, b) in self.here(*who, &plan).into_iter().chain([(plan.end, plan.end)]) {
                if a > t {
                    let who = Some(*who);
                    outs.push(Span {
                        who,
                        ..Span::of((t, a))
                    });
                    if t > plan.start {
                        leaves.push(Span {
                            who,
                            ..Span::of((t, t))
                        });
                    }
                    if a < plan.end {
                        arrives.push(Span {
                            who,
                            ..Span::of((a, a))
                        });
                    }
                }
                t = b;
            }
        }
        for o in &plan.visits {
            let who = Some(o.who);
            leaves.push(Span {
                who,
                ..Span::of((o.to, o.to))
            });
            arrives.push(Span {
                who,
                ..Span::of((o.from, o.from))
            });
        }
        for list in [&mut leaves, &mut arrives] {
            list.sort_by_key(|s| s.from);
            list.dedup_by(|b, a| b.from - a.from < 2 * MINUTE);
        }
        Day {
            plan,
            kind,
            sunrise,
            sunset,
            outs,
            leaves,
            arrives,
        }
    }

    /// The spans of something that happens several times a day.
    fn each(&self, what: &str, w: &When, day: &Day) -> Option<Vec<Span>> {
        let p = &day.plan;
        let runs = |w: What| {
            self.house
                .runs(p.start, p.end)
                .into_iter()
                .filter(|r| r.what == w && r.start >= p.start)
                .map(|r| Span::of((r.start, r.end)))
                .collect()
        };
        Some(match what {
            "leaves" => day.leaves.clone(),
            "arrives" => day.arrives.clone(),
            "passes" => {
                let mut all = [day.leaves.clone(), day.arrives.clone()].concat();
                all.sort_by_key(|s| s.from);
                all
            }
            "car_away" => p.car_away().into_iter().map(Span::of).collect(),
            "car_goes" => p.car_away().into_iter().map(|c| Span::of((c.0, c.0))).collect(),
            "car_comes" => p
                .car_away()
                .into_iter()
                .filter(|c| c.1 < p.end)
                .map(|c| Span::of((c.1, c.1)))
                .collect(),
            "empty" => p.empty.iter().copied().map(Span::of).collect(),
            // Tom cleans while nobody who lives here is at home, and then
            // the house is empty again.
            "cleans" | "cleaned" => p
                .visits
                .iter()
                .filter(|o| o.who == Who::Tom && p.empty_at(o.from))
                .map(|o| {
                    let back = p.empty.iter().find(|e| e.1 > o.to).map_or(o.to, |e| e.1);
                    match what {
                        "cleans" => Span::of((o.from, o.to)),
                        _ => Span::of((o.to, back)),
                    }
                })
                .collect(),
            "visits" => p
                .visits
                .iter()
                .map(|o| Span {
                    who: Some(o.who),
                    ..Span::of((o.from, o.to))
                })
                .collect(),
            "asleep" => {
                let mut out = Vec::new();
                if !p.away {
                    out.extend(p.wake.map(|w| Span::of((p.up_till.unwrap_or(p.start), w))));
                    let night = p.good_night.filter(|g| *g < p.end);
                    out.extend(night.map(|g| Span::of((g, p.end))));
                }
                out
            }
            "charging" => self
                .house
                .sessions(p.start, p.end)
                .into_iter()
                .filter(|s| s.start >= p.start)
                .map(|s| Span::of((s.start, s.end)))
                .collect(),
            "spare" => self.spare(w.watts?, day),
            _ => match what.strip_suffix("_lit").and_then(Lamp::named) {
                Some(lamp) => p
                    .lit(lamp)
                    .filter(|l| w.until.is_none_or(|u| u.is(l.ends)))
                    .map(lit)
                    .collect(),
                None => runs(What::named(what)?),
            },
        })
    }

    /// When the sun leaves the house so many W to spare: what it gives to
    /// the grid, and to a battery that is not low. As the surplus manager
    /// has it: at least [`SPARE_ON`] on, at least [`SPARE_OFF`] off.
    fn spare(&self, watts: f64, day: &Day) -> Vec<Span> {
        let mut out: Vec<Span> = Vec::new();
        for t in (day.sunrise..day.sunset).step_by(SPARE_EVERY as usize) {
            let now = self.house.at(t);
            let fills = now.level.is_some_and(|l| l >= LOW);
            let battery = if fills { now.get(What::BatteryIn) } else { 0.0 };
            let there = now.get(What::GridOut) + battery >= watts;
            match out.last_mut() {
                Some(s) if there && t - s.to < SPARE_OFF => s.to = t + SPARE_EVERY,
                Some(s) if t < s.from + SPARE_ON => s.to = s.to.max(t + SPARE_EVERY),
                _ if there => out.push(Span::of((t, t + SPARE_EVERY))),
                _ => {}
            }
        }
        out
    }

    /// A time of the day plan: `wake+0:10~5`, `21:30`, or, `since` given,
    /// `+0:25` after it. None when the day has no such moment.
    fn time(&self, text: &str, day: &Day, since: Option<i64>, luck: f64) -> Result<Option<i64>, String> {
        let bad = || format!("{text:?} is no time of a day plan");
        let (text, spread) = match text.split_once('~') {
            Some((t, m)) => (t, m.parse::<f64>().map_err(|_| bad())?),
            None => (text, 0.0),
        };
        let at = text.find(['+', '-']).unwrap_or(text.len());
        let (name, moved) = text.split_at(at);
        let p = &day.plan;
        let base = match name {
            "" => since.ok_or_else(bad).map(Some)?,
            // The night begins when they go to bed, on New Year's too.
            "start" => Some(p.up_till.unwrap_or(p.start)),
            "end" => Some(p.end),
            "wake" => p.wake,
            "breakfast" => p.breakfast,
            "leave" => p.leave,
            "noon" => p.noon,
            "home" => p.home,
            "dinner" => p.dinner,
            "story" => p.story,
            "tv" => p.tv.map(|x| x.0),
            "tv_end" => p.tv.map(|x| x.1),
            "film" => p.tv.filter(|_| p.film).map(|x| x.0),
            "film_end" => p.tv.filter(|_| p.film).map(|x| x.1),
            "good_night" => p.good_night,
            "mia_sleeps" => p.sleeps_from(Who::Mia),
            "leo_sleeps" => p.sleeps_from(Who::Leo),
            "mia_up" => p.up_from(Who::Mia),
            "leo_up" => p.up_from(Who::Leo),
            "sunrise" => Some(day.sunrise),
            "sunset" => Some(day.sunset),
            clock => {
                let s = seconds(clock).filter(|s| *s <= 86_400).ok_or_else(bad)?;
                Some(self.zone().at_day_time(p.day, s as u32))
            }
        };
        let moved = match moved.strip_prefix('-') {
            Some(m) => -seconds(m).ok_or_else(bad)?,
            None if moved.is_empty() => 0,
            None => seconds(&moved[1..]).ok_or_else(bad)?,
        };
        let spread = ((luck * 2.0 - 1.0) * spread * 60.0) as i64;
        Ok(base.map(|b| b + (moved + spread) * 1000))
    }

    /// The spans of `w` on a day, within it, in order; `what` is the number
    /// of the thing it is said of.
    pub fn spans(&self, w: &When, day: &Day, what: u64) -> Result<Vec<Span>, String> {
        if !on(w.on.as_deref(), day)? || !in_months(w.months.as_deref(), day.plan.day)? {
            return Ok(Vec::new());
        }
        let bases: Vec<Span> = match &w.each {
            Some(e) => self
                .each(e, w, day)
                .ok_or_else(|| format!("{e:?} is nothing that happens in a household"))?,
            None => vec![Span::of((day.plan.start, day.plan.start))],
        };
        let mut out: Vec<Span> = Vec::new();
        for (n, b) in bases.into_iter().enumerate() {
            let luck = |k: usize| chance(what, day.plan.day, n * 8 + k);
            if w.chance.is_some_and(|c| luck(0) >= c) {
                continue;
            }
            let each = w.each.is_some().then_some(b.from);
            let from = match &w.from {
                Some(f) => self.time(f, day, each, luck(1))?,
                None if w.each.is_some() => Some(b.from),
                None => return Err("a span needs its from".into()),
            };
            let Some(from) = from else { continue };
            let to = match &w.to {
                Some(t) => self.time(t, day, Some(from), luck(2))?,
                None if w.each.is_some() => Some(b.to),
                None => return Err("a span needs its to".into()),
            };
            let Some(to) = to else { continue };
            // Within the day, but for what a moment's thing takes past
            // midnight, and an evening that goes on after it.
            let mut s = Span {
                from: from.max(day.plan.start),
                to: if w.each.is_some() {
                    to
                } else {
                    to.min(day.plan.good_night.map_or(day.plan.end, |g| g.max(day.plan.end)))
                },
                ..b
            };
            // What needs someone at home ends when the last of them goes: a
            // door is shut before that.
            if w.home == Some(true)
                && w.every.is_none()
                && let Some(empties) = day.plan.empties_after(s.from)
            {
                let before = w.shut.map_or(0.0, |m| m * (1.0 + luck(3)));
                s.to = s.to.min(empties - (before * 60_000.0) as i64);
            }
            let away = day.plan.away || day.plan.empty_at(s.from);
            let wet = w.dry && self.rain(s.from) >= DRY;
            if s.to <= s.from || wet || w.home.is_some_and(|h| h == away) {
                continue;
            }
            let dark = |s: Span| {
                let (a, b) = (day.sunrise + 20 * MINUTE, day.sunset - 20 * MINUTE);
                [(s.from, s.to.min(a)), (s.from.max(b), s.to)]
                    .into_iter()
                    .filter(|(x, y)| y - x >= MINUTE)
                    .map(|(from, to)| Span { from, to, ..s })
                    .collect::<Vec<_>>()
            };
            let parts = if w.dark { dark(s) } else { vec![s] };
            match w.every {
                None => out.extend(parts),
                Some(every) => {
                    let (every, lasts) = (every.max(1.0), w.lasts.unwrap_or(1.0).max(0.1));
                    for p in parts {
                        let mut t = p.from;
                        let mut k = 0;
                        while t < p.to && k < 500 {
                            let r = |j: usize| chance(what ^ 0x51, day.plan.day, (n * 700 + k) * 4 + j);
                            let end = t + (lasts * (0.5 + r(0)) * 60_000.0) as i64;
                            // Nobody is seen where nobody is.
                            let there = w.home != Some(true) || !day.plan.empty_at(t);
                            let gone = day.plan.empties_after(t).filter(|_| w.home == Some(true));
                            if there {
                                out.push(Span {
                                    from: t,
                                    to: end.min(p.to).min(gone.unwrap_or(i64::MAX)),
                                    ..p
                                });
                            }
                            t = end + (every * (0.3 + 1.4 * r(1)) * 60_000.0) as i64;
                            k += 1;
                        }
                    }
                }
            }
        }
        out.sort_by_key(|s| s.from);
        Ok(out)
    }
}

/// `H:MM`, `HH:MM` or either with seconds, in seconds.
pub fn seconds(s: &str) -> Option<i64> {
    let mut n = [0_i64; 3];
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        n[i] = p.parse().ok().filter(|x| (0..60).contains(x) || i == 0)?;
    }
    Some(n[0] * 3600 + n[1] * 60 + n[2])
}

/// Whether a day is one of `on`.
fn on(on: Option<&str>, day: &Day) -> Result<bool, String> {
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let Some(on) = on else { return Ok(true) };
    Ok(match on {
        "school" => day.kind.school,
        "no_school" => !day.kind.school,
        "work" => day.kind.work,
        "free" => !day.kind.work,
        "film" => day.plan.film,
        "no_film" => !day.plan.film,
        list => {
            let mut hit = false;
            for d in list.split(',') {
                let n = DAYS
                    .iter()
                    .position(|x| *x == d.trim())
                    .ok_or_else(|| format!("{on:?} is no kind of day"))?;
                hit |= n == day.plan.weekday as usize;
            }
            hit
        }
    })
}

/// Whether a day is in the months `11..03`.
fn in_months(months: Option<&str>, day: i64) -> Result<bool, String> {
    let Some(text) = months else { return Ok(true) };
    let bad = || format!("{text:?} are no months: they are written 11..03");
    let (a, b) = text.split_once("..").ok_or_else(bad)?;
    let month = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|m| (1..=12).contains(m))
            .ok_or_else(bad)
    };
    let (a, b) = (month(a)?, month(b)?);
    let (_, m, _) = civil_from_days(day);
    Ok(if a <= b {
        (a..=b).contains(&m)
    } else {
        m >= a || m <= b
    })
}
