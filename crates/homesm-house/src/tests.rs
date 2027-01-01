use super::*;
use homesm_base::time::{format_rfc3339, parse_rfc3339, weekday};

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

/// A winter, a summer and a leap-day making.
const MADE: [&str; 4] = [
    "2026-12-30T10:00:00Z",
    "2027-07-28T17:30:00Z",
    "2028-02-29T05:10:00Z",
    "2026-10-24T21:40:00Z",
];

fn house(made: &str) -> House {
    House::new(Params::of(Kind::Family, at(made)))
}

#[test]
fn every_minute_adds_up() {
    for made in MADE {
        let h = house(made);
        let mut t = h.begins();
        while t < h.params().made + 3 * DAY {
            let n = h.at(t);
            assert_eq!(
                n.get(What::Solar) + n.get(What::BatteryOut) + n.get(What::GridIn),
                n.get(What::Home) + n.get(What::BatteryIn) + n.get(What::GridOut),
                "{}",
                format_rfc3339(t)
            );
            assert!(What::ALL.iter().all(|w| n.get(*w) >= 0.0));
            let loads: f64 = What::ALL[What::HeatPump as usize..=What::Rest as usize]
                .iter()
                .map(|w| n.get(*w))
                .sum();
            assert_eq!(loads, n.get(What::Home));
            assert!(n.level.is_none_or(|l| (9.9..=100.01).contains(&l)));
            // Never both ways at once.
            assert!(n.get(What::GridIn) == 0.0 || n.get(What::GridOut) == 0.0);
            assert!(n.get(What::BatteryIn) == 0.0 || n.get(What::BatteryOut) == 0.0);
            t += 7 * MINUTE;
        }
    }
}

#[test]
fn totals_are_the_sums_of_the_hours() {
    let h = house(MADE[3]);
    // Over the end of summer time, a day of 25 hours.
    let (from, to) = (at("2026-10-23T23:00:00Z"), at("2026-10-27T00:00:00Z"));
    for w in What::ALL {
        let mut sum = h.total(w, from);
        let mut t = from;
        while t < to {
            sum += h.hour(t).sums.get(w);
            t += HOUR;
            assert!(
                (h.total(w, t) - sum).abs() < 1e-6,
                "{} {}",
                w.name(),
                format_rfc3339(t)
            );
        }
    }
    // Within a minute it grows in a line, and never falls.
    let t = at("2026-10-24T11:00:00Z");
    let step = h.total(What::Home, t + 30_000) - h.total(What::Home, t);
    assert!((step - h.at(t).get(What::Home) / 120.0).abs() < 0.02);
}

#[test]
fn the_same_house_every_time() {
    let (a, b) = (house(MADE[0]), house(MADE[0]));
    let now = at(MADE[0]);
    // Read in another order, days ahead first.
    let ahead = b.at(now + 9 * DAY);
    for back in [300 * DAY, 41 * DAY, DAY, 0] {
        assert_eq!(a.at(now - back), b.at(now - back));
        assert_eq!(a.sums(now - back), b.sums(now - back));
    }
    assert_eq!(a.at(now + 9 * DAY), ahead);
    assert_eq!(a.sessions(0, now), b.sessions(0, now));
    // A module started again a minute later is the same house.
    let c = House::new(Params::of(Kind::Family, now + MINUTE));
    assert_eq!(a.at(now), c.at(now));
}

#[test]
fn a_kept_plan_is_the_one_worked_out() {
    let h = house(MADE[3]);
    let first = h.params().made_day() - 60;
    // Twice over more days than are kept, and back and forth over a few.
    let days = (0..60).chain(0..60).chain((0..60).map(|i| 30 + (i * 7) % 9));
    for day in days.map(|d| first + d) {
        // At the first instant of the day and near its last.
        for s in [0, 86_000] {
            let t = h.params().zone.at_day_time(day, s);
            assert_eq!(h.plan(t), plan::plan(h.params(), day), "{}", format_rfc3339(t));
        }
        assert!(h.plans.lock().unwrap().len() <= PLANS);
    }
}

#[test]
fn a_plausible_year() {
    for made in MADE {
        let h = house(made);
        let now = at(made);
        let year = |w: What| (h.total(w, now) - h.total(w, now - 365 * DAY)) / 1000.0;
        let mut text = String::new();
        for w in What::ALL {
            text.push_str(&format!("{} {:.0}, ", w.name(), year(w)));
        }
        println!("{made}: {text}");
        assert!((4_500.0..6_500.0).contains(&year(What::Solar)), "{text}");
        assert!((7_000.0..9_000.0).contains(&year(What::Home)), "{text}");
        assert!((1_500.0..3_000.0).contains(&year(What::HeatPump)), "{text}");
        assert!((1_500.0..2_600.0).contains(&year(What::Car)), "{text}");
        assert!((90.0..200.0).contains(&year(What::Water)), "{text}");
        let cop = year(What::Heat) / year(What::HeatPump);
        assert!((2.6..4.2).contains(&cop), "{cop}");
    }
}

