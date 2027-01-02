//! "Often used now" (docs/contracts/api.md, "Often used now"; architecture.md,
//! A49): the devices each person uses most at each part of the day, counted
//! once a night from the same read of the history as the hunches, with no
//! I/O here, so that tests feed it made-up history.
//!
//! A use is a command a person sent to a part of a device that was not
//! refused; commands to the same part within [`SAME_USE`] of each other are
//! one use (a slider dragged, a button tapped twice). Each part of the day
//! keeps the [`KEPT`] most used, used at least [`MIN_USES`] times. How many
//! days a person sent a command on is counted from night to night up to
//! [`OFFER_DAYS`], when the home screen offers the row: the history keeps
//! fewer days than that by default, so the count is kept with the rest.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use homesm_base::time::{DAY, HOUR, MINUTE};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// The parts of the day, in the home's time zone, each from its hour on.
pub const PARTS: [(&str, i64); 4] = [
    ("morning", 6 * HOUR),
    ("afternoon", 12 * HOUR),
    ("evening", 18 * HOUR),
    ("night", 22 * HOUR),
];
/// Kept per part of the day, the most used first.
pub const KEPT: usize = 10;
/// A part is kept when it was used at least this often at that part of the day.
pub const MIN_USES: u32 = 3;
/// Commands to one part this close together are one use.
pub const SAME_USE: i64 = 2 * MINUTE;
/// Days of activity after which the row is offered; counted no further.
pub const OFFER_DAYS: u32 = 14;
/// People followed per home, at most; others are left out.
pub const MAX_PEOPLE: usize = 200;
/// Parts followed per person, at most; others are left out.
pub const MAX_PARTS: usize = 500;

/// A command a person sent: who, and to which part of which device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub person: String,
    pub device: String,
    pub part: String,
}

/// A part used, and how often, at one part of the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranked {
    pub device: String,
    pub part: String,
    pub uses: u32,
}

/// One person's, as kept from one night to the next.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersonUsed {
    /// Days with a command, up to [`OFFER_DAYS`].
    pub days: u32,
    /// The last local day counted (days since 1970 in the home's time zone).
    #[serde(default)]
    pub counted_to: i64,
    /// Per part of the day, in [`PARTS`]' order.
    #[serde(default)]
    pub parts: [Vec<Ranked>; 4],
}

/// Which part of the day a moment is in.
pub fn part_of_day(tz: &TimeZone, t: i64) -> usize {
    let day = tz.local_day(t);
    let since = t - tz.at_day_time(day, 0);
    // A day the clocks change is a little longer or shorter: what is past
    // midnight by the clock is what counts, near enough.
    let s = since.clamp(0, DAY - 1);
    match PARTS.iter().rposition(|(_, from)| s >= *from) {
        Some(i) => i,
        None => PARTS.len() - 1,
    }
}

