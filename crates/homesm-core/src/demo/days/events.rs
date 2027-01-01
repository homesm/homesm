//! The calendar of the demo's story against the days it is told of: every
//! event, over the months behind the demo's making and the year after it,
//! is on a day of its kind and within the hours the household's day plan
//! (crate homesm-house) has for it. A new event says in [`rule`] what it is.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use homesm_base::time::{DAY, MINUTE, civil_from_days, days_from_civil, parse_rfc3339, weekday};
use homesm_base::tz::TimeZone;
use homesm_house::{Kind as Household, Params, Place, Plan, Who, plan_of};
use homesm_ical::expand::occurrences;
use homesm_ical::kept::{Event, When};
use serde_json::Value as Json;

use super::super::story::{self, Story, What};
use super::super::when::{self, month_day, within};
use super::*;

const ALL: [Who; 4] = Who::FAMILY;
const CHILDREN: [Who; 2] = [Who::Mia, Who::Leo];
/// The places, people and hours of a day are a few minutes different every
/// day; a journey begins or ends so much later or earlier than the calendar
/// has it at most.
const ROAD: i64 = 21 * MINUTE;

/// The day an event is on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum For {
    Any,
    /// A school day, or a work day in the school holidays.
    School,
    Holidays,
    /// Monday to Friday, no public holiday.
    Work,
    /// Not a public holiday, whatever day of the week.
    Open,
    /// A weekend or a public holiday; and only such a one from Monday to
    /// Friday.
    Free,
    PublicWeekday,
}

