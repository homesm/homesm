//! What a home's doors, lamps, blinds and players did: each value's spans on
//! each day, put in one row of changes, each with what caused it, which ends
//! in what the device says now.

use homesm_base::Data;
use homesm_base::time::{HOUR, MINUTE, SECOND};
use homesm_house::{House, Who};

use super::format::Track;
use super::numbers::Days;
use super::passing::Passing;
use super::times::{chance, number_of};

/// What caused a change, by the names of the story.
#[derive(Debug, Clone, PartialEq)]
pub enum By {
    Person(Who),
    /// A person by their kept name, `rule:<id>` or `scene:<id>`.
    Named(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub t: i64,
    pub is: Data,
    pub by: Option<By>,
    /// It has its entry in the activity log: the story made it.
    pub made: bool,
    /// Until when what the story made of it holds, whatever the device's own
    /// plan says.
    pub holds: Option<i64>,
    /// The story said it again: it was so already, by what the story made of
    /// it before. Its entry goes.
    pub again: bool,
}

impl Change {
    /// A change of the day's own that nobody is named for.
    pub fn at(t: i64, is: Data) -> Change {
        Change {
            t,
            is,
            by: None,
            made: false,
            holds: None,
            again: false,
        }
    }
}

struct Piece {
    from: i64,
    to: i64,
    is: Data,
    by: Option<By>,
    end_by: Option<By>,
    then: Option<(Data, i64)>,
}

fn by(text: Option<&str>, who: Option<Who>) -> Option<By> {
    match text? {
        "who" => who.map(By::Person),
        name => Some(By::Named(name.to_owned())),
    }
}

/// The changes of a track over the days of `days`, before `until`, oldest
/// first: the first of them says what it was when the days began.
pub fn changes(track: &Track, days: &Days, name: &str, until: i64) -> Result<Vec<Change>, String> {
    let of = number_of(name);
    let mut pieces: Vec<Piece> = Vec::new();
    for day in days.all() {
        let mut of_day = Vec::new();
        for (i, w) in track.when.iter().enumerate() {
            let is =
                w.is.as_ref()
                    .or(track.is.as_ref())
                    .ok_or("a span says neither here nor for the whole track what it is")?;
            for s in days.home.spans(w, day, of ^ (i as u64 + 1))? {
                of_day.push(Piece {
                    from: s.from,
                    to: s.to,
                    is: is.clone(),
                    by: by(w.by.as_deref(), s.who),
                    end_by: by(w.end_by.as_deref().or(w.by.as_deref()), s.ends.or(s.who)),
                    then: w.then.clone().map(|(x, m)| (x, (m * 60_000.0) as i64)),
                });
            }
        }
        of_day.sort_by_key(|p| p.from);
        for p in of_day {
            match pieces.last_mut() {
                // It goes on, or a new state takes the place of the one before.
                Some(last) if p.from <= last.to && last.is == p.is => {
                    if p.to > last.to {
                        last.to = p.to;
                        last.end_by = p.end_by;
                        last.then = p.then;
                    }
                }
                Some(last) if p.from < last.to => {
                    last.to = p.from;
                    last.then = None;
                    pieces.push(p);
                }
                _ => pieces.push(p),
            }
        }
    }
    let begins = days.all().first().map_or(until, |d| d.plan.start);
    let mut out = vec![Change::at(begins, track.rest.clone())];
    let mut add = |t: i64, is: Data, by: Option<By>| {
        // The first one stands at the beginning whatever it is.
        if t < until && out.last().is_none_or(|l| l.is != is) {
            if out.len() == 1 && t <= begins {
                out[0].is = is;
            } else {
                out.push(Change {
                    by,
                    ..Change::at(t, is)
                });
            }
        }
    };
    let next: Vec<i64> = pieces.iter().skip(1).map(|p| p.from).chain([i64::MAX]).collect();
    for (p, next) in pieces.into_iter().zip(next) {
        add(p.from, p.is, p.by);
        if next <= p.to {
            continue;
        }
        match p.then {
            Some((is, ms)) => {
                add(p.to, is, None);
                if next > p.to + ms {
                    add(p.to + ms, track.rest.clone(), None);
                }
            }
            None => add(p.to, track.rest.clone(), p.end_by),
        }
    }
    Ok(out)
}

/// How far apart what the story made and what the day has for it may be to
/// be one and the same change.
pub const SAME: i64 = 50 * MINUTE;
/// How long a state someone made stays when the day has no other end for it.
/// What was switched off while the day had it on stays off until the day's
/// next change, and nothing goes on or opens by itself in the night.
const STAYS: i64 = 2 * HOUR;
/// How long something was otherwise before the story changed it back.
const OTHERWISE: i64 = 35 * MINUTE;
/// How long a blind takes, one with the other.
const MOVES: i64 = 20 * SECOND;

/// A change the story made at one of its moments.
#[derive(Debug, Clone, PartialEq)]
pub struct Made {
    pub t: i64,
    pub is: Data,
    /// What made it, as the file names it: `rule:hall_light_on`.
    pub by: String,
    pub ends: Ends,
}

/// What becomes of a change the story made.
#[derive(Debug, Clone, Copy)]
pub enum Ends {
    /// It holds until the day changes it, or for [`STAYS`].
    Holds,
    /// It is a state on the way to another.
    Passes(&'static Passing),
    /// It is over after so long, as something said through a speaker.
    After(i64),
}

impl PartialEq for Ends {
    fn eq(&self, other: &Ends) -> bool {
        match (self, other) {
            (Ends::Holds, Ends::Holds) => true,
            (Ends::Passes(a), Ends::Passes(b)) => std::ptr::eq(*a, *b),
            (Ends::After(a), Ends::After(b)) => a == b,
            _ => false,
        }
    }
}

/// Off, shut or quiet: what a thing may go back to at any hour.
fn quiet(d: &Data) -> bool {
    const QUIET: [&str; 7] = ["off", "idle", "stopped", "paused", "locked", "docked", "standby"];
    match d {
        Data::Bool(b) => !b,
        Data::Text(t) => QUIET.contains(&t.as_str()),
        _ => false,
    }
}

/// What a thing's day is like besides its changes.
pub struct Usual<'a> {
    /// What it is when nothing is on.
    pub rest: &'a Data,
    /// Whose nights it has.
    pub house: Option<&'a House>,
}

impl Usual<'_> {
    /// When they get up, for a time of the night: from "Good night" on. A
    /// studio's night lasts over the days it is shut.
    fn morning(&self, t: i64) -> Option<i64> {
        const NIGHT_DAYS: usize = 7;
        let house = self.house?;
        let mut plan = house.planned(t);
        if let Some(up) = plan.wake.filter(|_| plan.good_night.is_none_or(|bed| t < bed)) {
            return (t < up && plan.up_till.is_none_or(|late| t >= late)).then_some(up);
        }
        if plan.good_night.is_some_and(|bed| t < bed) {
            return None;
        }
        for _ in 0..NIGHT_DAYS {
            // The day after begins at the end of this one.
            plan = house.planned(plan.end);
            if plan.wake.is_some() {
                return plan.wake;
            }
        }
        None
    }