#[test]
fn the_seasons_are_there() {
    let h = house(MADE[0]);
    let mean = |from: &str| {
        let from = at(from);
        let v: Vec<Hour> = (0..28 * 24).map(|n| h.hour(from + n * HOUR)).collect();
        let n = v.len() as f64;
        (
            v.iter().map(|x| x.outdoor).sum::<f64>() / n,
            v.iter().map(|x| x.sums.get(What::Solar)).sum::<f64>() / 28.0,
            v.iter().map(|x| x.sums.get(What::HeatPump)).sum::<f64>() / 28.0,
        )
    };
    let (january, june) = (mean("2026-01-03T00:00:00Z"), mean("2026-06-03T00:00:00Z"));
    println!("{january:?} {june:?}");
    assert!((2.0..8.0).contains(&january.0) && (14.0..20.0).contains(&june.0));
    assert!(june.1 > 3.0 * january.1);
    assert!(january.2 > 4.0 * june.2);
    // Three weeks away in summer: little is used.
    let away = h.plan(at("2026-07-25T10:00:00Z"));
    assert!(away.away && away.out.len() == 4);
    let day = |t: &str| h.total(What::Home, at(t) + DAY) - h.total(What::Home, at(t));
    assert!(day("2026-07-27T22:00:00Z") < 6_000.0);
}

#[test]
fn the_battery_is_three_months_old() {
    let h = house(MADE[0]);
    let since = h.params().battery.unwrap().since;
    assert_eq!(h.at(since - MINUTE).level, None);
    assert_eq!(h.total(What::BatteryIn, since), 0.0);
    let now = at(MADE[0]);
    let (into, out) = (h.total(What::BatteryIn, now), h.total(What::BatteryOut, now));
    println!("battery {into:.0} in, {out:.0} out");
    assert!(into > 150_000.0 && out < into && out > into * 0.85);
}

#[test]
fn the_car_charges_at_night_and_on_the_sun() {
    let h = house(MADE[1]);
    let now = at(MADE[1]);
    let all = h.sessions(now - 365 * DAY, now);
    let sum: f64 = all.iter().map(|s| s.energy).sum();
    let counted = h.total(What::Car, now) - h.total(What::Car, now - 365 * DAY);
    assert!((sum - counted).abs() < 25_000.0, "{sum} {counted}");
    let zone = &h.params().zone;
    let by_day = all
        .iter()
        .filter(|s| (7..20).contains(&zone.civil(s.start).hour))
        .count();
    println!("{} charges, {by_day} by day", all.len());
    assert!(all.len() > 80 && by_day > 10 && by_day < all.len() / 2);
    for s in &all {
        assert!(s.end > s.start && s.energy > 0.0 && s.most <= 3_680.0);
        if (7..20).contains(&zone.civil(s.start).hour) {
            assert!(h.params().days.free(zone.local_day(s.start)));
        }
    }
}

