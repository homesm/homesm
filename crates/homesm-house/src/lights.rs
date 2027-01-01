//! When the lamps of the rooms people sit in are on after dark. The module
//! that shows the house live and the past behind it switch them by the same
//! list, so that both have a lamp on at the same moment.

use homesm_base::sun::{SunDay, sun_day};
use homesm_base::time::{MINUTE, civil_from_days};

use crate::weather::{cloud, unit};
use crate::{Kind, Params, Plan, Who};

/// A lamp of a room people sit in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lamp {
    /// The one that lights the room they live in.
    Living,
    Reading,
    Kitchen,
    /// Over the kitchen's worktop.
    Counter,
    /// The children's, in the afternoon.
    Children,
    Desk,
}

impl Lamp {
    pub const ALL: [Lamp; 6] = [
        Lamp::Living,
        Lamp::Reading,
        Lamp::Kitchen,
        Lamp::Counter,
        Lamp::Children,
        Lamp::Desk,
    ];

    /// `living`: how a demo's files call it.
    pub fn name(self) -> &'static str {
        match self {
            Lamp::Living => "living",
            Lamp::Reading => "reading",
            Lamp::Kitchen => "kitchen",
            Lamp::Counter => "counter",
            Lamp::Children => "children",
            Lamp::Desk => "desk",
        }
    }

    pub fn named(name: &str) -> Option<Lamp> {
        Lamp::ALL.into_iter().find(|l| l.name() == name)
    }
}

/// What a lamp goes off by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ends {
    Hand(Who),
    /// The film begins, and its scene darkens the room.
    Film,
    /// Everyone goes to bed.
    Night,
}

/// A lamp that is on, and who switched it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lit {
    pub lamp: Lamp,
    pub from: i64,
    pub to: i64,
    pub who: Who,
    pub ends: Ends,
}

/// A lamp is not switched on for less, but for the way to bed.
const SHORTEST: i64 = 8 * MINUTE;
const TO_BED: i64 = 2 * MINUTE;
/// In the long evenings of summer they sit in the dusk until the television
/// is on, if the sun is no deeper than this by then.
const DUSK: f64 = -10.0;
/// Who comes home passes the hall's lamp first, and who leaves last leaves
/// the room dark behind them.
const IN_AFTER: f64 = 2.5;
const OUT_BEFORE: i64 = 40_000;
/// How much sooner it is dark indoors under a closed sky than a clear one.
const CLOUDED: f64 = 14.0;
/// Those who switch the lamps, the likeliest first.
const HANDS: [Who; 3] = [Who::Eva, Who::Mark, Who::Mia];

struct Evening<'a> {
    p: &'a Params,
    plan: &'a Plan,
    out: Vec<Lit>,
}