    /// When what the story made `is` at `t` goes back to what the day has,
    /// `then`; none when it stays until the day's next change.
    fn back(&self, t: i64, is: &Data, then: &Data) -> Option<i64> {
        let back = t + STAYS;
        if quiet(then) {
            Some(back)
        } else if quiet(is) && then != self.rest {
            None
        } else {
            Some(self.morning(back).map_or(back, |up| up + GETS_UP))
        }
    }
}

/// How long after they got up a thing is as it is by day.
const GETS_UP: i64 = 7 * MINUTE;

/// Puts what the story made at its moments (`made`, oldest first) into a row
/// of the day's changes. Where the day has the same change about then, the
/// story's takes its place; otherwise it holds until the day changes it, or
/// for [`STAYS`], and what the day did before is what comes again. A state
/// that passes gives way to its settled one after its own time. What would
/// come after `until` has not come: the row ends with what holds then. The
/// day may go on for [`SAME`] after it, so that what the story made just
/// before now is known for the day's own that is still to come.
pub fn with_made(day: Vec<Change>, made: &[Made], until: i64, usual: &Usual) -> Vec<Change> {
    let Some(first) = day.first().cloned() else {
        return day;
    };
    let made: Vec<&Made> = made.iter().filter(|m| m.t > first.t).collect();
    if made.is_empty() {
        return day.into_iter().filter(|c| c.t <= until).collect();
    }
    let mut own: Vec<Option<Change>> = day.iter().cloned().map(Some).collect();
    // When each of the day's changes came about, by the story or by itself.
    let mut came: Vec<Option<i64>> = day.iter().map(|c| Some(c.t)).collect();
    let mut all: Vec<Change> = Vec::with_capacity(day.len() + made.len());
    // What ends something the story made, and since when: it gives way to
    // whatever comes sooner.
    let mut ends: Vec<(i64, Change)> = Vec::new();
    for (n, m) in made.iter().enumerate() {
        // The day's own change that this one is, or that this one leads to.
        let is_it = |c: &Change| match m.ends {
            Ends::Holds => c.is == m.is,
            Ends::Passes(p) => p.after(&c.is),
            Ends::After(_) => c.is == m.is && matches!(&c.by, Some(By::Named(by)) if *by == m.by),
        };
        let near = own
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, c)| c.as_ref().filter(|c| is_it(c)).map(|c| (i, (c.t - m.t).abs())))
            .filter(|(_, far)| *far <= SAME)
            .min_by_key(|(_, far)| *far);
        let at = near.map(|(i, _)| i);
        let near = at.and_then(|i| own[i].take());
        if let Some(c) = &near {
            // What the day had in between, before its own change came, would
            // undo it.
            let between = c.t.min(m.t)..=c.t.max(m.t);
            for (c, came) in own.iter_mut().zip(&mut came).skip(1) {
                if c.as_ref().is_some_and(|c| between.contains(&c.t)) {
                    (*c, *came) = (None, None);
                }
            }
        }
        if let Some(came) = at.and_then(|i| came.get_mut(i)) {
            *came = Some(m.t);
        }
        let then = day
            .iter()
            .zip(&came)
            .rev()
            .find(|(_, came)| came.is_some_and(|t| t <= m.t))
            .map_or(&first.is, |(c, _)| &c.is);
        let back = |t: i64| Change::at(t, then.clone());
        let held = Some(m.t + STAYS);
        match (m.ends, near) {
            (Ends::Passes(p), near) => {
                let t = m.t + p.ms();
                let settled = match &near {
                    Some(c) => c.is.clone(),
                    None if p.after(then) => then.clone(),
                    None => p.usual(),
                };
                if near.is_none() && settled != *then {
                    ends.extend(usual.back(m.t, &settled, then).map(|t| (m.t, back(t))));
                }
                // The story itself may have gone on before.
                if made.get(n + 1).is_none_or(|next| next.t > t) && t <= until {
                    all.push(Change {
                        by: near.and_then(|c| c.by),
                        holds: held,
                        ..Change::at(t, settled)
                    });
                }
            }
            (Ends::Holds, None) if *then != m.is => {
                ends.extend(usual.back(m.t, &m.is, then).map(|t| (m.t, back(t))));
            }
            (Ends::After(ms), None) if *then != m.is => ends.push((m.t, back(m.t + ms))),
            _ => {}
        }
        all.push(Change {
            made: true,
            by: Some(By::Named(m.by.clone())),
            holds: held.filter(|_| matches!(m.ends, Ends::Holds)),
            ..Change::at(m.t, m.is.clone())
        });
    }
    let sooner: Vec<i64> = made
        .iter()
        .map(|m| m.t)
        .chain(own.iter().flatten().map(|c| c.t))
        .collect();
    all.extend(
        ends.into_iter()
            .filter(|(from, c)| c.t <= until && !sooner.iter().any(|t| (from + 1..=c.t).contains(t)))
            .map(|(_, c)| c),
    );
    all.extend(own.into_iter().flatten().filter(|c| c.t <= until));
    all.sort_by_key(|c| c.t);
    let mut out: Vec<Change> = Vec::with_capacity(all.len());
    for c in all {
        let begins = out.len() <= 1;
        let Some(last) = out.last_mut().filter(|l| l.is == c.is) else {
            out.push(c);
            continue;
        };
        // An entry of the story's stays, and says a change: what the day had
        // shortly before gives way to it, or it was otherwise for a while.
        if c.made {
            let since = c.t - last.t;
            let otherwise = c.t - (since / 2).min(OTHERWISE);
            let gives_way = !begins && since <= STAYS;
            // Nothing goes on in the night only to be switched off again.
            let asleep = !gives_way && usual.morning(c.t).is_some();
            if last.made || last.again || asleep {
                out.push(Change {
                    again: true,
                    made: false,
                    ..c
                });
                continue;
            }
            if gives_way {
                out.pop();
            } else if let Some(is) = other(&out, &c.is) {
                let up = usual.morning(otherwise);
                out.push(Change::at(up.map_or(otherwise, |up| up + (c.t - up) / 3), is));
            }
            out.push(c);
        }
    }
    out
}

