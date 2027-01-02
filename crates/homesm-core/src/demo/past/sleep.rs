//! When the people of a home sleep: each by the day plan, the children long
//! before their parents. A routine of the story that puts everyone to bed,
//! and a rule that says that the night is over, are what the last to sleep
//! and the first to rise go by.

use homesm_base::Cause;
use homesm_base::time::MINUTE;
use homesm_house::Who;

use super::numbers::Days;
use super::states::SAME;

/// Someone falls asleep or wakes up.
#[derive(Debug, Clone, PartialEq)]
pub struct Slept {
    pub t: i64,
    pub asleep: bool,
    /// What of the story did it; none where it is the day's own.
    pub cause: Option<Cause>,
}

/// One of the day plan's, with the time everyone's night begins or ends.
struct Planned {
    t: i64,
    asleep: bool,
    all: i64,
}

fn planned(who: Who, days: &Days) -> Vec<Planned> {
    let mut spans: Vec<(i64, i64, i64, i64)> = Vec::new();
    for day in days.all() {
        let p = &day.plan;
        for (_, from, to) in p.sleeps.iter().filter(|s| s.0 == who) {
            let night = p.up_till.or(p.good_night).unwrap_or(*from);
            let wake = p.wake.unwrap_or(*to);
            match spans.last_mut() {
                // Over midnight.
                Some(last) if last.1 >= *from => (last.1, last.3) = (*to, wake),
                _ => spans.push((*from, *to, night, wake)),
            }
        }
    }
    spans
        .into_iter()
        .flat_map(|(from, to, night, wake)| {
            [
                Planned {
                    t: from,
                    asleep: true,
                    all: night,
                },
                Planned {
                    t: to,
                    asleep: false,
                    all: wake,
                },
            ]
        })
        .collect()
}

