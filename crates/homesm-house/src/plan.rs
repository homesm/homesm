//! What the people of the house do on a day: when they get up, leave, come
//! home, eat and go to bed, a few minutes different every day. The loads,
//! the doors and lamps of a demo's past, and where the people are all read
//! the same plan.

use homesm_base::time::{MINUTE, civil_from_days, days_from_civil, weekday};

use crate::lights::{Lamp, Lit, lights};
use crate::weather::unit;
use crate::{Kind, Params};

/// Which days are days off, and which have no school.
#[derive(Debug, Clone, PartialEq)]
pub enum Days {
    /// Saturdays and Sundays alone.
    Weekends,
    /// England's bank holidays with their substitute days, and the school
    /// holidays of the demo's story ([`NO_SCHOOL`]).
    England,
    /// The days of the caller, as local day numbers (days since 1970), each
    /// list sorted: the public holidays, and the days without school that
    /// are neither these nor weekends.
    Listed { off: Vec<i64>, no_school: Vec<i64> },
}

/// The days without school, from and to, both included, the same every year:
/// about when England's schools close. demo/story.json has the same.
pub const NO_SCHOOL: [((u32, u32), (u32, u32)); 7] = [
    ((1, 1), (1, 4)),
    ((2, 14), (2, 21)),
    ((3, 28), (4, 11)),
    ((5, 25), (5, 31)),
    ((7, 22), (9, 1)),
    ((10, 25), (10, 31)),
    ((12, 20), (12, 31)),
];

/// Easter Sunday of a year, as a day number (Gauss, in Butcher's form).
fn easter(y: i64) -> i64 {
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let g = (8 * b + 13) / 25;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 19 * l) / 433;
    let n = (h + l - 7 * m + 90) / 25;
    let p = (h + l - 7 * m + 33 * n + 19) % 32;
    days_from_civil(y, n as u32, p as u32)
}

/// Whether England has a bank holiday on a day: the week's are the year's
/// first and last Monday in May and the last in August, with Easter's two;
/// a holiday on a weekend, or on a day that is one already, is kept on the
/// next working day.
fn bank_holiday(day: i64) -> bool {
    let (y, m, d) = civil_from_days(day);
    let monday = weekday(day) == 1;
    match m {
        3 | 4 => day == easter(y) - 2 || day == easter(y) + 1,
        5 => monday && !(8..=24).contains(&d),
        8 => monday && d >= 25,
        1 | 12 => {
            let mut kept: Vec<i64> = Vec::with_capacity(3);
            for (month, date) in [(1, 1), (12, 25), (12, 26)] {
                let mut on = days_from_civil(y, month, date);
                while matches!(weekday(on), 0 | 6) || kept.contains(&on) {
                    on += 1;
                }
                kept.push(on);
            }
            kept.contains(&day)
        }
        _ => false,
    }
}

impl Days {
    /// Whether shops, offices and the pool are closed: a public holiday, on
    /// a weekend too.
    pub fn public(&self, day: i64) -> bool {
        match self {
            Days::Weekends => false,
            Days::England => {
                let (_, m, d) = civil_from_days(day);
                bank_holiday(day) || matches!((m, d), (1, 1) | (12, 25 | 26))
            }
            Days::Listed { off, .. } => off.binary_search(&day).is_ok(),
        }
    }

    /// Whether nobody works: a weekend or a public holiday.
    pub fn free(&self, day: i64) -> bool {
        if matches!(weekday(day), 0 | 6) {
            return true;
        }
        match self {
            Days::Weekends => false,
            Days::England => bank_holiday(day),
            Days::Listed { off, .. } => off.binary_search(&day).is_ok(),
        }
    }

    /// Whether the children go to school.
    pub fn school(&self, day: i64) -> bool {
        !self.free(day)
            && match self {
                Days::Weekends => true,
                Days::England => {
                    let (_, m, d) = civil_from_days(day);
                    !NO_SCHOOL.iter().any(|(a, b)| (*a..=*b).contains(&(m, d)))
                }
                Days::Listed { no_school, .. } => no_school.binary_search(&day).is_err(),
            }
    }
}

/// The people of the demo's story whose days are planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Who {
    Eva,
    Mark,
    Mia,
    Leo,
    Vera,
    Tom,
}

impl Who {
    /// The family of our house.
    pub const FAMILY: [Who; 4] = [Who::Eva, Who::Mark, Who::Mia, Who::Leo];