/// What something was before it was `is`, by its row or as on is to off.
fn other(row: &[Change], is: &Data) -> Option<Data> {
    let was = row.iter().rev().map(|c| &c.is).find(|x| *x != is).cloned();
    was.or_else(|| is.as_bool().map(|b| Data::Bool(!b)))
}

/// A blind's position as its story has it: where something of the story moved
/// it about then, that is when, and its entry is there.
pub fn moved_when(all: &mut [Change], made: &[Made]) {
    for m in made {
        let near = (1..all.len())
            .filter(|i| !all[*i].made && way(&all[i - 1].is, &all[*i].is) == m.is.as_str())
            .map(|i| (i, (all[i].t - m.t).abs()))
            .filter(|(_, far)| *far <= SAME)
            .min_by_key(|(_, far)| *far);
        if let Some((i, _)) = near {
            all[i].t = m.t;
            all[i].made = true;
        }
    }
    all.sort_by_key(|c| c.t);
}

/// Which way a blind goes from one position to another.
fn way(from: &Data, to: &Data) -> Option<&'static str> {
    let (a, b) = (from.as_f64()?, to.as_f64()?);
    (a != b).then_some(if b > a { "opening" } else { "closing" })
}

/// How a blind moved, from its positions and what the story made of it: it
/// opens or closes, and stops, unless it is still on its way at `until`.
pub fn moving(positions: &[Change], made: &[Made], until: i64) -> Vec<Change> {
    let still = |t: i64| Change::at(t, Data::Text("stopped".into()));
    let Some(first) = positions.first() else {
        return Vec::new();
    };
    let mut goes: Vec<Change> = positions
        .windows(2)
        .filter_map(|w| {
            Some(Change {
                is: Data::Text(way(&w[0].is, &w[1].is)?.into()),
                ..w[1].clone()
            })
        })
        .collect();
    for m in made {
        if m.is.as_str() != Some("stopped") && !goes.iter().any(|g| g.made && g.t == m.t) {
            goes.push(Change {
                made: true,
                ..Change::at(m.t, m.is.clone())
            });
        }
    }
    goes.sort_by_key(|c| c.t);
    let mut out = vec![still(first.t)];
    for (i, g) in goes.iter().enumerate() {
        let next = goes.get(i + 1).map_or(i64::MAX, |n| n.t);
        out.push(g.clone());
        if next > g.t + MOVES && g.t + MOVES <= until {
            out.push(still(g.t + MOVES));
        }
    }
    out
}