/// How `who` slept over the days of `days` until `until`, oldest first, with
/// what the story made of it (`made`, oldest first); `now`: whether the home
/// has them asleep at `until`. Whoever goes to bed or gets up with everyone
/// does so when the story says it; the others at their own time.
pub fn nights(who: Who, days: &Days, made: &[Slept], now: bool, until: i64) -> Vec<Slept> {
    let mut used = vec![false; made.len()];
    let mut all: Vec<Slept> = Vec::new();
    for p in planned(who, days) {
        let mut said: Option<&Slept> = None;
        for (m, used) in made.iter().zip(&mut used) {
            if m.asleep == p.asleep && (m.t - p.all).abs() <= SAME {
                *used = true;
                said = said.or(Some(m));
            }
        }
        let t = match said {
            // Nobody is up after the house went quiet, and nobody before it woke.
            Some(m) if p.asleep && p.t < p.all => p.t.min(m.t),
            Some(m) => m.t.max(m.t + p.t - p.all),
            None => p.t,
        };
        let with_all = said.filter(|m| m.t == t);
        all.push(Slept {
            t,
            asleep: p.asleep,
            cause: with_all.and_then(|m| m.cause.clone()),
        });
    }
    let other = made.iter().zip(used).filter(|(_, used)| !used);
    all.extend(other.map(|(m, _)| m.clone()));
    all.sort_by_key(|s| s.t);
    // Whether they are about to get up.
    let next = all.iter().find(|s| s.t > until);
    let morning = next.is_some_and(|s| !s.asleep && s.t - until <= SAME);
    all.retain(|s| s.t <= until);
    all.dedup_by(|b, a| b.asleep == a.asleep);
    let is = all.last().is_some_and(|s| s.asleep);
    let last = all.last().map_or(i64::MIN, |s| s.t);
    // In the morning the home knows who is up; in the evening it does not
    // know yet that the children sleep.
    if is != now && (now || morning) {
        all.push(Slept {
            t: (until - 2 * MINUTE).max(last),
            asleep: now,
            cause: None,
        });
    }
    all
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use homesm_base::CauseBy;
    use homesm_base::time::parse_rfc3339;
    use homesm_house::{House, Kind, Params};

    use super::super::super::days::Kind as DayKind;
    use super::super::times::Household;
    use super::*;

    /// Tuesday, 12 January, and the two days before it: a routine put
    /// everyone to bed on both evenings, a rule woke them in the morning.
    fn slept(who: Who, until: &str, now: bool) -> Vec<Slept> {
        let at = |s: &str| parse_rfc3339(&format!("2027-01-{s}+00:00")).unwrap();
        let house = House::new(Params::of(Kind::Family, at("12T18:00:00"))).holding(4);
        let home = Household {
            house: &house,
            family: &house,
        };
        let first = house.params().zone.local_day(at("10T12:00:00"));
        let work = DayKind {
            work: true,
            school: true,
        };
        let days = (first..first + 3).map(|d| home.day(d, work)).collect();
        let rooms = BTreeMap::new();
        let days = Days::of(home, first, days, &rooms).unwrap();
        let by = |t: &str, asleep: bool, by: CauseBy, id: &str| Slept {
            t: at(t),
            asleep,
            cause: Some(Cause {
                by,
                id: Some(id.into()),
                parent: None,
            }),
        };
        let until = at(until);
        let made: Vec<Slept> = [
            by("10T22:55:00", true, CauseBy::Routine, "good_night"),
            by("11T06:28:00", false, CauseBy::Rule, "night_is_over"),
            by("11T22:53:00", true, CauseBy::Routine, "good_night"),
            by("12T06:28:00", false, CauseBy::Rule, "night_is_over"),
        ]
        .into_iter()
        .filter(|m| m.t <= until)
        .collect();
        nights(who, &days, &made, now, until)
    }

    fn told(all: &[Slept]) -> Vec<(String, bool, String)> {
        let zone = Params::of(Kind::Family, 0).zone;
        all.iter()
            .map(|s| {
                let c = zone.civil(s.t);
                let by = s.cause.as_ref().and_then(|c| c.id.clone()).unwrap_or_default();
                (format!("{} {:02}:{:02}", c.day, c.hour, c.minute), s.asleep, by)
            })
            .collect()
    }

    #[test]
    fn the_children_sleep_before_their_parents() {
        let leo = told(&slept(Who::Leo, "12T04:00:00", true));
        // Sunday's sleep, over the first midnight, begins with the days.
        let evening = leo.iter().rev().find(|s| s.1).unwrap();
        assert!(("11 20:17".."11 20:24").contains(&evening.0.as_str()), "{leo:?}");
        assert_eq!(evening, leo.last().unwrap(), "asleep still: {leo:?}");
        assert!(leo.iter().all(|s| s.2.is_empty()), "nobody but himself: {leo:?}");
        let up = leo.iter().find(|s| s.0.starts_with("11 06")).unwrap();
        assert!(
            !up.1 && ("11 06:33".."11 06:45").contains(&up.0.as_str()),
            "{leo:?}"
        );

        let mark = told(&slept(Who::Mark, "12T04:00:00", true));
        let named = |t: &str, asleep: bool, by: &str| (t.to_owned(), asleep, by.to_owned());
        assert!(mark.contains(&named("10 22:55", true, "good_night")), "{mark:?}");
        assert!(
            mark.contains(&named("11 06:28", false, "night_is_over")),
            "{mark:?}"
        );
        assert_eq!(mark.last().unwrap(), &named("11 22:53", true, "good_night"));
        // Each change is another than the one before.
        assert!(mark.windows(2).all(|w| w[0].1 != w[1].1), "{mark:?}");
        assert!(leo.windows(2).all(|w| w[0].1 != w[1].1), "{leo:?}");
    }

    #[test]
    fn an_evening_and_a_morning_as_the_home_knows_them() {
        // At 20:40 the home has everyone awake: Leo sleeps, Mia does not yet.
        let last = |who: Who, until: &str, now: bool| slept(who, until, now).last().unwrap().asleep;
        assert!(last(Who::Leo, "11T20:40:00", false));
        assert!(!last(Who::Mia, "11T20:40:00", false));
        assert!(last(Who::Mia, "11T21:30:00", false));
        assert!(last(Who::Leo, "11T22:40:00", false));
        assert!(!last(Who::Eva, "11T21:30:00", false));
        // The rule woke everyone two minutes ago, and nobody will wake Leo again.
        for who in Who::FAMILY {
            assert!(!last(who, "12T06:30:00", false), "{who:?}");
        }
    }
}