    pub fn name(self) -> &'static str {
        match self {
            Who::Eva => "eva",
            Who::Mark => "mark",
            Who::Mia => "mia",
            Who::Leo => "leo",
            Who::Vera => "vera",
            Who::Tom => "tom",
        }
    }

    pub fn named(name: &str) -> Option<Who> {
        [Who::Eva, Who::Mark, Who::Mia, Who::Leo, Who::Vera, Who::Tom]
            .into_iter()
            .find(|w| w.name() == name)
    }
}

/// Where someone is who is not at home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    School,
    Work,
    Studio,
    Pool,
    Football,
    Grandma,
    OurHouse,
    Town,
    Cabin,
    Holiday,
}

impl Place {
    pub const ALL: [Place; 10] = [
        Place::School,
        Place::Work,
        Place::Studio,
        Place::Pool,
        Place::Football,
        Place::Grandma,
        Place::OurHouse,
        Place::Town,
        Place::Cabin,
        Place::Holiday,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Place::School => "school",
            Place::Work => "work",
            Place::Studio => "studio",
            Place::Pool => "pool",
            Place::Football => "football",
            Place::Grandma => "grandma",
            Place::OurHouse => "our_house",
            Place::Town => "town",
            Place::Cabin => "cabin",
            Place::Holiday => "holiday",
        }
    }

    /// Latitude and longitude: points in streets, squares and parks.
    pub fn position(self) -> (f64, f64) {
        match self {
            Place::School => (51.5153, -0.1322),
            Place::Work => (51.5152, -0.1738),
            Place::Studio => (51.5118, -0.1373),
            Place::Pool => (51.5040, -0.1430),
            Place::Football => (51.5245, -0.1475),
            Place::Grandma => (51.5163, -0.1167),
            Place::OurHouse => (51.5100, -0.1300),
            Place::Town => (51.5138, -0.1270),
            Place::Cabin => (51.9390, -3.2690),
            Place::Holiday => (50.2200, -5.3900),
        }
    }
}

/// Someone away from the house, or here on a visit, from and to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Out {
    pub who: Who,
    pub place: Place,
    pub from: i64,
    pub to: i64,
}

/// One local day of the house. Instants are milliseconds since 1970 UTC;
/// what does not happen that day is `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    /// The local day (days since 1970), its first instant and the next day's.
    pub day: i64,
    pub start: i64,
    pub end: i64,
    /// 0 is Sunday.
    pub weekday: u32,
    /// A weekend or public holiday; whether the children have school.
    pub free: bool,
    pub school: bool,
    /// Nobody is here all day.
    pub away: bool,
    pub wake: Option<i64>,
    pub breakfast: Option<i64>,
    /// Mark leaves for work on a working day.
    pub leave: Option<i64>,
    /// Someone has lunch at home on a working day: Eva, back from the
    /// studio or up from her desk, with the children when they were at
    /// Grandma's.
    pub noon: Option<i64>,
    /// Mark, and the car, are home from work or from the cabin.
    pub home: Option<i64>,
    pub dinner: Option<i64>,
    /// The children's bedtime story; none on the evening of a film.
    pub story: Option<i64>,
    pub tv: Option<(i64, i64)>,
    /// Friday's film, with the scene for it.
    pub film: bool,
    /// When the last of them goes to sleep: on New Year's Eve after `end`.
    pub good_night: Option<i64>,
    /// The night before went on until then, past midnight.
    pub up_till: Option<i64>,
    /// When each of those who live here sleeps in this day: who, from and to.
    pub sleeps: Vec<(Who, i64, i64)>,
    /// Who is out, and who visits, in the order of their beginning.
    pub out: Vec<Out>,
    pub visits: Vec<Out>,
    /// When nobody who lives here is at home, in order.
    pub empty: Vec<(i64, i64)>,
    /// When Eva works at the desk at home, in order.
    pub desk: Vec<(i64, i64)>,
    /// The lamps of the rooms people sit in, while they are on after dark,
    /// and the desk's, by their beginning.
    pub lit: Vec<Lit>,
}

impl Plan {
    /// Where someone who lives here is at `t`, a time of this day; `None`: at home.
    pub fn out_at(&self, who: Who, t: i64) -> Option<Place> {
        self.out
            .iter()
            .find(|o| o.who == who && (o.from..o.to).contains(&t))
            .map(|o| o.place)
    }