#[test]
fn a_working_day_follows_the_story() {
    // A Wednesday with school, and the days around it.
    let h = House::new(Params::of(Kind::Family, at("2026-11-18T18:00:00Z")));
    let zone = h.params().zone.clone();
    let near = |t: Option<i64>, hour: i64, minute: i64| {
        let c = zone.civil(t.unwrap());
        let m = i64::from(c.hour * 60 + c.minute);
        assert!((m - hour * 60 - minute).abs() <= 11, "{m} is not {hour}:{minute}");
    };
    let mut leaves = std::collections::HashSet::new();
    for d in 1..=14 {
        let t = at("2026-11-18T11:00:00Z") - d * DAY;
        let p = h.plan(t);
        assert_eq!(p.free, matches!(weekday(p.day), 0 | 6));
        near(p.dinner, 18, 30);
        if p.free {
            continue;
        }
        near(p.wake, 6, 30);
        near(p.breakfast, 6, 50);
        near(p.leave, 7, 35);
        near(p.noon, 13, 10);
        // On Fridays they watch the film together instead.
        match p.film {
            true => assert_eq!(p.story, None),
            false => near(p.story, 19, 45),
        }
        near(p.good_night, 22, 55);
        leaves.insert(p.leave.unwrap() % DAY);
        assert_eq!(p.film, p.weekday == 5);
        assert_eq!(p.out_at(Who::Mia, p.start + 10 * HOUR), Some(Place::School));
        assert_eq!(p.out_at(Who::Mark, p.start + 10 * HOUR), Some(Place::Work));
        assert_eq!(p.visits.iter().any(|v| v.who == Who::Tom), p.weekday == 4);
        // The school's hours, and nobody is late.
        let clock = |h: u32, m: u32| zone.at_day_time(p.day, h * 3600 + m * 60);
        for who in [Who::Mia, Who::Leo] {
            for t in [clock(8, 50), clock(12, 15), clock(15, 20)] {
                assert_eq!(p.out_at(who, t), Some(Place::School), "{p:?}");
            }
            assert_eq!(p.out_at(who, clock(8, 20)), None);
        }
        // Empty in the morning, on the Wednesdays Eva works at home only
        // while she takes the children there.
        let noon = p.noon.unwrap();
        let (from, to) = *p.empty.iter().find(|e| e.0 < noon).unwrap();
        assert!(from >= clock(8, 30), "{p:?}");
        match p.weekday {
            3 => assert!((to - from) < 32 * MINUTE, "{p:?}"),
            _ => assert_eq!(to, noon),
        }
        // At noon she is home, and at her desk until she fetches them.
        assert_eq!(p.out_at(Who::Eva, noon + HOUR), None);
        assert!(p.desk.iter().all(|d| p.out_at(Who::Eva, d.0).is_none()));
        assert!(
            p.desk.iter().any(|d| (d.0..d.1).contains(&clock(14, 30))),
            "{p:?}"
        );
    }
    assert!(leaves.len() > 5, "a different few minutes each day");
    // The last Sunday: Grandma for dinner.
    let sunday = h.plan(at("2026-11-15T12:00:00Z"));
    assert!(sunday.visits.iter().any(|v| v.who == Who::Vera));
    // The next Saturday: the cabin.
    let next = at("2026-11-21T12:00:00Z");
    assert_eq!(h.out_at(Who::Eva, next), Some(Place::Cabin));
}

/// Each falls asleep and gets up at their own time, the children long before
/// their parents, and nobody before midnight on New Year's Eve.
#[test]
fn each_sleeps_at_their_own_time() {
    use Who::{Eva, Leo, Mark, Mia};
    let made = at("2027-01-08T18:00:00Z");
    let p = Params::of(Kind::Family, made);
    let day = p.made_day();
    let clock = |d: i64, h: i64, m: i64| p.zone.at_day_time(d, (h * 3600 + m * 60) as u32);
    let (mut nights, mut before) = (0, plan::plan(&p, day - DAYS_BEHIND));
    for d in day - DAYS_BEHIND + 1..=day {
        let x = plan::plan(&p, d);
        let (_, month, date) = homesm_base::time::civil_from_days(d);
        let (eve, new_year) = ((month, date) == (12, 31), (month, date) == (1, 1));
        if let Some(night) = x.good_night.filter(|_| !eve) {
            let (leo, mia) = (x.sleeps_from(Leo).unwrap(), x.sleeps_from(Mia).unwrap());
            assert!(leo < mia && mia < night, "{x:?}");
            assert_eq!([Eva, Mark].map(|w| x.sleeps_from(w)), [Some(night); 2]);
            let from = if p.days.school(d + 1) {
                clock(d, 20, 17)
            } else {
                clock(d, 21, 17)
            };
            assert!(leo >= from, "{x:?}");
            if p.days.school(d + 1) {
                assert!(leo <= clock(d, 20, 23) && mia <= clock(d, 21, 7), "{x:?}");
            }
            // The house sleeps when the last of them does.
            assert!(!x.asleep_at(night - 1) && x.asleep_at(night));
            nights += 1;
        }
        if let Some(wake) = x.wake {
            let ups = [Mark, Eva, Leo, Mia].map(|w| x.up_from(w).unwrap());
            assert_eq!(ups[0], wake);
            assert!(
                ups.iter().all(|u| (wake..=x.breakfast.unwrap()).contains(u)),
                "{x:?}"
            );
        }
        if eve {
            assert!(x.sleeps.iter().all(|s| s.2 < x.end), "{x:?}");
            assert!(x.good_night.unwrap() > x.end && !x.asleep_at(x.end - 1));
        }
        if new_year {
            assert_eq!(x.up_till, before.good_night);
            assert!(!x.asleep_at(clock(d, 0, 5)) && x.asleep_at(clock(d, 0, 30)));
            assert!(!x.sleeps_at(Leo, clock(d, 0, 5)) && x.sleeps_at(Leo, clock(d, 0, 16)));
            assert!(!x.sleeps_at(Eva, clock(d, 0, 16)));
        }
        // Whoever sleeps at midnight slept a moment before, wherever it was.
        for w in Who::FAMILY
            .into_iter()
            .filter(|_| !new_year && !before.away && !x.away)
        {
            let there = [before.out_at(w, x.start - 1), x.out_at(w, x.start)] == [None; 2];
            if there {
                assert_eq!(before.sleeps_at(w, x.start - 1), x.sleeps_at(w, x.start), "{x:?}");
            }
        }
        before = x;
    }
    assert!(nights > 300, "{nights}");
}