impl Evening<'_> {
    /// So many minutes, `spread` more or less, another number each day.
    fn minutes(&self, about: f64, spread: f64, salt: u64) -> i64 {
        let moved = unit(self.p.seed, 700 + salt, self.plan.day) * 2.0 - 1.0;
        ((about + moved * spread) * 60.0) as i64 * 1_000
    }

    /// When the rooms get dark: about sunset, sooner under clouds.
    fn dark(&self) -> Option<i64> {
        let p = self.p;
        match sun_day(self.plan.day, p.latitude, p.longitude, 0.833) {
            SunDay::RisesAndSets { set, .. } => {
                let clouds = cloud(&p.climate, p.seed, set - 30 * MINUTE);
                Some(set - (clouds * CLOUDED * MINUTE as f64) as i64 + self.minutes(0.0, 3.0, 0))
            }
            _ => None,
        }
    }

    fn at_home(&self, who: Who, t: i64) -> bool {
        self.plan.out_at(who, t).is_none() && !self.plan.sleeps_at(who, t)
    }

    /// The first of `hands` who is there and awake at `t`.
    fn hand(&self, hands: &[Who], t: i64) -> Option<Who> {
        hands.iter().copied().find(|w| self.at_home(*w, t))
    }

    /// The stretches between `from` and `to` in which any of `who` is there:
    /// in a little after they came, and out a little before they go.
    fn there(&self, who: &[Who], from: i64, to: i64) -> Vec<(i64, i64)> {
        let outs = self.plan.out.iter().filter(|o| who.contains(&o.who));
        let mut turns: Vec<i64> = outs
            .flat_map(|o| [o.from, o.to])
            .filter(|t| (from + 1..to).contains(t))
            .chain([from])
            .collect();
        turns.sort_unstable();
        turns.dedup();
        let mut out: Vec<(i64, i64)> = Vec::new();
        for (i, a) in turns.iter().enumerate() {
            let b = turns.get(i + 1).copied().unwrap_or(to);
            if !who.iter().any(|w| self.plan.out_at(*w, *a).is_none()) {
                continue;
            }
            match out.last_mut() {
                Some(last) if last.1 == *a => last.1 = b,
                _ => out.push((*a, b)),
            }
        }
        for (a, b) in &mut out {
            if *a > from {
                *a += self.minutes(IN_AFTER, 0.5, 1);
            }
            if *b < to {
                *b -= OUT_BEFORE;
            }
        }
        out
    }

    /// `lamp` is on while any of `hands` is there: the first of them there
    /// switches it on, and off again where nothing else does (`ends`).
    fn lit(&mut self, lamp: Lamp, (from, to): (i64, i64), hands: &[Who], ends: Option<Ends>) {
        let shortest = if ends == Some(Ends::Night) {
            TO_BED
        } else {
            SHORTEST
        };
        for (a, b) in self.there(hands, from, to) {
            if b - a < shortest {
                continue;
            }
            let Some(who) = self.hand(hands, a) else { continue };
            let last = self.hand(hands, b - 1).unwrap_or(who);
            let ends = ends.filter(|_| b == to).unwrap_or(Ends::Hand(last));
            self.out.push(Lit {
                lamp,
                from: a,
                to: b,
                who,
                ends,
            });
        }
    }

    fn family(&mut self, dark: i64) {
        use Who::{Eva, Leo, Mark, Mia};
        let plan = self.plan;
        let bed = plan.good_night.unwrap_or(plan.end);
        // Until they sit down to dinner, or go to the cabin.
        let dinner = plan.dinner.unwrap_or(bed);
        let to = dinner - self.minutes(2.0, 2.0, 2);
        self.lit(Lamp::Living, (dark, to), &HANDS, None);
        let from = plan.start + 15 * 60 * MINUTE + self.minutes(20.0, 15.0, 3);
        let to = plan.start + 17 * 60 * MINUTE + self.minutes(50.0, 12.0, 4);
        let to = to.min(dinner - 15 * MINUTE);
        self.lit(Lamp::Children, (dark.max(from), to), &[Mia, Leo], None);
        self.desk();
        let Some(dinner) = plan.dinner else { return };
        let from = dark.max(dinner - self.minutes(54.0, 6.0, 5));
        let to = dinner + self.minutes(52.0, 6.0, 6);
        self.lit(Lamp::Kitchen, (from, to), &[Mark, Eva], Some(Ends::Hand(Eva)));
        let from = dark.max(dinner - self.minutes(52.0, 6.0, 7));
        let to = dinner + self.minutes(54.0, 6.0, 8);
        self.lit(Lamp::Counter, (from, to), &[Mark, Eva], Some(Ends::Hand(Eva)));

        // After dinner the children play there, then their parents sit down.
        let after = dark.max(dinner + self.minutes(34.0, 4.0, 9));
        let story = plan.story.unwrap_or(dinner + 75 * MINUTE);
        let read = story + self.minutes(27.0, 4.0, 10);
        let reads = !plan.film && (matches!(plan.weekday, 1 | 2 | 4 | 6) || plan.tv.is_none());
        let (to, ends) = match plan.tv {
            Some((film, _)) if plan.film => (film, Ends::Film),
            Some((tv, _)) if !reads => (tv, Ends::Hand(Mark)),
            Some((tv, _)) => (tv.min(read + MINUTE), Ends::Hand(Mark)),
            None => (read + MINUTE, Ends::Hand(Mark)),
        };
        let dusk = plan
            .tv
            .map(|(tv, _)| tv)
            .filter(|tv| homesm_base::sun::elevation(*tv, self.p.latitude, self.p.longitude) > DUSK);
        if dusk.is_none() {
            self.lit(Lamp::Living, (after, to), &[Mia, Mark], Some(ends));
        }
        if reads {
            self.lit(
                Lamp::Reading,
                (dark.max(read).max(dusk.unwrap_or(read)), bed),
                &[Eva, Mark],
                Some(Ends::Night),
            );
        }
        if let Some((_, end)) = plan.tv {
            let from = dark.max(end + self.minutes(2.0, 1.0, 11));
            self.lit(Lamp::Living, (from, bed), &[Eva, Mark], Some(Ends::Night));
        }
    }

    /// Eva's morning at her desk in the dark half of the year, and Mark's
    /// evening at it.
    fn desk(&mut self) {
        let plan = self.plan;
        let winter = matches!(civil_from_days(plan.day).1, 10..=12 | 1..=3);
        let morning = plan.start + 10 * 60 * MINUTE;
        let first = plan.desk.iter().find(|(from, _)| winter && *from < morning);
        if let Some((from, to)) = first {
            let to = (*to).min(from + self.minutes(74.0, 6.0, 13));
            self.lit(Lamp::Desk, (*from, to), &[Who::Eva], None);
        }
        if let Some(from) = plan.evening_desk(self.p) {
            let (from, to) = (from - 2 * MINUTE, from + 71 * MINUTE);
            self.lit(Lamp::Desk, (from, to), &[Who::Mark], None);
        }
    }

    fn flat(&mut self, dark: i64) {
        let plan = self.plan;
        let (Some((tv, _)), Some(bed)) = (plan.tv, plan.good_night) else {
            return;
        };
        let to = tv + self.minutes(12.0, 4.0, 2);
        self.lit(Lamp::Living, (dark, to), &[Who::Vera], None);
        let from = dark.max(tv + self.minutes(6.0, 4.0, 10));
        let to = bed - self.minutes(12.0, 3.0, 11);
        self.lit(Lamp::Reading, (from, to), &[Who::Vera], None);
    }

    fn cabin(&mut self, dark: i64) {
        // The last of them locks up.
        let to = self.plan.good_night.unwrap_or(self.plan.end);
        self.lit(Lamp::Living, (dark, to), &HANDS, None);
    }
}

/// The lamps of a day whose people are known, by their beginning.
pub(crate) fn lights(p: &Params, plan: &Plan) -> Vec<Lit> {
    let mut e = Evening {
        p,
        plan,
        out: Vec::new(),
    };
    let Some(dark) = e.dark().filter(|_| !plan.away) else {
        return Vec::new();
    };
    match p.kind {
        Kind::Family => e.family(dark),
        Kind::Flat => e.flat(dark),
        Kind::Cabin => e.cabin(dark),
        // Its lamps are on while it is open.
        Kind::Studio => {}
    }
    e.out.sort_by_key(|l| l.from);
    e.out
}