    /// When the car is away: with Mark to work and to football, and with
    /// everyone to the cabin and to town at the weekend.
    pub fn car_away(&self) -> Vec<(i64, i64)> {
        self.out
            .iter()
            .filter(|o| {
                o.who == Who::Mark
                    && match o.place {
                        Place::Work | Place::Football | Place::Pool | Place::Cabin => true,
                        // On foot when he runs.
                        Place::Town => self.free,
                        _ => false,
                    }
            })
            .map(|o| (o.from, o.to))
            .collect()
    }

    /// The times a lamp of the evening is on.
    pub fn lit(&self, lamp: Lamp) -> impl Iterator<Item = &Lit> {
        self.lit.iter().filter(move |l| l.lamp == lamp)
    }

    /// When someone sits down at the desk at home for an hour of the
    /// evening, on some days.
    pub(crate) fn evening_desk(&self, p: &Params) -> Option<i64> {
        self.story
            .filter(|_| unit(p.seed, 504, self.day) < 0.4)
            .map(|s| s + 45 * MINUTE)
    }

    /// Whether nobody who lives here is at home at `t`.
    pub fn empty_at(&self, t: i64) -> bool {
        self.empty.iter().any(|(a, b)| (*a..*b).contains(&t))
    }

    /// Whether everyone at home sleeps at `t`.
    pub fn asleep_at(&self, t: i64) -> bool {
        !self.away
            && self.up_till.is_none_or(|u| t >= u)
            && (self.wake.is_some_and(|w| t < w) || self.good_night.is_some_and(|g| t >= g))
    }

    /// Whether `who`, who lives here, sleeps at `t`: the children go to bed
    /// before their parents.
    pub fn sleeps_at(&self, who: Who, t: i64) -> bool {
        self.sleeps
            .iter()
            .any(|(w, a, b)| *w == who && (*a..*b).contains(&t))
    }

    /// When `who` falls asleep in the evening of this day.
    pub fn sleeps_from(&self, who: Who) -> Option<i64> {
        let evening = |s: &&(Who, i64, i64)| s.0 == who && s.2 >= self.end;
        self.sleeps.iter().find(evening).map(|s| s.1)
    }

    /// When `who` gets up in the morning of this day.
    pub fn up_from(&self, who: Who) -> Option<i64> {
        let morning = |s: &&(Who, i64, i64)| s.0 == who && s.2 < self.end;
        self.sleeps.iter().find(morning).map(|s| s.2)
    }

    /// When the house empties next after `t`, a time of this day at which
    /// someone is at home.
    pub fn empties_after(&self, t: i64) -> Option<i64> {
        self.empty.iter().map(|e| e.0).find(|from| *from > t)
    }
}

/// How long the family is away in summer.
const HOLIDAY_DAYS: i64 = 21;
/// A story told on one of these days, month and day, has no holiday that year:
/// its last weeks and its next one are at home.
const TOLD_IN_SUMMER: ((u32, u32), (u32, u32)) = ((7, 18), (9, 14));
/// The next Saturday after the demo's making is a weekend at the cabin.
const NEXT_WEEKEND: i64 = 7;

/// The first day of a year's holiday, the last Saturday in July, when school
/// is over, and the day after its last.
fn holiday(p: &Params, y: i64) -> Option<(i64, i64)> {
    let from = days_from_civil(y, 7, 25);
    let from = from + (6 - i64::from(weekday(from))).rem_euclid(7);
    let to = from + HOLIDAY_DAYS;
    let (year, m, d) = civil_from_days(p.made_day());
    let told = (TOLD_IN_SUMMER.0..=TOLD_IN_SUMMER.1).contains(&(m, d));
    (year != y || !told).then_some((from, to))
}

fn on_holiday(p: &Params, day: i64) -> bool {
    holiday(p, civil_from_days(day).0).is_some_and(|(a, b)| (a..b).contains(&day))
}

/// The story's weekends at the cabin, in weeks before the last Saturday
/// before the making, whose photos and talk are in the family's chat; no
/// other in the days the story tells of.
const CABIN_WEEKS: [i64; 3] = [4, 8, 12];
const STORY_DAYS: i64 = 120;