/// The day before the making is told: Mark goes shopping after work, and on
/// the last Sunday Grandma rings before the door opens.
#[test]
fn the_days_the_story_tells_of() {
    for n in 0..14 {
        let p = Params::of(Kind::Family, at("2026-12-28T11:00:00Z") + n * DAY);
        let made = p.made_day();
        let clock = |d: i64, h: i64, m: i64| p.zone.at_day_time(d, (h * 3600 + m * 60) as u32);
        let x = plan::plan(&p, made - 1);
        if !x.free {
            assert_eq!(
                x.out_at(Who::Mark, clock(made - 1, 17, 30)),
                Some(Place::Town),
                "{x:?}"
            );
            assert_eq!(x.out_at(Who::Mark, clock(made - 1, 17, 9)), None);
            assert_eq!(x.out_at(Who::Mark, clock(made - 1, 18, 1)), None);
        }
        let sunday = (1..=7).map(|d| made - d).find(|d| weekday(*d) == 0).unwrap();
        let rings = clock(sunday, 16, 30);
        let x = plan::plan(&p, sunday);
        let came = x.visits.iter().find(|v| v.who == Who::Vera).unwrap().from;
        assert!((rings..=rings + 2 * MINUTE).contains(&came), "{x:?}");
    }
}

/// The weekends at the cabin the story tells of, for a making on each day of
/// the week, in winter and around the summer holiday.
#[test]
fn the_story_s_weekends_at_the_cabin() {
    for first in [
        "2026-12-28T11:00:00Z",
        "2026-09-28T11:00:00Z",
        "2027-08-23T11:00:00Z",
    ] {
        for n in 0..7 {
            let made = at(first) + n * DAY;
            let (ours, cabin) = (Params::of(Kind::Family, made), Params::of(Kind::Cabin, made));
            let day = ours.made_day();
            // The last Saturday before the day, and the next one after it.
            let last = (1..=7).map(|d| day - d).find(|d| weekday(*d) == 6).unwrap();
            let next = (1..=7).map(|d| day + d).find(|d| weekday(*d) == 6).unwrap();
            let told = [last - 28, last - 56, last - 84, next];
            for d in day - 120..=day + 7 {
                if weekday(d) != 6 {
                    continue;
                }
                let noon = ours.zone.at_day_time(d, 12 * 3600);
                let p = plan::plan(&ours, d);
                let there = p.out_at(Who::Eva, noon) == Some(Place::Cabin);
                let holiday = p.out_at(Who::Eva, noon) == Some(Place::Holiday);
                assert_eq!(there, told.contains(&d) && !holiday, "{first} +{n}: {}", d - day);
                // The cabin says the same.
                assert_eq!(!plan::plan(&cabin, d).away, there, "{first} +{n}: {}", d - day);
            }
            assert!(!plan::plan(&ours, day).away);
        }
    }
}

/// Nobody is in one place at midnight and in another a moment later, and
/// nobody is out in two places at once.
#[test]
fn nobody_jumps_at_midnight() {
    for n in 0..7 {
        for first in ["2026-12-28T11:00:00Z", "2027-08-02T11:00:00Z"] {
            for kind in [Kind::Family, Kind::Cabin, Kind::Flat] {
                let p = Params::of(kind, at(first) + n * DAY);
                let day = p.made_day();
                let mut before = plan::plan(&p, day - DAYS_BEHIND);
                for d in day - DAYS_BEHIND + 1..day + 20 {
                    let today = plan::plan(&p, d);
                    for w in Who::FAMILY {
                        let (a, b) = (before.out_at(w, today.start - 1), today.out_at(w, today.start));
                        // Home from the holiday, or straight to the cabin, overnight.
                        if a != Some(Place::Holiday) && b != Some(Place::Holiday) {
                            assert_eq!(a, b, "{kind:?} {} on day {}", w.name(), d - day);
                        }
                        let outs: Vec<&Out> = today.out.iter().filter(|o| o.who == w).collect();
                        assert!(outs.windows(2).all(|x| x[0].to <= x[1].from), "{outs:?}");
                    }
                    before = today;
                }
            }
        }
    }
}