/// A group of things that are on or off: on while any of them is, by what
/// switched the one that made the difference.
pub fn any(of: &[Vec<Change>]) -> Vec<Change> {
    let mut times: Vec<i64> = of.iter().flatten().map(|c| c.t).collect();
    times.sort_unstable();
    times.dedup();
    let on = |t: i64| {
        of.iter().any(|all| {
            all.iter()
                .rev()
                .find(|c| c.t <= t)
                .is_some_and(|c| c.is == Data::Bool(true))
        })
    };
    let mut out: Vec<Change> = Vec::new();
    for t in times {
        let is = Data::Bool(on(t));
        if out.last().is_none_or(|l| l.is != is) {
            let made = |c: &&Change| c.t == t && c.is == is;
            out.push(Change {
                by: of.iter().flatten().find(made).and_then(|c| c.by.clone()),
                ..Change::at(t, is)
            });
        }
    }
    out
}

/// Leads a row of changes to what the device says now: where the day's plan
/// says something else, someone changed it a little while ago. Answers since
/// when it is so, where its changes tell it.
pub fn lead(all: &mut Vec<Change>, now_is: &Data, name: &str, until: i64) -> Option<i64> {
    let last = all.last()?;
    if last.is != *now_is {
        let ago = MINUTE * 4 + (chance(number_of(name), until / HOUR, 0) * 22.0 * MINUTE as f64) as i64;
        let t = (until - ago).max(last.t + (until - last.t) / 2);
        all.push(Change::at(t, now_is.clone()));
    }
    (all.len() > 1).then(|| all.last().map(|c| c.t)).flatten()
}