/// Whether the family spends the weekend of this Saturday at the cabin.
fn cabin_weekend(p: &Params, saturday: i64) -> bool {
    // The summer holiday wins.
    if on_holiday(p, saturday) {
        return false;
    }
    let made = p.made_day();
    if (made - STORY_DAYS..=made + NEXT_WEEKEND).contains(&saturday) {
        return on_story_weekend(p, saturday);
    }
    // Nobody has planned any further yet.
    if saturday > made {
        return false;
    }
    // Nobody packs again right before or after the holiday.
    let around = [-7, -1, 7].iter().any(|d| on_holiday(p, saturday + d));
    !around && unit(p.seed, 40, saturday.div_euclid(7)) < 0.28
}

/// The next Saturday after the making, and those the story tells of.
fn on_story_weekend(p: &Params, saturday: i64) -> bool {
    let made = p.made_day();
    // Never the day of the making itself.
    let last = made - 1 - (i64::from(weekday(made)) + 7 - 1 - 6).rem_euclid(7);
    (made + 1..=made + NEXT_WEEKEND).contains(&saturday)
        || CABIN_WEEKS.iter().any(|w| saturday == last - w * 7)
}

struct Writer<'a> {
    p: &'a Params,
    plan: Plan,
}

impl Writer<'_> {
    /// A time of this day, `spread` minutes earlier or later at most, to the second.
    fn at(&self, hour: i64, minute: i64, spread: f64, salt: u64) -> i64 {
        let moved = (unit(self.p.seed, 100 + salt, self.plan.day) * 2.0 - 1.0) * spread * 60.0;
        let s = (hour * 3600 + minute * 60) as f64 + moved;
        self.p
            .zone
            .at_day_time(self.plan.day, s.clamp(0.0, 86_399.0) as u32)
    }

    /// About so many minutes, `spread` more or less, in milliseconds.
    fn minutes(&self, about: f64, spread: f64, salt: u64) -> i64 {
        let moved = (unit(self.p.seed, 100 + salt, self.plan.day) * 2.0 - 1.0) * spread;
        ((about + moved) * 60.0) as i64 * 1_000
    }

    fn chance(&self, salt: u64) -> f64 {
        unit(self.p.seed, 300 + salt, self.plan.day)
    }

    /// Those who go together pass the door at the same instant: no child is
    /// alone for a moment, inside or out.
    fn out(&mut self, who: &[Who], place: Place, from: i64, to: i64) {
        self.plan.out.extend(who.iter().map(|w| Out {
            who: *w,
            place,
            from,
            to,
        }));
    }
}

pub(crate) fn plan(p: &Params, day: i64) -> Plan {
    let start = p.zone.at_day_time(day, 0);
    let end = p.zone.at_day_time(day + 1, 0);
    let w = weekday(day);
    let mut b = Writer {
        p,
        plan: Plan {
            day,
            start,
            end,
            weekday: w,
            free: p.days.free(day),
            school: p.days.school(day),
            ..Plan::default()
        },
    };
    match p.kind {
        Kind::Family => {
            family(&mut b);
            nights(&mut b);
        }
        Kind::Flat => flat(&mut b),
        Kind::Cabin => cabin(&mut b),
        Kind::Studio => studio(&mut b),
    }
    let mut plan = b.plan;
    plan.out.retain(|o| o.to > o.from);
    plan.out.sort_by_key(|o| o.from);
    plan.visits.sort_by_key(|o| o.from);
    let living: &[Who] = match p.kind {
        Kind::Flat => &[Who::Vera],
        Kind::Studio => &[],
        Kind::Family | Kind::Cabin => &Who::FAMILY,
    };
    if !living.is_empty() {
        plan.empty = empty(&plan, living);
    }
    plan.away = plan.empty.first() == Some(&(start, end));
    plan.sleeps.retain(|(_, a, b)| b > a);
    plan.lit = lights(p, &plan);
    plan
}

/// Whether the family sees the new year in on the night after `day`.
fn new_years_eve(day: i64) -> bool {
    let (_, m, d) = civil_from_days(day);
    (m, d) == (12, 31)
}