/// At no moment of a year is a child at home without a grown-up in the
/// house, or out without one who is where they are, school apart.
#[test]
fn no_child_is_ever_alone() {
    use Place::{Grandma, School};
    for n in 0..7 {
        for first in ["2026-12-28T11:00:00Z", "2027-07-05T11:00:00Z"] {
            let made = at(first) + n * DAY;
            let (ours, flat) = (Params::of(Kind::Family, made), Params::of(Kind::Flat, made));
            let day = ours.made_day();
            for d in day - 366..=day + 14 {
                let p = plan::plan(&ours, d);
                let vera = plan::plan(&flat, d);
                // Every instant anything begins or ends, and the ones beside it.
                let mut times: Vec<i64> = [&p.out, &p.visits, &vera.out]
                    .into_iter()
                    .flatten()
                    .flat_map(|o| [o.from - 1, o.from, o.to - 1, o.to])
                    .chain([p.start])
                    .filter(|t| (p.start..p.end).contains(t))
                    .collect();
                times.sort_unstable();
                times.dedup();
                for t in times {
                    let visits = p.visits.iter().any(|o| (o.from..o.to).contains(&t));
                    let grown_up = [Who::Eva, Who::Mark].map(|w| p.out_at(w, t));
                    for child in [Who::Mia, Who::Leo] {
                        let cared_for = match p.out_at(child, t) {
                            None => visits || grown_up.contains(&None),
                            Some(School) => true,
                            Some(Grandma) => vera.out_at(Who::Vera, t).is_none(),
                            there => grown_up.contains(&there),
                        };
                        let c = ours.zone.civil(t);
                        assert!(
                            cared_for,
                            "{first} +{n}: {} is alone {} days from it at {}:{:02}:{:02}, {:?}",
                            child.name(),
                            d - day,
                            c.hour,
                            c.minute,
                            c.second,
                            p.out_at(child, t)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn days_off() {
    let day = |s: &str| at(&format!("{s}T00:00:00Z")).div_euclid(DAY);
    let s = Days::England;
    for free in [
        "2026-01-01",
        "2026-04-03",
        "2026-04-06",
        "2026-05-04",
        "2026-05-25",
        "2026-08-31",
        "2026-12-25",
        "2026-12-28",
        "2027-01-01",
        "2027-03-26",
        "2027-03-29",
        "2027-05-03",
        "2027-05-31",
        "2027-08-30",
        "2027-12-27",
        "2027-12-28",
        "2028-01-03",
        "2022-12-27",
    ] {
        assert!(s.free(day(free)) && !s.school(day(free)), "{free}");
    }
    for worked in [
        "2026-12-24",
        "2026-12-29",
        "2027-01-04",
        "2027-05-10",
        "2027-05-24",
        "2027-04-05",
        "2027-08-02",
        "2027-12-24",
        "2027-12-29",
        "2027-10-29",
    ] {
        assert!(!s.free(day(worked)), "{worked}");
    }
    for out in [
        "2026-12-30",
        "2026-07-22",
        "2026-09-01",
        "2027-02-17",
        "2027-04-05",
        "2026-10-28",
    ] {
        assert!(!s.school(day(out)), "{out}");
    }
    for in_school in [
        "2026-11-18",
        "2026-07-15",
        "2026-09-02",
        "2027-01-05",
        "2027-04-12",
    ] {
        assert!(s.school(day(in_school)), "{in_school}");
    }
    let day = |s: &str| at(s).div_euclid(DAY);
    let l = Days::Listed {
        off: vec![day("2026-11-17T00:00:00Z")],
        no_school: vec![day("2026-11-18T00:00:00Z")],
    };
    assert!(l.free(day("2026-11-17T00:00:00Z")) && !l.free(day("2026-11-18T00:00:00Z")));
    assert!(!l.school(day("2026-11-18T00:00:00Z")) && l.school(day("2026-11-19T00:00:00Z")));
    assert!(Days::Weekends.school(day("2026-12-30T00:00:00Z")));
}

#[test]
fn the_other_homes_use_little() {
    let now = at(MADE[0]);
    for (kind, from, to) in [
        (Kind::Flat, 600.0, 1_600.0),
        (Kind::Cabin, 900.0, 5_000.0),
        (Kind::Studio, 700.0, 2_200.0),
    ] {
        let h = House::new(Params::of(kind, now));
        let year = (h.total(What::Home, now) - h.total(What::Home, now - 365 * DAY)) / 1000.0;
        println!("{kind:?} {year:.0} kWh");
        assert!((from..to).contains(&year), "{kind:?} {year}");
        assert_eq!(h.total(What::GridOut, now), 0.0);
        assert_eq!(h.total(What::GridIn, now), h.total(What::Home, now));
    }
}

#[test]
fn the_story_s_own_moments() {
    let h = house(MADE[0]);
    let p = h.params();
    let off = p.amplifier_until().unwrap();
    assert_eq!(h.at(off - MINUTE).get(What::Amplifier), 18.0);
    assert_eq!(h.at(off + MINUTE).get(What::Amplifier), 0.0);
    let leak = p.leak_at();
    let runs = h.runs(leak, leak + MINUTE);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (runs[0].what, runs[0].end - runs[0].start),
        (What::Washer, 22 * MINUTE)
    );
    // The laundry waits for the sun.
    let all = h.runs(at(MADE[0]) - 365 * DAY, at(MADE[0]));
    let of = |w: What| all.iter().filter(|r| r.what == w).count();
    println!(
        "{} {} {}",
        of(What::Washer),
        of(What::Dryer),
        of(What::Dishwasher)
    );
    assert!((150..260).contains(&of(What::Washer)) && of(What::Dryer) < of(What::Washer));
}

/// Not a check of speed: prints what a year costs, for a release build.
#[test]
fn a_year_of_hours() {
    let t0 = std::time::Instant::now();
    let h = house(MADE[0]);
    let made = t0.elapsed();
    let now = at(MADE[0]);
    let mut sum = 0.0;
    let t0 = std::time::Instant::now();
    for n in 0..365 * 24 {
        sum += h.hour(now - 365 * DAY + n * HOUR).sums.get(What::Home);
    }
    let hours = t0.elapsed();
    let t0 = std::time::Instant::now();
    for n in 0..1000 {
        sum += h.at(now + n).get(What::Home);
    }
    println!(
        "made in {made:?}, a year of hours {hours:?}, one now {:?}",
        t0.elapsed() / 1000
    );
    assert!(sum > 0.0);
}

/// From the end of May to the middle of September no room is heated, in the
/// house and in the cabin; the hot water goes on.
#[test]
fn the_heating_rests_in_the_warm_months() {
    for (kind, heats) in [(Kind::Family, What::HeatRooms), (Kind::Cabin, What::Heaters)] {
        let h = House::new(Params::of(kind, at(MADE[0])));
        let from = at("2026-05-25T00:00:00Z");
        let summer = |w: What| h.total(w, from + 110 * DAY) - h.total(w, from);
        assert_eq!(summer(heats), 0.0, "{kind:?}");
        assert!((0..110).all(|d| !h.heats(from + d * DAY)));
        assert!((0..110).all(|d| (19.5..25.5).contains(&h.unheated(from + d * DAY))));
        if kind == Kind::Family {
            assert!(summer(What::Heat) > 100_000.0, "{}", summer(What::Heat));
        }
        let winter = at("2026-01-05T00:00:00Z");
        assert!((0..28).all(|d| h.heats(winter + d * DAY)));
    }
}

/// A house that holds more days says the same.
#[test]
fn held_days_say_the_same() {
    let (one, many) = (house(MADE[0]), house(MADE[0]).holding(3));
    let from = at("2026-03-01T07:20:00Z");
    for n in [0, 1, 2, 5, 1, 2, 0, 3, 4, 3] {
        let t = from + n * DAY;
        assert_eq!(one.at(t).powers, many.at(t).powers);
        assert_eq!(one.total(What::Home, t), many.total(What::Home, t));
    }
    assert!(many.lock().days.len() <= 3);
}

/// What is drawn from the grid costs a kilowatt-hour, by night and by day.
/// A house that begins `days` before the day it was made on: its last weeks
/// are those of the whole one, but for what it was handed on its first day.
fn short(params: Params, days: i64) -> House {
    let carry = Carry {
        battery: 2_000.0,
        car: 3_000.0,
        wash: 0.6,
        dishes: 0.5,
        charge: None,
    };
    let h = House {
        first: params.made_day() - days,
        holds: 2,
        plans: Mutex::new(Vec::new()),
        state: Mutex::new(State {
            before: vec![([0; COUNT], carry)],
            sessions: Vec::new(),
            runs: Vec::new(),
            days: Vec::new(),
        }),
        params,
    };
    h.reach(&mut h.lock(), days as usize);
    h
}

/// From when on a day far above usual is an alert, in percent, as the
/// family set it in demo/energy.json: twice a usual day.
const FAR_ABOVE: f64 = 100.0;

/// Whatever day of a year the house is made on, no hour of that day from
/// 10:00 on is far above usual, as the core works it out: what the house
/// used so far against the median of the same weekday in the six weeks
/// before, without the days it stood empty.
#[test]
fn the_day_it_was_made_on_is_never_far_above_usual() {
    const MOST: f64 = 0.95 * FAR_ABOVE;
    let first = homesm_base::time::days_from_civil(2026, 12, 1);
    let hands = std::thread::available_parallelism().map_or(4, |n| n.get().min(12)) as i64;
    let worst: Vec<(f64, i64, i64)> = std::thread::scope(|s| {
        let all: Vec<_> = (0..hands)
            .map(|n| {
                s.spawn(move || {
                    let z = TimeZone::named("Europe/London").unwrap();
                    let mut worst = (0.0, 0, 0);
                    for day in (first + n..first + 365).step_by(hands as usize) {
                        let h = short(Params::of(Kind::Family, z.at_day_time(day, 12 * 3600)), 43);
                        let hours = 10..24;
                        let used = |d: i64| -> Vec<f64> {
                            let start = h.total(What::Home, z.at_day_time(d, 0));
                            hours
                                .clone()
                                .map(|c| h.total(What::Home, z.at_day_time(d, c * 3600)) - start)
                                .collect()
                        };
                        let before: Vec<Vec<f64>> = (1..=6)
                            .map(|w| day - 7 * w)
                            .filter(|d| !h.plan(z.at_day_time(*d, 12 * 3600)).away)
                            .map(used)
                            .collect();
                        for (i, today) in used(day).into_iter().enumerate() {
                            let mut usual: Vec<f64> = before.iter().map(|b| b[i]).collect();
                            usual.sort_by(f64::total_cmp);
                            let n = usual.len();
                            if n < 2 {
                                continue;
                            }
                            let usual = (usual[(n - 1) / 2] + usual[n / 2]) / 2.0;
                            let above = (today / usual - 1.0) * 100.0;
                            if usual >= 1_000.0 && above > worst.0 {
                                worst = (above, day, 10 + i as i64);
                            }
                        }
                    }
                    worst
                })
            })
            .collect();
        all.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let (above, day, hour) = worst.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    let date = homesm_base::time::civil_from_days(day);
    println!("at most {above:.0} % above usual: {date:?} at {hour}:00");
    assert!(above > 20.0, "nothing was compared");
    assert!(above < MOST, "{above:.0} % on {date:?} at {hour}:00");
}

/// The grid's power is cleaner in July than in January, and on a clear day
/// than on a dark one of the same weeks; what is renewable is part of what
/// is fossil-free, and moves with no jump.
#[test]
fn the_grid_is_cleaner_with_the_sun() {
    let z = TimeZone::named("Europe/London").unwrap();
    let made = parse_rfc3339("2026-12-30T14:55:00+00:00").unwrap();
    let h = House::new(Params::of(Kind::Family, made));
    // Of each day its noon hours' mean, its whole mean, and how clear it was.
    let days = |from: (u32, u32), n: i64| -> Vec<(f64, f64, f64)> {
        let first = homesm_base::time::days_from_civil(2026, from.0, from.1);
        (first..first + n)
            .map(|d| {
                let at = |hour: u32| h.grid_mix(z.at_day_time(d, hour * 3600)).fossil_free;
                let noon = (10..15).map(at).sum::<f64>() / 5.0;
                let sun = (10..15)
                    .map(|c| h.weather(z.at_day_time(d, c * 3600)).sun)
                    .sum::<f64>();
                (noon, (0..24).map(at).sum::<f64>() / 24.0, sun)
            })
            .collect()
    };
    let (january, july) = (days((1, 5), 28), days((7, 1), 28));
    let mean = |v: &[(f64, f64, f64)]| v.iter().map(|d| d.1).sum::<f64>() / v.len() as f64;
    println!(
        "the grid: January {:.0} %, July {:.0} %",
        mean(&january),
        mean(&july)
    );
    assert!((48.0..62.0).contains(&mean(&january)));
    assert!((62.0..78.0).contains(&mean(&july)));
    for mut month in [january, july] {
        month.sort_by(|a, b| a.2.total_cmp(&b.2));
        let (dark, clear) = (&month[..7], &month[21..]);
        let noon = |v: &[(f64, f64, f64)]| v.iter().map(|d| d.0).sum::<f64>() / v.len() as f64;
        println!("noon: dark {:.0} %, clear {:.0} %", noon(dark), noon(clear));
        assert!(noon(clear) > noon(dark) + 5.0);
        assert!(mean(clear) > mean(dark));
    }
    let from = parse_rfc3339("2026-01-01T00:00:00+00:00").unwrap();
    let mut last = h.grid_mix(from);
    for t in (from..from + 360 * DAY).step_by(15 * MINUTE as usize) {
        let m = h.grid_mix(t);
        assert!(m.renewable > 10.0 && m.fossil_free > m.renewable && m.fossil_free <= 97.0);
        assert!((15.0..330.0).contains(&m.intensity), "{m:?}");
        assert!(
            (m.fossil_free - last.fossil_free).abs() < 14.0,
            "{m:?} after {last:?}"
        );
        last = m;
    }
}

/// The rooms people sit in are lit from dark to bed, by whoever is there,
/// on every day of a year; and in nobody's absence, and never by day.
#[test]
fn nobody_sits_in_the_dark() {
    for made in MADE {
        for kind in [Kind::Family, Kind::Flat, Kind::Cabin] {
            let h = House::new(Params::of(kind, at(made)));
            let p = h.params();
            let living: &[Who] = match kind {
                Kind::Flat => &[Who::Vera],
                _ => &Who::FAMILY,
            };
            let height = |t: i64| homesm_base::sun::elevation(t, p.latitude, p.longitude);
            let (mut looked, mut dark) = (0, 0);
            for day in p.made_day() - 366..=p.made_day() + 7 {
                let plan = h.plan(p.zone.at_day_time(day, 12 * 3600));
                let there = |w: Who, t: i64| plan.out_at(w, t).is_none();
                for l in &plan.lit {
                    let says = format!(
                        "{kind:?} {l:?} {} {}",
                        format_rfc3339(l.from),
                        format_rfc3339(l.to)
                    );
                    assert!(there(l.who, l.from) && !plan.sleeps_at(l.who, l.from), "{says}");
                    if let Ends::Hand(w) = l.ends {
                        assert!(there(w, l.to - 1), "{says}");
                    }
                    let mut t = l.from;
                    while t < l.to {
                        assert!(living.iter().any(|w| there(*w, t)), "{says}");
                        t += MINUTE;
                    }
                    assert!(l.to - l.from >= 2 * MINUTE, "{says}");
                    assert!(l.lamp == Lamp::Desk || height(l.from) < 3.0, "{says}");
                    // In summer nothing before the television, but at a desk.
                    let month = homesm_base::time::civil_from_days(day).1;
                    if kind == Kind::Family && matches!(month, 6 | 7) && l.lamp != Lamp::Desk {
                        assert!(plan.tv.is_none_or(|(tv, _)| l.from >= tv), "{says}");
                    }
                }
                for lamp in Lamp::ALL {
                    let all: Vec<&Lit> = plan.lit(lamp).collect();
                    assert!(all.windows(2).all(|w| w[0].to < w[1].from), "{all:?}");
                }
                // From twenty minutes after sunset until they go to bed.
                // Grandma is in her bathroom before it.
                let washes = if kind == Kind::Flat { 16 * MINUTE } else { 0 };
                let bed = plan.good_night.unwrap_or(plan.end).min(plan.end) - washes;
                let mut t = plan.start + 15 * HOUR;
                while t < bed {
                    let long =
                        |w: &Who| there(*w, t) && there(*w, t - 4 * MINUTE) && there(*w, t + 2 * MINUTE);
                    // The sun is well below the horizon.
                    if height(t) < -4.0 && living.iter().any(long) {
                        // They sit in the dusk of a summer's evening for a while.
                        let tv = plan.tv.is_some_and(|(a, b)| {
                            let dusk = if height(a) > -10.0 { HOUR } else { 6 * MINUTE };
                            (a - dusk..b + 6 * MINUTE).contains(&t)
                        });
                        let on = plan.lit.iter().any(|l| (l.from..l.to).contains(&t));
                        looked += 1;
                        dark += i32::from(!on && !tv);
                        assert!(on || tv, "{kind:?} in the dark at {} {plan:?}", format_rfc3339(t));
                    }
                    t += 2 * MINUTE;
                }
            }
            assert!(looked > 1_000 && dark == 0, "{kind:?} {looked}");
        }
    }
}

/// Not a check: what a year of each place's weather comes to.
#[test]
#[ignore = "prints"]
fn print_the_climate() {
    for kind in [Kind::Family, Kind::Cabin] {
        let h = House::new(Params::of(kind, at("2026-12-30T10:00:00Z")));
        for m in 1..=12 {
            let from = homesm_base::time::days_from_civil(2026, m, 1) * DAY;
            let to = from + i64::from(homesm_base::time::days_in_month(2026, m)) * DAY;
            let v: Vec<Weather> = (0..(to - from) / HOUR)
                .map(|n| h.weather(from + n * HOUR))
                .collect();
            let mean = |f: fn(&Weather) -> f64| v.iter().map(f).sum::<f64>() / v.len() as f64;
            let most = v.iter().map(|w| w.outdoor).fold(f64::MIN, f64::max);
            let least = v.iter().map(|w| w.outdoor).fold(f64::MAX, f64::min);
            println!(
                "{kind:?} {m:2}: {:5.1} °C ({least:.1} to {most:.1}), cloud {:.0}, rain {:.0} mm in {} h, snow {} h, sun {:.0} kWh, wind {:.1} to {:.1}, fog-like {}",
                mean(|w| w.outdoor),
                mean(|w| w.cloud),
                v.iter().map(|w| w.rain).sum::<f64>(),
                v.iter().filter(|w| w.rain >= 0.05).count(),
                v.iter().filter(|w| w.rain >= 0.05 && w.outdoor < 0.8).count(),
                v.iter().map(|w| w.sun).sum::<f64>() / 1000.0,
                mean(|w| w.wind),
                v.iter().map(|w| w.wind).fold(0.0, f64::max),
                v.iter()
                    .filter(|w| w.cloud > 84.0 && w.humidity > 95.0 && w.wind < 1.6 && w.rain < 0.05)
                    .count(),
            );
        }
    }
}