/// The hours a part was on, from its changes: for each hour from `from` to
/// `to`, both whole hours, that it was on in, the share of it.
pub fn hours_on(all: &[Change], from: i64, to: i64) -> Vec<(i64, f64)> {
    let mut out: Vec<(i64, f64)> = Vec::new();
    for (i, c) in all.iter().enumerate() {
        if c.is != Data::Bool(true) {
            continue;
        }
        let end = all.get(i + 1).map_or(to, |n| n.t).min(to);
        let mut t = c.t.max(from);
        while t < end {
            let hour = t - t.rem_euclid(HOUR);
            let stop = (hour + HOUR).min(end);
            let share = (stop - t) as f64 / HOUR as f64;
            match out.last_mut() {
                Some(l) if l.0 == hour => l.1 += share,
                _ => out.push((hour, share)),
            }
            t = stop;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: i64, on: bool) -> Change {
        Change::at(t * MINUTE, Data::Bool(on))
    }

    fn made(t: i64, is: Data, ends: Ends) -> Made {
        Made {
            t: t * MINUTE,
            is,
            by: "rule:one".into(),
            ends,
        }
    }

    /// Everything has come: the day is over.
    const OVER: i64 = 2_000 * MINUTE;

    /// A thing that rests as its days begin, in a home where nobody sleeps.
    fn usual(day: &[Change]) -> Usual<'_> {
        Usual {
            rest: &day[0].is,
            house: None,
        }
    }

    fn told(day: &[Change], made: &[(i64, bool)]) -> Vec<(i64, bool, bool)> {
        let made: Vec<Made> = made
            .iter()
            .map(|(t, on)| super::tests::made(*t, Data::Bool(*on), Ends::Holds))
            .collect();
        with_made(day.to_vec(), &made, OVER, &usual(day))
            .into_iter()
            .map(|c| (c.t / MINUTE, c.is == Data::Bool(true), c.made))
            .collect()
    }

    #[test]
    fn what_the_story_made_takes_the_place_of_the_days_own() {
        let day = [
            at(0, false),
            at(400, true),
            at(460, false),
            at(1100, true),
            at(1300, false),
        ];
        // The rule's run, a little sooner than the day has it: one change.
        assert_eq!(
            told(&day, &[(390, true)]),
            [
                (0, false, false),
                (390, true, true),
                (460, false, false),
                (1100, true, false),
                (1300, false, false)
            ]
        );
        // Later than the day's: nothing before it.
        assert_eq!(
            told(&day, &[(425, true), (1310, false)]),
            [
                (0, false, false),
                (425, true, true),
                (460, false, false),
                (1100, true, false),
                (1310, false, true)
            ]
        );
    }

    #[test]
    fn a_change_of_the_storys_is_one() {
        // Switched off an hour and a half after the day has it: only then.
        let day = [at(0, false), at(400, true), at(460, false)];
        assert_eq!(
            told(&day, &[(550, false)]),
            [(0, false, false), (400, true, false), (550, false, true)]
        );
        // Long off as the story switches it off: it was on for a while.
        assert_eq!(
            told(&day, &[(900, false)]),
            [
                (0, false, false),
                (400, true, false),
                (460, false, false),
                (865, true, false),
                (900, false, true)
            ]
        );
    }

    #[test]
    fn what_the_day_does_not_know_ends_by_itself() {
        let day = [at(0, false), at(1100, true), at(1300, false)];
        assert_eq!(
            told(&day, &[(600, true)]),
            [
                (0, false, false),
                (600, true, true),
                (720, false, false),
                (1100, true, false),
                (1300, false, false)
            ]
        );
        // Switched off by the story later: that is its end.
        assert_eq!(
            told(&day, &[(600, true), (640, false)]),
            [
                (0, false, false),
                (600, true, true),
                (640, false, true),
                (1100, true, false),
                (1300, false, false)
            ]
        );
        // Off in the middle of an evening: it stays off.
        assert_eq!(
            told(&day, &[(1160, false)]),
            [(0, false, false), (1100, true, false), (1160, false, true)]
        );
        // An entry that says what it was already stays, and once.
        assert_eq!(told(&day, &[(500, false)]).iter().filter(|c| c.2).count(), 1);
    }

    #[test]
    fn what_is_switched_off_stays_off() {
        // On from the afternoon to late, and the story's "off" at its hour,
        // then once more as they go to bed: one entry, and nothing later.
        let day = [at(0, false), at(1000, true), at(1410, false)];
        assert_eq!(
            told(&day, &[(1380, false), (1390, false)]),
            [
                (0, false, false),
                (1000, true, false),
                (1380, false, true),
                (1390, false, false)
            ]
        );
        // The second is no change, and its entry goes.
        let twice = [
            made(1380, Data::Bool(false), Ends::Holds),
            made(1390, Data::Bool(false), Ends::Holds),
        ];
        let row = with_made(day.to_vec(), &twice, OVER, &usual(&day[..]));
        assert_eq!(row.iter().filter(|c| c.again).count(), 1, "{row:?}");
        // Off before the day has it by more than an hour: the same.
        assert_eq!(
            told(&day, &[(1200, false), (1390, false)]).last(),
            Some(&(1390, false, false))
        );
    }

    #[test]
    fn nothing_goes_on_in_the_night() {
        let made_on = homesm_base::time::parse_rfc3339("2027-01-15T18:30:00+00:00").unwrap();
        let params = homesm_house::Params::of(homesm_house::Kind::Family, made_on);
        let house = House::new(params);
        // The night from Wednesday to Thursday.
        let plan = house.plan(made_on - 48 * HOUR);
        let (bed, up) = (plan.good_night.unwrap(), house.plan(plan.end).wake.unwrap());
        let on = |t: i64, on: bool| Change::at(t, Data::Bool(on));
        let off = |t: i64| Made {
            t,
            is: Data::Bool(false),
            by: "rule:one".into(),
            ends: Ends::Holds,
        };
        let row = |day: &[Change], made: &[Made], rest: bool| {
            let usual = Usual {
                rest: &Data::Bool(rest),
                house: Some(&house),
            };
            with_made(day.to_vec(), made, plan.end + 12 * HOUR, &usual)
        };
        // Off for hours as the story switches it off in the night: no entry.
        let day = [
            on(plan.start, false),
            on(bed - 6 * HOUR, true),
            on(bed - 5 * HOUR, false),
        ];
        let all = row(&day, &[off(bed + 20 * MINUTE)], false);
        assert_eq!(all.len(), 4, "{all:?}");
        assert!(all[3].again);
        // What is always on goes on again, but once they are up.
        let all = row(&[on(plan.start, true)], &[off(bed)], true);
        assert_eq!(all.len(), 3, "{all:?}");
        assert_eq!((&all[2].is, all[2].t), (&Data::Bool(true), up + GETS_UP));
    }

    #[test]
    fn what_would_end_after_now_has_not_ended() {
        let day = [at(0, false), at(1100, true), at(1300, false)];
        let lit = [made(600, Data::Bool(true), Ends::Holds)];
        let row = with_made(day.to_vec(), &lit, 630 * MINUTE, &usual(&day[..]));
        let last = row.last().unwrap();
        assert_eq!((last.t, &last.is), (600 * MINUTE, &Data::Bool(true)), "{row:?}");
        assert_eq!(last.holds, Some(720 * MINUTE), "still lit, for so long");
        // Its end is not after now by a moment either.
        let row = with_made(day.to_vec(), &lit, 720 * MINUTE, &usual(&day[..]));
        assert_eq!(row.last().unwrap().is, Data::Bool(false));
        assert_eq!(row.last().unwrap().holds, None);
        // The day's own change, still to come, is the one the story made.
        let early = [made(1085, Data::Bool(true), Ends::Holds)];
        let row = with_made(day.to_vec(), &early, 1090 * MINUTE, &usual(&day[..]));
        assert_eq!(row.len(), 2, "{row:?}");
        assert_eq!((row[1].t, row[1].made), (1085 * MINUTE, true));
    }

    #[test]
    fn a_state_that_passes_gives_way_after_its_own_time() {
        let text = |s: &str| Data::Text(s.into());
        let state = |t: i64, s: &str| Change::at(t * MINUTE, text(s));
        let arming = |t: i64| {
            let p = super::super::passing::of("alarm_panel", "state", &text("arming")).unwrap();
            made(t, text("arming"), Ends::Passes(p))
        };
        let day = [
            state(0, "disarmed"),
            state(500, "armed_away"),
            state(980, "disarmed"),
            state(1380, "armed_night"),
        ];
        let short = |made: &[Made], until: i64| -> Vec<(i64, String)> {
            with_made(day.to_vec(), made, until * MINUTE, &usual(&day[..]))
                .into_iter()
                .map(|c| (c.t / SECOND, c.is.as_str().unwrap().to_owned()))
                .collect()
        };
        let row = |all: &[(i64, &str)]| -> Vec<(i64, String)> {
            all.iter().map(|(t, s)| (*t, (*s).to_owned())).collect()
        };
        // Later than the day has it, and sooner: 30 s after it, once.
        assert_eq!(
            short(&[arming(505), arming(1375)], 2_000),
            row(&[
                (0, "disarmed"),
                (505 * 60, "arming"),
                (505 * 60 + 30, "armed_away"),
                (980 * 60, "disarmed"),
                (1375 * 60, "arming"),
                (1375 * 60 + 30, "armed_night"),
            ])
        );
        // Where the day has none it is armed, until the day says otherwise.
        let off = made(1230, text("disarmed"), Ends::Holds);
        assert_eq!(
            short(&[arming(1200), off], 1_300)[3..],
            row(&[
                (1200 * 60, "arming"),
                (1200 * 60 + 30, "armed_away"),
                (1230 * 60, "disarmed")
            ])
        );
        // Made for the moment between: it is arming still. A minute later it
        // is armed as the day has it, though that is still to come.
        assert_eq!(short(&[arming(1375)], 1375).last().unwrap().1, "arming");
        let row = with_made(day.to_vec(), &[arming(1370)], 1372 * MINUTE, &usual(&day[..]));
        assert_eq!(row.last().unwrap().is, text("armed_night"));
        assert!(row.last().unwrap().holds.is_some());
        // What is said is over when it is said, and leaves the day's own.
        let says = |t: i64| made(t, Data::Bool(true), Ends::After(6 * SECOND));
        let day = [at(0, false), at(1100, true), at(1300, false)];
        let row = with_made(day.to_vec(), &[says(1080)], OVER, &usual(&day[..]));
        assert_eq!(
            row.iter().map(|c| c.t / SECOND).collect::<Vec<_>>(),
            [0, 64_800, 64_806, 66_000, 78_000]
        );
    }

    #[test]
    fn hours_on_add_up() {
        let all = [at(0, false), at(50, true), at(130, false), at(200, true)];
        let hours = hours_on(&all, 0, 240 * MINUTE);
        let minutes: Vec<(i64, i64)> = hours
            .iter()
            .map(|(h, share)| (h / HOUR, (share * 60.0).round() as i64))
            .collect();
        assert_eq!(minutes, [(0, 10), (1, 60), (2, 10), (3, 40)]);
    }

    #[test]
    fn a_past_leads_to_now() {
        let mut all = vec![at(0, false), at(100, true)];
        let t = lead(&mut all, &Data::Bool(true), "x", 500 * MINUTE);
        assert_eq!((t, all.len()), (Some(100 * MINUTE), 2));
        let t = lead(&mut all, &Data::Bool(false), "x", 500 * MINUTE).unwrap();
        assert!((470 * MINUTE..500 * MINUTE).contains(&t), "{t}");
        assert_eq!(all.last().unwrap().is, Data::Bool(false));
    }
}