/// When the family sleeps on a day: they get up one after the other, Leo is
/// asleep half an hour after his story begins and Mia soon after him, their
/// parents when the house goes quiet.
fn nights(b: &mut Writer) {
    use Who::{Eva, Leo, Mark, Mia};
    let (start, end) = (b.plan.start, b.plan.end);
    if let Some(wake) = b.plan.wake {
        let breakfast = b.plan.breakfast.unwrap_or(wake + 40 * MINUTE);
        let late = if b.plan.free { 16.0 } else { 11.0 };
        let ups = [
            (Mark, wake),
            (Eva, wake + b.minutes(6.0, 2.0, 60)),
            (Leo, wake + b.minutes(8.0, 2.0, 61)),
            (Mia, wake + b.minutes(late, 3.0, 62)),
        ];
        for (who, up) in ups {
            let from = match b.plan.up_till {
                // On New Year's night the children give up first.
                Some(t) if matches!(who, Leo | Mia) => t - b.minutes(13.0, 1.0, 63),
                Some(t) => t,
                None => start,
            };
            b.plan.sleeps.push((who, from, up.min(breakfast)));
        }
    }
    let Some(night) = b.plan.good_night else { return };
    let film = b.plan.tv.filter(|_| b.plan.film);
    let (leo, mia) = match (film, b.plan.story) {
        // They all watch the film, and Leo does not see the end of it.
        (Some((from, to)), _) => (from + b.minutes(48.0, 6.0, 64), to + b.minutes(6.0, 2.0, 65)),
        (None, Some(story)) => (story + b.minutes(35.0, 2.0, 64), story + b.minutes(75.0, 6.0, 65)),
        (None, None) => (night, night),
    };
    if new_years_eve(b.plan.day) {
        // Nobody sleeps before midnight.
        return;
    }
    let last = night - MINUTE;
    for (who, from) in [
        (Leo, leo.min(last)),
        (Mia, mia.min(last)),
        (Eva, night),
        (Mark, night),
    ] {
        b.plan.sleeps.push((who, from, end));
    }
}

/// When all of `living` are out: from each instant one leaves to the first
/// one who comes back.
fn empty(plan: &Plan, living: &[Who]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for o in &plan.out {
        // Whose way out it was: everyone is out a moment later.
        if living.iter().any(|w| plan.out_at(*w, o.from).is_none()) {
            continue;
        }
        let back = plan
            .out
            .iter()
            .filter(|x| (x.from..x.to).contains(&o.from))
            .map(|x| x.to)
            .min()
            .unwrap_or(plan.end);
        match out.last_mut() {
            Some(last) if last.1 >= o.from => last.1 = last.1.max(back),
            _ => out.push((o.from, back)),
        }
    }
    out
}

/// Whether Grandma comes for dinner on this day: the last Sunday before the
/// making, and every second one from there on that is not spent at the cabin
/// or by the sea.
fn grandmas_sunday(p: &Params, day: i64) -> bool {
    let made = p.made_day();
    let last = made - 1 - (i64::from(weekday(made)) + 6).rem_euclid(7);
    (day - last).rem_euclid(14) == 0 && !cabin_weekend(p, day - 1) && !on_holiday(p, day)
}

/// Whether this day has swimming and football: the day of the week of the
/// story's today, but no public holiday.
fn clubs(p: &Params, day: i64) -> bool {
    (day - p.made_day()).rem_euclid(7) == 0 && !p.days.public(day)
}

/// When swimming and football are: after school on a weekday, earlier at the
/// weekend, each with the way there and back.
struct Clubs {
    pool: (i64, i64),
    /// Not on the Sundays Grandma comes.
    football: Option<(i64, i64)>,
}

impl Clubs {
    fn of(b: &Writer) -> Clubs {
        // The pool is left in time for the pitch; 48 minutes before dinner
        // Mark has the kitchen again.
        let football_to = b.at(17, 48, 4.0, 13);
        if (1..=5).contains(&b.plan.weekday) {
            Clubs {
                pool: (b.at(15, 24, 2.0, 10), b.at(16, 31, 2.0, 11)),
                football: Some((b.at(16, 38, 2.0, 12), football_to)),
            }
        } else {
            Clubs {
                pool: (b.at(14, 28, 2.0, 10), b.at(15, 58, 3.0, 11)),
                football: (!grandmas_sunday(b.p, b.plan.day)).then(|| (b.at(16, 16, 2.0, 12), football_to)),
            }
        }
    }

    fn go(&self, b: &mut Writer) {
        b.out(
            &[Who::Eva, Who::Mia, Who::Leo],
            Place::Pool,
            self.pool.0,
            self.pool.1,
        );
        if let Some((from, to)) = self.football {
            b.out(&[Who::Mark, Who::Leo], Place::Football, from, to);
        }
    }
}