/// Works out each person's from the uses read (in time order) and what was
/// kept the night before, for the people of the home (`people`).
pub fn work_out(
    uses: &[(i64, Use)],
    tz: &TimeZone,
    before: &BTreeMap<String, PersonUsed>,
    people: &BTreeSet<String>,
) -> BTreeMap<String, PersonUsed> {
    // person -> (part of day, device, part) -> uses; and the days seen.
    let mut counts: BTreeMap<&str, HashMap<(usize, &str, &str), u32>> = BTreeMap::new();
    let mut days: BTreeMap<&str, BTreeSet<i64>> = BTreeMap::new();
    let mut last: HashMap<(&str, &str, &str), i64> = HashMap::new();
    let mut parts: HashMap<&str, BTreeSet<(&str, &str)>> = HashMap::new();
    for (t, u) in uses {
        if !people.contains(&u.person) {
            continue;
        }
        if !counts.contains_key(u.person.as_str()) && counts.len() >= MAX_PEOPLE {
            continue;
        }
        days.entry(&u.person).or_default().insert(tz.local_day(*t));
        let key = (u.person.as_str(), u.device.as_str(), u.part.as_str());
        let again = last.get(&key).is_some_and(|l| t - l < SAME_USE);
        last.insert(key, *t);
        if again {
            continue;
        }
        let followed = parts.entry(&u.person).or_default();
        if !followed.contains(&(&u.device, &u.part)) {
            if followed.len() >= MAX_PARTS {
                continue;
            }
            followed.insert((&u.device, &u.part));
        }
        *counts
            .entry(&u.person)
            .or_default()
            .entry((part_of_day(tz, *t), &u.device, &u.part))
            .or_default() += 1;
    }
    let mut out = BTreeMap::new();
    for person in people {
        let was = before.get(person).cloned().unwrap_or_default();
        let seen = days.get(person.as_str());
        let new_days = seen.map_or(0, |d| d.iter().filter(|x| **x > was.counted_to).count() as u32);
        let counted_to = seen
            .and_then(|d| d.last().copied())
            .map_or(was.counted_to, |l| l.max(was.counted_to));
        let mut p = PersonUsed {
            days: (was.days + new_days).min(OFFER_DAYS),
            counted_to,
            parts: Default::default(),
        };
        if let Some(c) = counts.get(person.as_str()) {
            for (i, list) in p.parts.iter_mut().enumerate() {
                let mut ranked: Vec<Ranked> = c
                    .iter()
                    .filter(|((pd, _, _), n)| *pd == i && **n >= MIN_USES)
                    .map(|((_, d, pt), n)| Ranked {
                        device: (*d).to_owned(),
                        part: (*pt).to_owned(),
                        uses: *n,
                    })
                    .collect();
                ranked.sort_by(|a, b| {
                    b.uses
                        .cmp(&a.uses)
                        .then_with(|| (&a.device, &a.part).cmp(&(&b.device, &b.part)))
                });
                ranked.truncate(KEPT);
                *list = ranked;
            }
        }
        if p.days > 0 || p.parts.iter().any(|l| !l.is_empty()) {
            out.insert(person.clone(), p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::parse_rfc3339;

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }
    fn used(person: &str, device: &str) -> Use {
        Use {
            person: person.into(),
            device: device.into(),
            part: "main".into(),
        }
    }
    fn people(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn the_parts_of_the_day_are_the_home_s() {
        let tz = TimeZone::named("Europe/London").unwrap();
        // 06:30, 12:00, 21:59 and 23:00 in London (UTC in November).
        assert_eq!(part_of_day(&tz, at("2026-11-02T06:30:00Z")), 0);
        assert_eq!(part_of_day(&tz, at("2026-11-02T12:00:00Z")), 1);
        assert_eq!(part_of_day(&tz, at("2026-11-02T21:59:00Z")), 2);
        assert_eq!(part_of_day(&tz, at("2026-11-02T23:00:00Z")), 3);
        // 03:00 is still the night.
        assert_eq!(part_of_day(&tz, at("2026-11-02T03:00:00Z")), 3);
    }

    #[test]
    fn the_most_used_come_first_by_part_of_the_day() {
        let tz = TimeZone::utc();
        let mut uses = Vec::new();
        for d in 1..=5 {
            let day = format!("2026-11-0{d}");
            // The kettle every morning, twice; the tv every evening; the lamp
            // in the evening on three days only.
            uses.push((at(&format!("{day}T07:00:00Z")), used("u_amy", "d_kettle")));
            uses.push((at(&format!("{day}T07:30:00Z")), used("u_amy", "d_kettle")));
            uses.push((at(&format!("{day}T20:00:00Z")), used("u_amy", "d_tv")));
            if d <= 3 {
                uses.push((at(&format!("{day}T20:05:00Z")), used("u_amy", "d_lamp")));
            }
            // A slider dragged: one use.
            uses.push((at(&format!("{day}T20:10:00Z")), used("u_amy", "d_blind")));
            uses.push((at(&format!("{day}T20:10:30Z")), used("u_amy", "d_blind")));
            uses.push((at(&format!("{day}T20:11:00Z")), used("u_amy", "d_blind")));
            // Twice only: not kept.
            if d <= 2 {
                uses.push((at(&format!("{day}T14:00:00Z")), used("u_amy", "d_fan")));
            }
            uses.push((at(&format!("{day}T09:00:00Z")), used("u_gone", "d_kettle")));
        }
        uses.sort_by_key(|(t, _)| *t);
        let out = work_out(&uses, &tz, &BTreeMap::new(), &people(&["u_amy", "u_bo"]));
        let amy = &out["u_amy"];
        assert_eq!(amy.days, 5);
        let names = |i: usize| {
            amy.parts[i]
                .iter()
                .map(|r| (r.device.as_str(), r.uses))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(0), vec![("d_kettle", 10)]);
        assert_eq!(names(1), vec![]);
        assert_eq!(names(2), vec![("d_blind", 5), ("d_tv", 5), ("d_lamp", 3)]);
        assert_eq!(names(3), vec![]);
        // Someone who is not a person of the home, and someone with nothing.
        assert!(!out.contains_key("u_gone") && !out.contains_key("u_bo"));
    }

    #[test]
    fn days_are_counted_from_night_to_night_up_to_the_offer() {
        let tz = TimeZone::utc();
        let p = people(&["u_amy"]);
        let night = |from: u32, to: u32| -> Vec<(i64, Use)> {
            (from..=to)
                .map(|d| (at(&format!("2026-11-{d:02}T10:00:00Z")), used("u_amy", "d_lamp")))
                .collect()
        };
        // Ten days of history are read; the days already counted are not counted again.
        let first = work_out(&night(1, 10), &tz, &BTreeMap::new(), &p);
        assert_eq!(first["u_amy"].days, 10);
        let second = work_out(&night(2, 11), &tz, &first, &p);
        assert_eq!(second["u_amy"].days, 11);
        let later = work_out(&night(8, 17), &tz, &second, &p);
        assert_eq!(later["u_amy"].days, OFFER_DAYS);
        // A night with nothing new keeps what was counted.
        let quiet = work_out(&[], &tz, &later, &p);
        assert_eq!(quiet["u_amy"].days, OFFER_DAYS);
        assert!(quiet["u_amy"].parts.iter().all(Vec::is_empty));
    }
}