/// Where the people of an event are for as long as it takes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Where {
    /// The plan does not say.
    Any,
    Out(&'static [Who], Place),
    /// Anywhere but there.
    Not(&'static [Who], Place),
    Home(&'static [Who]),
    /// Back from school or work, or not there that day.
    Back(&'static [Who]),
    /// All of them at the same place.
    Together(&'static [Who]),
    /// There but for the journey ([`ROAD`]) at both ends.
    Journey(&'static [Who], Place),
    /// At home, with this visitor in the house for as long.
    Visited(&'static [Who], Who),
    /// While the studio is open.
    Studio,
}

/// What an event is: by its home and its title.
fn rule(home: &str, title: &str) -> Option<(For, Where)> {
    use Where::{Any, Back, Home, Journey, Not, Out, Studio, Together, Visited};
    use Who::{Eva, Leo, Mark, Mia, Tom, Vera};
    Some(match (home, title) {
        ("p_home", "School") => (For::School, Out(&CHILDREN, Place::School)),
        ("p_home", "School trip: the dinosaur museum") => (For::School, Out(&[Leo], Place::School)),
        ("p_home", "Swimming") => (For::Open, Out(&[Eva, Mia, Leo], Place::Pool)),
        ("p_home", "Football practice") => (For::Open, Out(&[Mark, Leo], Place::Football)),
        ("p_home", "Piano lesson" | "Homework") => (For::School, Home(&[Mia])),
        ("p_home", "Leo reads aloud") => (For::School, Home(&[Leo])),
        ("p_home", "Parents' evening") => (For::School, Back(&[Eva, Mark])),
        ("p_home", "School concert") => (For::School, Back(&ALL)),
        ("p_home", "At Grandma's") => (For::Holidays, Out(&CHILDREN, Place::Grandma)),
        ("p_home", "Baking and crafts") => (For::Holidays, Home(&[Eva, Mia, Leo])),
        ("p_home", "Long breakfast" | "Lunch, and Dad cooks") => (For::PublicWeekday, Home(&ALL)),
        ("p_home", "Board games" | "Pancake breakfast" | "The big tidy-up") => (For::Free, Home(&ALL)),
        ("p_home", "Market") => (For::Open, Out(&[Mark, Leo], Place::Town)),
        ("p_home", "Family dinner" | "Film night") => (For::Any, Home(&ALL)),
        ("p_home", "Bedtime story") => (For::Any, Home(&CHILDREN)),
        ("p_home", "Dinosaur hour") => (For::Any, Home(&[Leo])),
        ("p_home", "Painting") => (For::Any, Home(&[Mia])),
        ("p_home", "Tea and a book") => (For::Any, Home(&[Eva])),
        ("p_home", "Guitar") => (For::Any, Home(&[Mark])),
        ("p_home", "Dinner with Grandma") => (For::Free, Visited(&ALL, Vera)),
        ("p_home", "Cleaning") => (For::Work, Visited(&[], Tom)),
        ("p_home", "New Year's Eve together") => (For::Any, Together(&ALL)),
        ("p_home", "Team meeting" | "Model review" | "Lunch with Amy") => {
            (For::School, Out(&[Eva], Place::Studio))
        }
        ("p_home", "Drawing time, no calls" | "Model review, by video") => (For::School, Home(&[Eva])),
        ("p_home", "Yoga on the living room floor") => (For::School, Home(&[Eva])),
        ("p_home", "Planning for the week" | "Deliveries" | "Call with the workshop") => {
            (For::Work, Out(&[Mark], Place::Work))
        }
        ("p_home", "Heat pump: yearly check") => (For::Work, Home(&[Eva])),
        ("p_home", "Dentist with Leo") => (For::Work, Back(&[Leo])),
        // Eva's exceptions, on days that have not come.
        ("p_home", "Client meeting: the lake house" | "Site visit: the nursery roof") => (For::Work, Any),
        ("p_home", "Car: yearly check") => (For::Work, Any),
        ("p_home", "Leo's birthday party") => (For::Any, Back(&[Eva, Mia, Leo])),
        ("p_home", "Weekend at the cabin") => (For::Any, Journey(&ALL, Place::Cabin)),
        ("p_home", "Birthday pancakes at the cabin") => (For::Free, Out(&ALL, Place::Cabin)),
        ("p_home", "Three weeks by the sea") => (For::Any, Out(&ALL, Place::Holiday)),
        ("p_home", "Puppet theatre" | "Half marathon" | "Table for two" | "Dinosaur museum") => {
            (For::Free, Any)
        }
        ("studio", "Client meeting: the lake house" | "Team meeting" | "Model review")
        | ("studio", "Students: model building" | "Material samples") => (For::Work, Studio),
        ("grandma", "Choir" | "Market") => (For::Open, Out(&[Vera], Place::Town)),
        ("grandma", "Coffee with Dorothy") => (For::Any, Home(&[Vera])),
        ("grandma", "Dinner at Eva and Mark") => (For::Free, Out(&[Vera], Place::OurHouse)),
        ("grandma", "Hairdresser") => (For::Work, Any),
        ("grandma", "Theatre with the choir" | "Leo's birthday") => (For::Any, Any),
        ("cabin", "All of us") => (For::Any, Out(&ALL, Place::Cabin)),
        ("cabin", "Tina and Max") => (For::Any, Not(&ALL, Place::Cabin)),
        ("cabin", "Nina and Jack") => (For::Any, Any),
        ("cabin", "Chimney sweep" | "Firewood comes") => (For::Work, Any),
        // Days alone: birthdays, guests, the bins.
        ("p_home", t) if t.ends_with("'s birthday") || t.ends_with("(guests)") => (For::Any, Any),
        ("p_home", "Our house's birthday") => (For::Any, Any),
        ("p_home", "Recycling" | "Paper and card" | "Rubbish" | "Food and garden") => (For::Open, Any),
        _ => return None,
    })
}

/// One event of the story's calendar, as the moment that makes it writes it.
struct Made {
    place: String,
    home: String,
    skip: Option<String>,
    event: Event,
}

/// The demo's home at a making: its days, and the plans of its people.
struct Days {
    zone: TimeZone,
    now: i64,
    /// England's public holidays around the making.
    holidays: HashSet<i64>,
    no_school: Vec<((u32, u32), (u32, u32))>,
    family: Params,
    flat: Params,
    studio: Params,
    /// The plans worked out, by household and day.
    plans: RefCell<HashMap<(&'static str, i64), Arc<Plan>>>,
}

impl Days {
    fn of(story: &Story, now: i64, holidays: &HashSet<i64>) -> Days {
        let no_school = story
            .no_school
            .iter()
            .map(|n| (month_day(&n.from).unwrap(), month_day(&n.to).unwrap()))
            .collect();
        Days {
            zone: story.time_zone.clone(),
            now,
            holidays: holidays.clone(),
            no_school,
            family: Params::of(Household::Family, now),
            flat: Params::of(Household::Flat, now),
            studio: Params::of(Household::Studio, now),
            plans: RefCell::default(),
        }
    }

    fn public(&self, day: i64) -> bool {
        self.holidays.contains(&day)
    }

    fn kind(&self, day: i64) -> Kind {
        let (_, m, d) = civil_from_days(day);
        let work = (1..=5).contains(&weekday(day)) && !self.public(day);
        let shut = self.no_school.iter().any(|(a, b)| within(a, b, &(m, d)));
        Kind {
            work,
            school: work && !shut,
        }
    }

    /// Whether a repeat leaves the day out, as calendars.rs has it.
    fn skips(&self, how: Option<&str>, day: i64) -> bool {
        let (_, m, d) = civil_from_days(day);
        match how {
            Some("workdays_only") => !self.kind(day).work,
            Some("skip_public_holidays") => self.public(day),
            Some("skip_school_holidays") => {
                self.public(day) || self.no_school.iter().any(|(a, b)| within(a, b, &(m, d)))
            }
            None => false,
            Some(how) => panic!("repeat_skip {how:?}"),
        }
    }

    fn plan(&self, home: &'static str, t: i64) -> Arc<Plan> {
        let house = match home {
            "grandma" => &self.flat,
            "studio" => &self.studio,
            _ => &self.family,
        };
        let day = self.zone.local_day(t);
        let mut plans = self.plans.borrow_mut();
        let plan = plans
            .entry((home, day))
            .or_insert_with(|| Arc::new(plan_of(house, day)));
        plan.clone()
    }

    /// Where one of them is at `t`, `None` at their own home.
    fn out(&self, who: Who, t: i64) -> Option<Place> {
        let home = if who == Who::Vera { "grandma" } else { "p_home" };
        self.plan(home, t).out_at(who, t)
    }
}

fn instant(s: &str, days: &Days) -> When {
    let s = match when::written(s, &days.zone, days.now) {
        Some(s) => s.unwrap(),
        None => s.to_owned(),
    };
    if let Some(t) = parse_rfc3339(&s) {
        return When::At(t);
    }
    let mut n = s.split('-').map(|n| n.parse::<i64>().unwrap());
    let (y, m, d) = (n.next().unwrap(), n.next().unwrap(), n.next().unwrap());
    When::Day(days_from_civil(y, m as u32, d as u32))
}

/// The events the story's moments make when it is told at `now`.
fn made(story: &Story, days: &Days) -> Vec<Made> {
    let mut all: Vec<Made> = Vec::new();
    let mut kept: HashMap<String, usize> = HashMap::new();
    for m in &story.moments {
        let t = m.at.instant(&days.zone, days.now);
        let day = days.zone.local_day(t);
        let month = civil_from_days(day).1;
        if t > days.now && m.or.is_none()
            || !m.on.iter().all(|on| holds(on, day, || days.kind(day)))
            || m.months.is_some_and(|(a, b)| !within(&a, &b, &month))
        {
            continue;
        }
        for e in &m.entries {
            let What::Request(r) = &e.what else { continue };
            if !r.path.starts_with("/calendars/") || !r.path.contains("/events") {
                continue;
            }
            let body = r.body.as_ref().unwrap();
            let text = |key: &str| body[key].as_str().map(str::to_owned);
            let except = body["except"].as_array().into_iter().flatten();
            let except: Vec<When> = except.map(|x| instant(x.as_str().unwrap(), days)).collect();
            if r.method == "PATCH" {
                let name = r.path.rsplit(['{', '}']).nth(1).unwrap();
                all[kept[name]].event.except = except;
                continue;
            }
            assert_eq!(r.method, "POST", "{}", m.place);
            let title = text("title").unwrap();
            let end = match instant(&text("ends").unwrap(), days) {
                When::Day(d) => When::Day(d + 1),
                at => at,
            };
            let mut event = Event::new("x", &title, instant(&text("starts").unwrap(), days), end);
            event.repeat = text("repeat");
            event.except = except;
            if let Some(name) = &r.keep {
                kept.insert(name.clone(), all.len());
            }
            all.push(Made {
                place: format!("{}, {title:?}", m.place),
                home: e.home.clone().or(m.home.clone()).unwrap_or("p_home".into()),
                skip: text("repeat_skip"),
                event,
            });
        }
    }
    all
}

/// What is wrong with one occurrence, if anything is.
fn wrong(m: &Made, days: &Days, from: i64, to: i64, all_day: bool) -> Option<String> {
    let Some((on, at)) = rule(&m.home, &m.event.title) else {
        return Some("it is not in `rule`: say what it is".into());
    };
    let day = days.zone.local_day(from);
    let (kind, public) = (days.kind(day), days.public(day));
    let ok = match on {
        For::Any => true,
        For::School => kind.school,
        For::Holidays => kind.work && !kind.school,
        For::Work => kind.work,
        For::Open => !public,
        For::Free => !kind.work,
        For::PublicWeekday => public && (1..=5).contains(&weekday(day)),
    };
    if !ok {
        return Some(format!(
            "it is for {on:?}, and the day is {kind:?}, public: {public}"
        ));
    }
    // What a family repeats every week stays in its calendar while it is by
    // the sea; what is made for its days at home does not.
    let weekly = m
        .event
        .repeat
        .as_deref()
        .is_some_and(|r| r.starts_with("FREQ=WEEKLY"));
    if weekly && days.out(Who::Eva, from) == Some(Place::Holiday) && !matches!(on, For::School) {
        return None;
    }
    let step = if all_day { DAY / 2 } else { 5 * MINUTE };
    let times = |a: i64, b: i64| (a..b).step_by(step as usize).chain([b - 1]);
    let is = |who: &[Who], a: i64, b: i64, ok: &dyn Fn(Option<Place>) -> bool| {
        who.iter().find_map(|w| {
            let t = times(a, b).find(|t| !ok(days.out(*w, *t)))?;
            let c = days.zone.civil(t);
            let is = days.out(*w, t);
            Some(format!(
                "at {:02}:{:02} {} is at {is:?}",
                c.hour,
                c.minute,
                w.name()
            ))
        })
    };
    match at {
        Where::Any => None,
        Where::Out(who, place) => is(who, from, to, &|p| p == Some(place)),
        Where::Not(who, place) => is(who, from, to, &|p| p != Some(place)),
        Where::Home(who) => is(who, from, to, &|p| p.is_none()),
        Where::Back(who) => is(who, from, to, &|p| {
            !matches!(p, Some(Place::School | Place::Work))
        }),
        Where::Together(who) => {
            let first = days.out(who[0], from);
            is(who, from, to, &|p| p == first)
        }
        Where::Journey(who, place) => {
            let here = is(who, from + ROAD, to - ROAD, &|p| p == Some(place));
            // And not there long before or after.
            here.or_else(|| is(who, from - 12 * ROAD, from - ROAD, &|p| p != Some(place)))
                .or_else(|| is(who, to + 12 * ROAD, to + 13 * ROAD, &|p| p != Some(place)))
        }
        Where::Visited(who, guest) => {
            let there = days
                .plan("p_home", from)
                .visits
                .iter()
                .any(|v| v.who == guest && v.from <= from + MINUTE && v.to >= to - MINUTE);
            is(who, from, to, &|p| p.is_none())
                .or_else(|| (!there).then(|| format!("{} is not in the house", guest.name())))
        }
        Where::Studio => {
            let p = days.plan("studio", from);
            let open = p.wake.is_some_and(|w| w <= from) && p.good_night.is_some_and(|g| to <= g);
            (!open).then(|| "the studio is closed".into())
        }
    }
}

/// Every fault of the calendar of `story` told at `now`.
fn faults(story: &Story, now: i64, holidays: &HashSet<i64>, out: &mut BTreeMap<String, String>) -> usize {
    let days = Days::of(story, now, holidays);
    let today = days.zone.local_day(now);
    let show = |t: i64| {
        let c = days.zone.civil(t);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            c.year, c.month, c.day, c.hour, c.minute
        )
    };
    let told = show(now);
    let (from, to) = (
        days.zone.at_day_time(today - 120, 0),
        days.zone.at_day_time(today + 366, 0),
    );
    let mut seen: HashMap<(String, i64), usize> = HashMap::new();
    let mut count = 0;
    for m in made(story, &days) {
        let skip = |day: i64| days.skips(m.skip.as_deref(), day);
        let mut budget = 200_000;
        let found = occurrences(&m.event, &days.zone, from, to, &skip, &mut budget);
        assert!(!found.cut && !found.unexpanded, "{}", m.place);
        for o in found.list {
            count += 1;
            *seen
                .entry((
                    format!("{} {}", m.home, m.event.title),
                    days.zone.local_day(o.start),
                ))
                .or_default() += 1;
            if let Some(why) = wrong(&m, &days, o.start, o.end, o.all_day) {
                let what = format!("told {told}: {} at {}: {why}", m.place, show(o.start));
                out.entry(format!("{} {}", m.home, m.event.title)).or_insert(what);
            }
        }
    }
    // And what the people do on a day is in their calendar, once.
    for day in today - 76..today + 366 {
        let noon = days.zone.at_day_time(day, 12 * 3600);
        let plan = days.plan("p_home", noon);
        let goes = |who, place| plan.out.iter().any(|o| o.who == who && o.place == place);
        let away = matches!(plan.out_at(Who::Eva, noon), Some(Place::Holiday | Place::Cabin));
        let mut told_once = |title: &str, is: bool| {
            let n = seen.get(&(format!("p_home {title}"), day)).copied().unwrap_or(0);
            if n != usize::from(is) && !(away && !is) {
                let what = format!("told {told}: {title:?} is {n} times on {}", show(noon));
                out.entry(format!("times {title}")).or_insert(what);
            }
        };
        told_once("School", days.kind(day).school);
        told_once("Swimming", goes(Who::Mia, Place::Pool));
        told_once("Football practice", goes(Who::Leo, Place::Football));
        told_once("Cleaning", plan.visits.iter().any(|v| v.who == Who::Tom));
        if day > today - 70 {
            told_once(
                "Dinner with Grandma",
                plan.visits.iter().any(|v| v.who == Who::Vera),
            );
        }
        let public_weekday = days.public(day) && (1..=5).contains(&weekday(day)) && !away;
        for title in ["Long breakfast", "Lunch, and Dad cooks"] {
            told_once(title, public_weekday);
        }
        // The plan's days are the home's.
        assert_eq!(days.family.days.free(day), !days.kind(day).work, "{}", show(noon));
        assert_eq!(
            days.family.days.school(day),
            days.kind(day).school,
            "{}",
            show(noon)
        );
    }
    count
}

fn demo() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo")
}

/// A week of makings in winter and in summer, around both changes of the
/// clock, around Christmas, Easter and the summer holidays: each day of the
/// week has its own events.
#[test]
fn every_event_is_on_a_day_of_its_kind_and_in_its_hours() {
    let doc = homesm_holidays::Store::new().country("GB").unwrap();
    let area = Area::new("GB-ENG");
    let (from, to) = (days_from_civil(2025, 7, 1), days_from_civil(2028, 12, 31));
    let holidays: HashSet<i64> = (from..to).filter(|day| public(&doc, &area, *day)).collect();
    let mut wrong = BTreeMap::new();
    for first in [
        "2026-12-28T14:20:00Z",
        "2027-01-14T10:20:00Z",
        "2027-03-24T12:00:00Z",
        "2027-04-05T11:00:00Z",
        "2027-06-01T09:00:00Z",
        "2026-07-14T21:00:00Z",
        "2026-08-19T12:00:00Z",
        "2026-09-14T12:00:00Z",
        "2026-10-22T12:00:00Z",
        "2026-12-12T12:00:00Z",
    ] {
        let first = parse_rfc3339(first).unwrap();
        let story = story::read(&demo(), |_| first).unwrap();
        for n in 0..7 {
            assert!(faults(&story, first + n * DAY, &holidays, &mut wrong) > 1_000);
        }
    }
    let wrong: Vec<String> = wrong.into_values().collect();
    assert!(wrong.is_empty(), "{} faults:\n{}", wrong.len(), wrong.join("\n"));
}

/// A date of one year is written nowhere but in the calendar, whose events
/// the test above goes through.
#[test]
fn no_other_date_is_of_one_year() {
    fn dates(v: &Json, out: &mut Vec<String>) {
        match v {
            Json::String(s) => {
                let b = s.as_bytes();
                let is = b.len() >= 10
                    && b[..4]
                        .iter()
                        .chain(&b[5..7])
                        .chain(&b[8..10])
                        .all(u8::is_ascii_digit)
                    && (b[4], b[7]) == (b'-', b'-');
                if is {
                    out.push(s.clone());
                }
            }
            Json::Array(a) => a.iter().for_each(|v| dates(v, out)),
            Json::Object(o) => o.values().for_each(|v| dates(v, out)),
            _ => {}
        }
    }
    let now = parse_rfc3339("2026-12-30T14:20:00Z").unwrap();
    let story = story::read(&demo(), |_| now).unwrap();
    let mut found = Vec::new();
    for m in &story.moments {
        for e in &m.entries {
            let What::Request(r) = &e.what else { continue };
            if r.path.starts_with("/calendars/") && r.path.ends_with("/events") {
                continue;
            }
            dates(r.body.as_ref().unwrap_or(&Json::Null), &mut found);
        }
    }
    assert!(found.is_empty(), "{found:?}");
}