/// Whether the children spend the morning of this day at Grandma's: two
/// mornings a week without school, but not the one she is in her garden.
fn at_grandmas(p: &Params, day: i64, weekday: u32) -> bool {
    matches!(weekday, 2 | 4)
        && !p.days.free(day)
        && !p.days.school(day)
        && !on_holiday(p, day)
        && day != p.made_day() - 9
}

fn family(b: &mut Writer) {
    use Who::{Eva, Leo, Mark, Mia, Tom, Vera};
    let (p, day, w) = (b.p, b.plan.day, b.plan.weekday);
    let (start, end) = (b.plan.start, b.plan.end);
    let made = p.made_day();
    if on_holiday(p, day) {
        b.out(&Who::FAMILY, Place::Holiday, start, end);
        return;
    }
    if new_years_eve(day - 1) {
        b.plan.up_till = Some(b.at(0, 24, 4.0, 26));
    }
    // Friday afternoon, Saturday and Sunday of a weekend at the cabin. On the
    // story's own day everyone eats at home, and they go in the morning.
    let to_cabin = w == 5 && day != made && cabin_weekend(p, day + 1);
    let back = w == 0 && cabin_weekend(p, day - 1);
    if w == 6 && cabin_weekend(p, day) {
        let go = if day == made + 1 {
            b.plan.wake = Some(b.at(7, 40, 8.0, 2));
            b.plan.breakfast = Some(b.at(8, 0, 6.0, 3));
            b.at(9, 10, 8.0, 14)
        } else {
            start
        };
        b.out(&Who::FAMILY, Place::Cabin, go, end);
        return;
    }
    if back {
        let home = b.at(17, 50, 8.0, 1);
        b.out(&Who::FAMILY, Place::Cabin, start, home);
        b.plan.home = Some(home);
    } else if !b.plan.free {
        // Mark is up just before the clock rings at half past six.
        b.plan.wake = Some(b.at(6, 27, 0.9, 2));
        b.plan.breakfast = Some(b.at(6, 50, 4.0, 3));
        let leave = b.at(7, 35, 4.0, 4);
        b.plan.leave = Some(leave);
        let sport = clubs(p, day) && !to_cabin;
        let hours = Clubs::of(b);
        let home = if sport {
            b.at(16, 22, 2.0, 5)
        } else {
            b.at(16, 40, 8.0, 5)
        };
        b.out(&[Mark], Place::Work, leave, home);
        // Eva takes the children along on her way to the studio, and works
        // at her desk in the afternoon.
        let go = b.at(8, 33, 3.0, 7);
        if b.plan.school {
            let noon = b.at(13, 10, 5.0, 6);
            b.plan.noon = Some(noon);
            if w == 3 {
                // Wednesdays she works at home all day.
                let back = b.at(8, 57, 3.0, 15);
                b.out(&[Eva], Place::School, go, back);
                b.plan.desk.push((back + 5 * MINUTE, b.at(12, 35, 4.0, 18)));
            } else {
                b.out(&[Eva], Place::Studio, go, noon);
            }
            // She fetches them, and from there they go swimming.
            let fetch = b.at(15, 6, 2.0, 16);
            let over = if sport {
                hours.pool.0
            } else {
                b.at(15, 37, 3.0, 17)
            };
            b.out(&[Eva], Place::School, fetch, over);
            b.out(&[Mia, Leo], Place::School, go, over);
            b.plan.desk.push((noon + 38 * MINUTE, fetch - 8 * MINUTE));
        } else if at_grandmas(p, day, w) {
            let noon = b.at(13, 5, 8.0, 6);
            b.plan.noon = Some(noon);
            b.out(&[Mia, Leo], Place::Grandma, go, noon);
            b.out(&[Eva], Place::Studio, go, noon);
        } else {
            // Between them she bakes with the children.
            b.plan.desk.push((b.at(8, 42, 3.0, 15), b.at(9, 50, 4.0, 16)));
            b.plan.desk.push((b.at(11, 40, 4.0, 17), b.at(12, 35, 4.0, 18)));
        }
        if w == 4 {
            // He unlocks the door at nine sharp, and at noon it is locked.
            let from = b.at(9, 0, 0.0, 8) + 25_000;
            let to = b.at(11, 59, 0.0, 9) + 10_000;
            b.plan.visits.push(Out {
                who: Tom,
                place: Place::OurHouse,
                from,
                to,
            });
        }
        if sport {
            hours.go(b);
        } else if day == made - 1 {
            // The shopping of the day before, which the story tells of.
            let (go, come) = (b.at(17, 12, 2.0, 12), b.at(17, 58, 2.0, 13));
            b.out(&[Mark], Place::Town, go, come);
        } else if !to_cabin && b.chance(1) < 0.3 {
            // Mark runs before dinner.
            let go = b.at(17, 15, 8.0, 12);
            b.out(&[Mark], Place::Town, go, go + 42 * MINUTE);
        }
        b.plan.home = Some(home);
    } else {
        b.plan.wake = Some(b.at(8, 11, 0.9, 2));
        b.plan.breakfast = Some(b.at(8, 42, 9.0, 3));
        let sunday = grandmas_sunday(p, day);
        let sport = clubs(p, day) && !to_cabin;
        if w == 6 && !p.days.public(day) {
            let (go, come) = (b.at(9, 40, 7.0, 15), b.at(11, 9, 7.0, 16));
            b.out(&[Mark, Leo], Place::Town, go, come);
        }
        if sport {
            Clubs::of(b).go(b);
        } else if b.chance(2) < 0.55 && !sunday && !to_cabin {
            let (go, come) = (b.at(14, 35, 15.0, 17), b.at(16, 40, 20.0, 18));
            b.out(&Who::FAMILY, Place::Town, go, come);
        }
        if sunday {
            // She rings at half past four, and the door opens after it.
            let (from, to) = (b.at(16, 31, 1.0, 19), b.at(20, 25, 8.0, 20));
            b.plan.visits.push(Out {
                who: Vera,
                place: Place::OurHouse,
                from,
                to,
            });
        }
    }
    if to_cabin {
        let go = b.at(17, 20, 10.0, 14);
        b.out(&Who::FAMILY, Place::Cabin, go, end);
        return;
    }
    // Whoever comes home from the cabin cooks after that.
    let dinner = b.at(18, 30, 5.0, 21);
    let cooked = b.plan.home.filter(|_| back).map_or(dinner, |h| h + 64 * MINUTE);
    b.plan.dinner = Some(dinner.max(cooked));
    // The rule for it goes by the clock: an hour later before a day without school.
    let school = p.days.school(day + 1);
    // On Fridays the children watch the film, and nobody reads to them.
    b.plan.film = w == 5;
    let story = b.at(if school { 19 } else { 20 }, 45, 0.0, 22);
    b.plan.story = (!b.plan.film).then_some(story);
    b.plan.tv = if b.plan.film {
        Some((b.at(21, 0, 2.0, 23), b.at(22, 48, 5.0, 24)))
    } else if new_years_eve(day) {
        // The year's last evening, until just before the fireworks.
        Some((b.at(21, 15, 8.0, 23), b.at(23, 50, 3.0, 24)))
    } else if school {
        (b.chance(3) < 0.7).then(|| (b.at(20, 20, 10.0, 23), b.at(22, 5, 14.0, 24)))
    } else {
        (b.chance(3) < 0.7).then(|| (b.at(21, 24, 7.0, 23), b.at(22, 18, 6.0, 24)))
    };
    // Nobody is up after this.
    b.plan.good_night = Some(if new_years_eve(day) {
        plan(p, day + 1).up_till.unwrap_or(end)
    } else if b.plan.film {
        b.at(23, 4, 5.0, 25)
    } else {
        b.at(22, 50, 6.0, 25)
    });
}

fn flat(b: &mut Writer) {
    let (p, day, w) = (b.p, b.plan.day, b.plan.weekday);
    let made = p.made_day();
    b.plan.wake = Some(b.at(6, 55, 12.0, 30));
    let mut dinner_out = None;
    // Nine days ago she was in the garden before her first tea.
    let garden = day == made - 9;
    b.plan.breakfast = Some(if garden {
        b.at(10, 41, 2.0, 31)
    } else {
        b.at(7, 30, 14.0, 31)
    });
    if garden {
        let (go, come) = (b.at(8, 50, 5.0, 32), b.at(10, 32, 2.0, 33));
        b.out(&[Who::Vera], Place::Town, go, come);
    } else if grandmas_sunday(p, day) {
        // Dinner at our house: she leaves before it and is brought back after it.
        let (go, come) = (b.at(16, 12, 3.0, 32), b.at(20, 45, 5.0, 33));
        b.out(&[Who::Vera], Place::OurHouse, go, come);
        dinner_out = Some(come);
    } else if w == 6 && !p.days.public(day) {
        // The market.
        let (go, come) = (b.at(10, 3, 5.0, 32), b.at(11, 27, 5.0, 33));
        b.out(&[Who::Vera], Place::Town, go, come);
    } else if w != 3 && !at_grandmas(p, day, w) && b.chance(4) < 0.75 {
        // On Wednesdays a friend comes for coffee.
        let (go, come) = (b.at(10, 5, 25.0, 32), b.at(11, 20, 20.0, 33));
        b.out(&[Who::Vera], Place::Town, go, come);
    }
    b.plan.noon = Some(b.at(12, 30, 12.0, 34));
    let choir = w == 1 && !p.days.public(day);
    if choir {
        let (go, come) = (b.at(16, 42, 5.0, 39), b.at(18, 46, 5.0, 54));
        b.out(&[Who::Vera], Place::Town, go, come);
        b.plan.dinner = Some(come + b.minutes(36.0, 5.0, 35));
        b.plan.tv = Some((come + b.minutes(80.0, 5.0, 36), b.at(21, 35, 18.0, 37)));
    } else if let Some(come) = dinner_out {
        // The late news, and to bed.
        b.plan.tv = Some((come + b.minutes(9.0, 2.0, 36), b.at(21, 42, 6.0, 37)));
    } else {
        b.plan.dinner = Some(b.at(18, 0, 14.0, 35));
        b.plan.tv = Some((b.at(18, 55, 5.0, 36), b.at(21, 35, 18.0, 37)));
    }
    b.plan.good_night = Some(b.at(22, 5, 12.0, 38));
}

/// The cabin's people are the family, on the weekends their own plan says.
fn cabin(b: &mut Writer) {
    let (p, day, w) = (b.p, b.plan.day, b.plan.weekday);
    let (start, end) = (b.plan.start, b.plan.end);
    let made = p.made_day();
    let here = match w {
        5 => day != made && cabin_weekend(p, day + 1),
        6 => cabin_weekend(p, day),
        0 => cabin_weekend(p, day - 1),
        _ => false,
    };
    if !here || on_holiday(p, day) {
        b.out(&Who::FAMILY, Place::OurHouse, start, end);
        return;
    }
    // On Friday evening, three hours on the road; on Saturday from the
    // story's own day, and from the holiday.
    if w == 5 || day == made + 1 || on_holiday(p, day - 1) {
        let come = b.at(if w == 5 { 20 } else { 12 }, 25, 10.0, 40);
        b.out(&Who::FAMILY, Place::OurHouse, start, come);
        b.plan.home = Some(come);
    } else {
        b.plan.wake = Some(b.at(8, 5, 15.0, 41));
        b.plan.breakfast = Some(b.at(8, 40, 10.0, 42));
        // Around the lake, on Sundays before lunch and the way home.
        let (go, come) = if w == 0 {
            (b.at(10, 25, 10.0, 43), b.at(12, 10, 10.0, 44))
        } else {
            (b.at(11, 0, 20.0, 43), b.at(14, 30, 20.0, 44))
        };
        b.out(&Who::FAMILY, Place::Town, go, come);
    }
    if w == 0 {
        let go = b.at(14, 45, 6.0, 45);
        b.out(&Who::FAMILY, Place::OurHouse, go, end);
    } else {
        // Late on Fridays, when they have just come.
        let late = if w == 5 { 85 } else { 0 };
        b.plan.dinner = Some(b.at(19, 20, 10.0, 46) + late * MINUTE);
        b.plan.good_night = Some(b.at(22, 40, 15.0, 47));
    }
}

/// The studio is used on working days: Eva in the mornings she is not at
/// home, who opens it when the children are at school, a colleague until the
/// evening.
fn studio(b: &mut Writer) {
    if b.plan.free || on_holiday(b.p, b.plan.day) {
        return;
    }
    b.plan.wake = Some(b.at(8, 53, 3.0, 50));
    b.plan.breakfast = Some(b.at(9, 40, 12.0, 51));
    b.plan.noon = Some(b.at(12, 50, 5.0, 52));
    b.plan.good_night = Some(b.at(16, 55, 15.0, 53));
}
