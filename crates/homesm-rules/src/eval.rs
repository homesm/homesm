//! Evaluates an expression against the home at an instant.
//!
//! An expression has no loops and no side effects; every node costs one
//! step of a budget, and `count` one step per part it looks at, so an
//! evaluation's cost is bounded. A node with no result (a value with no
//! reading, a division by zero) makes everything that needs it have no
//! result; a condition with no result is false.
//!
//! While evaluating, the evaluator also finds the next moment the result
//! could change without any value changing: a time of day being reached,
//! midnight, sunrise or sunset, or the moment a comparison with `now` (or
//! with how long a value has been unchanged) crosses over. `becomes_true`
//! triggers and `wait_until` are evaluated again at that moment, and when a
//! value they read changes, never in between.

use std::collections::BTreeMap;

use homesm_base::Quality;
use homesm_base::time::{parse_duration, parse_time_of_day, weekday};
use homesm_base::tz::TimeZone;
use serde_json::{Value, json};

use crate::Home;
use crate::calendar::{self as cal, CalItem, DayType, Detail, ItemKind, Reader, Status};
use crate::doc::{About, Expr, Fact, Func, Op, Target, ValueRef};
use crate::timing;
use crate::value::{
    CalFacts, Facts, Unit, Val, compare, delta_to_stored, display, equal, from_data, to_json, to_stored,
    value_def,
};

/// At most this many missing values are named in a trace.
const MISSING_NOTED: usize = 4;

/// The fact of a run a chat message started: its conversation, `home` for
/// Family or the `cv_` id.
pub(crate) const CONVERSATION: &str = "conversation";

pub(crate) struct Ctx<'a> {
    pub home: &'a dyn Home,
    pub now: i64,
    pub tz: &'a TimeZone,
    pub location: Option<(f64, f64)>,
    pub vars: Option<&'a BTreeMap<String, Val>>,
    pub facts: Option<&'a Facts>,
    pub rng: &'a mut u64,
    /// Steps left in this evaluation.
    pub budget: u32,
    pub exhausted: bool,
    /// The value of every node, by JSON Pointer from the expression's root.
    pub record: Option<&'a mut BTreeMap<String, Value>>,
    /// Find the next moment the result could change.
    pub want_boundary: bool,
    pub boundary: Option<i64>,
    /// Values that had no reading.
    pub missing: Vec<String>,
    /// Who calendars are read as: the rule's saver; none reads none.
    pub reader: Option<&'a Reader>,
    /// Calendar text this evaluation read: a run's trace notes never hold it.
    pub texts: Vec<String>,
    /// What this evaluation read of calendars, for the check against
    /// sending it where someone may not see it.
    pub(crate) reads: Vec<cal::CalRead>,
    /// What this evaluation read of lists (`list_items()`), for the same
    /// check.
    pub(crate) lists: Vec<cal::ListRead>,
}

impl<'a> Ctx<'a> {
    pub fn new(home: &'a dyn Home, now: i64, tz: &'a TimeZone, rng: &'a mut u64, budget: u32) -> Self {
        Ctx {
            home,
            now,
            tz,
            location: home.location(),
            vars: None,
            facts: None,
            rng,
            budget,
            exhausted: false,
            record: None,
            want_boundary: false,
            boundary: None,
            missing: Vec::new(),
            reader: None,
            texts: Vec::new(),
            reads: Vec::new(),
            lists: Vec::new(),
        }
    }

    fn at_moment(&mut self, t: i64) {
        if self.want_boundary && t > self.now {
            self.boundary = Some(self.boundary.map_or(t, |b| b.min(t)));
        }
    }

    fn miss(&mut self, what: String) {
        if self.missing.len() < MISSING_NOTED && !self.missing.contains(&what) {
            self.missing.push(what);
        }
    }
}

/// A result, and how fast it moves with time: 1 for `now`, 0 for a constant.
#[derive(Debug, Clone)]
pub(crate) struct Ev {
    pub v: Option<Val>,
    pub slope: f64,
}

impl Ev {
    fn of(v: Val) -> Ev {
        Ev {
            v: Some(v),
            slope: 0.0,
        }
    }
    fn none() -> Ev {
        Ev { v: None, slope: 0.0 }
    }
    fn moving(v: Val, slope: f64) -> Ev {
        Ev { v: Some(v), slope }
    }
    fn of_opt(v: Option<Val>) -> Ev {
        Ev { v, slope: 0.0 }
    }
}

/// Keeps calendar text an evaluation read, so that a trace note leaves it out.
fn note_text(ctx: &mut Ctx, v: Option<&Val>) {
    match v {
        Some(Val::Text(t)) if !t.is_empty() => ctx.texts.push(t.clone()),
        Some(Val::List(l)) => {
            for x in l {
                if let Val::Text(t) = x
                    && !t.is_empty()
                {
                    ctx.texts.push(t.clone());
                }
            }
        }
        _ => {}
    }
}

/// Keeps what an evaluation read of a calendar (see [`Ctx::reads`]).
fn read_of(ctx: &mut Ctx, calendar: &str, need: Detail, text: Option<String>) {
    cal::keep_read(
        &mut ctx.reads,
        cal::CalRead {
            calendar: calendar.to_owned(),
            need,
            text,
        },
    );
}

/// A fact of the calendar event that started the run, at the level its
/// reader saw it: no title or place at `busy`; no people, tags or origin
/// below `full`.
fn calendar_fact(f: Fact, c: &CalFacts) -> Option<Val> {
    let i = &c.item;
    let titles = i.detail >= Detail::Titles;
    let full = i.detail >= Detail::Full;
    match f {
        Fact::EventId => Some(Val::Text(i.event.clone())),
        Fact::EventOccurrence => Some(Val::Text(i.occurrence.clone())),
        Fact::EventTitle => i.title.clone().filter(|_| titles).map(Val::Text),
        Fact::EventStarts => Some(Val::Instant(i.starts)),
        Fact::EventEnds => Some(Val::Instant(i.ends)),
        Fact::EventAllDay => Some(Val::Bool(i.all_day)),
        Fact::EventPlace => i.place.clone().filter(|_| titles).map(Val::Text),
        Fact::EventCalendar => c.calendar_name.clone().map(Val::Text),
        Fact::EventCalendarId => Some(Val::Text(i.calendar.clone())),
        Fact::EventPeople => full.then(|| Val::List(i.people.iter().cloned().map(Val::Person).collect())),
        Fact::EventTags => full.then(|| Val::List(i.tags.iter().cloned().map(Val::Text).collect())),
        Fact::EventBusy => Some(Val::Bool(i.busy)),
        Fact::EventKind => Some(Val::Opt(i.kind.as_str().to_owned())),
        Fact::EventOrigin => i.origin.clone().filter(|_| full).map(Val::Text),
        Fact::EventLists => titles.then(|| Val::List(i.lists.iter().cloned().map(Val::Text).collect())),
        _ => None,
    }
}

/// Evaluates `e`; `at` is its JSON Pointer, used when values are recorded.
pub(crate) fn eval(ctx: &mut Ctx, e: &Expr, at: &mut String) -> Ev {
    if ctx.budget == 0 {
        ctx.exhausted = true;
        return Ev::none();
    }
    ctx.budget -= 1;
    let ev = node(ctx, e, at);
    if ctx.record.is_some() {
        let calendar = ctx.facts.is_some_and(|f| f.calendar.is_some());
        // Calendar text is kept as a reference, filled in at the reader's
        // level when someone reads the trace.
        let text = matches!(&ev.v, Some(Val::Text(_) | Val::List(_)))
            .then(|| calendar_text(e, calendar))
            .flatten();
        let shown = match (&ev.v, text) {
            (_, Some(mut r)) => {
                if let (Some(c), Some(o)) = (ctx.facts.and_then(|f| f.calendar.as_deref()), r.as_object_mut())
                {
                    o.insert("calendar".into(), json!(c.item.calendar));
                    o.insert("occurrence".into(), json!(c.item.occurrence));
                }
                json!({ "calendar_item": r })
            }
            (Some(v), None) => to_json(v),
            (None, None) => match e {
                Expr::Value {
                    value: ValueRef::Ref { .. },
                } => missing_json(ctx.home, e),
                _ => Value::Null,
            },
        };
        if let Some(rec) = ctx.record.as_deref_mut() {
            rec.insert(at.clone(), shown);
        }
    }
    ev
}

/// Whether a node gives calendar text, and how a trace refers to it: a
/// field of the event that started the run (`{"field": "title"}`), or a
/// text worked out from calendar text (`{"field": "text"}`), which a
/// reader reads as "(private event)".
/// `calendar`: the run was started by a calendar event, so `trigger.item`
/// is its title.
pub(crate) fn calendar_text(e: &Expr, calendar: bool) -> Option<Value> {
    let field = |f: Fact| match f {
        Fact::EventTitle => Some("title"),
        Fact::Item if calendar => Some("title"),
        Fact::EventPlace => Some("place"),
        Fact::EventPeople => Some("people"),
        Fact::EventTags => Some("tags"),
        Fact::EventCalendar => Some("calendar"),
        Fact::EventOrigin => Some("origin"),
        _ => None,
    };
    if let Expr::Trigger { trigger } = e {
        return field(*trigger).map(|f| json!({ "field": f }));
    }
    let mut found = false;
    e.visit(&mut |n| match n {
        Expr::Trigger { trigger } => found |= field(*trigger).is_some(),
        Expr::Fn {
            func: Func::Events, ..
        } => found = true,
        _ => {}
    });
    found.then(|| json!({ "field": "text" }))
}

/// Evaluates to a boolean: `None` when there is no result.
pub(crate) fn eval_bool(ctx: &mut Ctx, e: &Expr, at: &mut String) -> Option<bool> {
    match eval(ctx, e, at).v {
        Some(Val::Bool(b)) => Some(b),
        _ => None,
    }
}

fn missing_json(home: &dyn Home, e: &Expr) -> Value {
    if let Expr::Value {
        value:
            ValueRef::Ref {
                device,
                part,
                capability,
                value,
            },
    } = e
    {
        let q = home
            .value(device, part, capability, value)
            .map_or(Quality::Unknown, |c| c.quality);
        return json!({ "missing": q.as_str() });
    }
    Value::Null
}

fn child(ctx: &mut Ctx, e: &Expr, at: &mut String, key: &str, i: Option<usize>) -> Ev {
    if ctx.record.is_none() {
        return eval(ctx, e, at);
    }
    let len = at.len();
    at.push('/');
    at.push_str(key);
    if let Some(i) = i {
        at.push('/');
        at.push_str(&i.to_string());
    }
    let ev = eval(ctx, e, at);
    at.truncate(len);
    ev
}

fn args_of(ctx: &mut Ctx, args: &[Expr], at: &mut String) -> Vec<Ev> {
    args.iter()
        .enumerate()
        .map(|(i, a)| child(ctx, a, at, "args", Some(i)))
        .collect()
}

/// A value of the home as a typed value; `None` without a reading.
pub(crate) fn read(ctx: &mut Ctx, device: &str, part: &str, capability: &str, value: &str) -> Option<Val> {
    let Some(cur) = ctx.home.value(device, part, capability, value) else {
        ctx.miss(format!("{device} {part} {capability}.{value} has no reading"));
        return None;
    };
    if matches!(cur.quality, Quality::Unknown | Quality::Unavailable) || cur.data.is_null() {
        ctx.miss(format!(
            "{device} {part} {capability}.{value} is {}",
            cur.quality.as_str()
        ));
        return None;
    }
    let (kind, unit) = value_def(capability, value);
    from_data(&cur.data, kind, unit)
}

fn node(ctx: &mut Ctx, e: &Expr, at: &mut String) -> Ev {
    match e {
        Expr::Bool { bool } => Ev::of(Val::Bool(*bool)),
        Expr::Number { number, unit } => match to_stored(*number, unit.as_deref()) {
            Some((n, u)) => Ev::of(Val::Num(n, u)),
            None => Ev::none(),
        },
        Expr::Text { text } => Ev::of(Val::Text(text.clone())),
        Expr::Opt { option } => Ev::of(Val::Opt(option.clone())),
        Expr::Duration { duration } => match parse_duration(duration) {
            Some(ms) => Ev::of(Val::Duration(ms)),
            None => Ev::none(),
        },
        Expr::TimeOfDay { time_of_day } => match parse_time_of_day(time_of_day) {
            Some(s) => Ev::of(Val::TimeOfDay(s)),
            None => Ev::none(),
        },
        Expr::Color { color } => Ev::of(Val::Color(color.clone())),
        Expr::Person { person } => Ev::of(Val::Person(person.clone())),
        Expr::Place { place } => Ev::of(Val::Place(place.clone())),
        Expr::List { list } => {
            let mut out = Vec::with_capacity(list.len());
            for (i, item) in list.iter().enumerate() {
                match child(ctx, item, at, "list", Some(i)).v {
                    Some(v) => out.push(v),
                    None => return Ev::none(),
                }
            }
            Ev::of(Val::List(out))
        }
        Expr::Value { value } => match value {
            ValueRef::Ref {
                device,
                part,
                capability,
                value,
            } => match read(ctx, device, part, capability, value) {
                Some(v) => Ev::of(v),
                None => Ev::none(),
            },
            ValueRef::Group { .. } | ValueRef::Blank { .. } => Ev::none(),
        },
        Expr::About { about, of } => about_value(ctx, *about, of),
        Expr::History { history, of, over } => {
            let ValueRef::Ref {
                device,
                part,
                capability,
                value,
            } = of
            else {
                return Ev::none();
            };
            let Some(over) = parse_duration(over) else {
                return Ev::none();
            };
            let (_, unit) = value_def(capability, value);
            let figure = ctx
                .home
                .history(device, part, capability, value, *history, ctx.now - over, ctx.now);
            match figure.and_then(|n| to_stored(n, unit)) {
                Some((n, u)) => Ev::of(Val::Num(n, u)),
                None => {
                    ctx.miss(format!("{device} {part} {capability}.{value} has no history"));
                    Ev::none()
                }
            }
        }
        Expr::Count {
            count,
            capability,
            value,
            equals,
        }
        | Expr::Names {
            names: count,
            capability,
            value,
            equals,
        } => {
            let want = match equals {
                Some(e) => match child(ctx, e, at, "equals", None).v {
                    Some(v) => v,
                    None => return Ev::none(),
                },
                None => Val::Bool(true),
            };
            let trig = ctx.facts.and_then(|f| f.part_ref());
            let Ok(parts) = resolve_parts(ctx.home, count, trig, capability) else {
                return Ev::none();
            };
            let cost = parts.len() as u32;
            if ctx.budget < cost {
                ctx.budget = 0;
                ctx.exhausted = true;
                return Ev::none();
            }
            ctx.budget -= cost;
            let (kind, unit) = value_def(capability, value);
            let hits: Vec<&(String, String)> = parts
                .iter()
                .filter(|(d, p)| {
                    ctx.home
                        .value(d, p, capability, value)
                        .filter(|c| !matches!(c.quality, Quality::Unknown | Quality::Unavailable))
                        .and_then(|c| from_data(&c.data, kind, unit))
                        .and_then(|v| equal(&v, &want))
                        .unwrap_or(false)
                })
                .collect();
            if matches!(e, Expr::Names { .. }) {
                // Each device once, in name order.
                let mut names: Vec<String> = hits
                    .iter()
                    .filter_map(|(d, _)| ctx.home.device(d).map(|x| x.name))
                    .collect();
                names.sort_by_key(|n| n.to_lowercase());
                names.dedup();
                return Ev::of(Val::List(names.into_iter().map(Val::Text).collect()));
            }
            Ev::of(Val::Num(hits.len() as f64, Unit::NONE))
        }
        Expr::Var { var } => match ctx.vars.and_then(|v| v.get(var)) {
            Some(v) => Ev::of(v.clone()),
            None => Ev::none(),
        },
        Expr::Calendars { calendars } => {
            Ev::of(Val::List(calendars.iter().cloned().map(Val::Text).collect()))
        }
        Expr::Trigger { trigger } if trigger.of_calendar() => {
            let Some(c) = ctx.facts.and_then(|f| f.calendar.as_deref()) else {
                return Ev::none();
            };
            let v = calendar_fact(*trigger, c);
            note_text(ctx, v.as_ref());
            // Which lists an event links follows its title.
            let need = match trigger {
                Fact::EventTitle | Fact::EventPlace | Fact::EventLists => Detail::Titles,
                Fact::EventPeople | Fact::EventTags | Fact::EventOrigin => Detail::Full,
                _ => Detail::Busy,
            };
            read_of(ctx, &c.item.calendar, need, None);
            Ev::of_opt(v)
        }
        Expr::Trigger { trigger: Fact::Item } if ctx.facts.is_some_and(|f| f.calendar.is_some()) => {
            let c = ctx.facts.and_then(|f| f.calendar.as_deref());
            let v = c.and_then(|c| calendar_fact(Fact::EventTitle, c));
            note_text(ctx, v.as_ref());
            if let Some(c) = c {
                read_of(ctx, &c.item.calendar, Detail::Titles, None);
            }
            Ev::of_opt(v)
        }
        Expr::Trigger { trigger } => {
            let Some(f) = ctx.facts else {
                return Ev::none();
            };
            let v = match trigger {
                Fact::Id => f.id.clone().map(Val::Text),
                Fact::At => Some(Val::Instant(f.at)),
                Fact::Value => f.value.clone(),
                Fact::PreviousValue => f.previous.clone(),
                Fact::Event => f.event.clone().map(Val::Text),
                Fact::Person => f.person.clone().map(Val::Person),
                Fact::Device => f.device_name.clone().map(Val::Text),
                Fact::Item => f
                    .extra
                    .get("data")
                    .and_then(|d| d.get("text"))
                    .and_then(|t| t.as_str())
                    .map(|t| Val::Text(t.to_owned())),
                // A chat message's words, as words; none once a restart lost them.
                Fact::Text => f
                    .said
                    .as_ref()
                    .filter(|w| w.text().is_some())
                    .map(|w| Val::Words(w.clone())),
                Fact::Conversation => f
                    .extra
                    .get(CONVERSATION)
                    .and_then(Value::as_str)
                    .map(|c| Val::Text(c.to_owned())),
                _ => None,
            };
            Ev { v, slope: 0.0 }
        }
        Expr::Op { op, args } => operation(ctx, *op, args, at),
        Expr::Fn { func, args } => function(ctx, *func, args.as_deref().unwrap_or(&[]), at),
        Expr::Blank { .. } => Ev::none(),
    }
}

fn about_value(ctx: &mut Ctx, about: About, of: &ValueRef) -> Ev {
    let ValueRef::Ref {
        device,
        part,
        capability,
        value,
    } = of
    else {
        return Ev::none();
    };
    let cur = ctx.home.value(device, part, capability, value);
    match about {
        About::Quality => {
            let q = cur.map_or(Quality::Unknown, |c| c.quality);
            Ev::of(Val::Opt(q.as_str().into()))
        }
        About::UnchangedFor => match cur {
            Some(c) if c.quality != Quality::Unknown => {
                Ev::moving(Val::Duration((ctx.now - c.since).max(0)), 1.0)
            }
            _ => {
                ctx.miss(format!("{device} {part} {capability}.{value} has no reading"));
                Ev::none()
            }
        },
        About::ObservedAt => match cur {
            Some(c) if c.quality != Quality::Unknown => Ev::of(Val::Instant(c.at)),
            _ => {
                ctx.miss(format!("{device} {part} {capability}.{value} has no reading"));
                Ev::none()
            }
        },
    }
}

/// Notes the moment two moving values cross.
fn crossing(ctx: &mut Ctx, a: &Ev, b: &Ev) {
    if !ctx.want_boundary {
        return;
    }
    let (Some(x), Some(y)) = (
        a.v.as_ref().and_then(Val::scalar),
        b.v.as_ref().and_then(Val::scalar),
    ) else {
        return;
    };
    let ds = a.slope - b.slope;
    if ds.abs() < 1e-12 {
        return;
    }
    let t = ctx.now as f64 + (y - x) / ds;
    if t.is_finite() && t > ctx.now as f64 && t < 9.0e15 {
        // One millisecond after the crossing both `>` and `>=` have turned.
        ctx.at_moment(t.floor() as i64 + 1);
    }
}

fn bool_of(ev: &Ev) -> Option<bool> {
    match ev.v {
        Some(Val::Bool(b)) => Some(b),
        _ => None,
    }
}

/// `a + b` (or `a - b`), with how fast the result moves.
fn plus(a: &Ev, b: &Ev, minus: bool) -> Ev {
    let sign = if minus { -1.0 } else { 1.0 };
    let slope = a.slope + sign * b.slope;
    let v = match (a.v.as_ref(), b.v.as_ref()) {
        (Some(Val::Num(x, ux)), Some(Val::Num(y, uy))) if ux == uy => Some(Val::Num(x + sign * y, *ux)),
        (Some(Val::Duration(x)), Some(Val::Duration(y))) => Some(Val::Duration(x + (sign as i64) * y)),
        (Some(Val::Instant(x)), Some(Val::Duration(y))) => Some(Val::Instant(x + (sign as i64) * y)),
        (Some(Val::Duration(x)), Some(Val::Instant(y))) if !minus => Some(Val::Instant(x + y)),
        (Some(Val::Instant(x)), Some(Val::Instant(y))) if minus => Some(Val::Duration(x - y)),
        _ => None,
    };
    Ev { v, slope }
}

fn operation(ctx: &mut Ctx, op: Op, args: &[Expr], at: &mut String) -> Ev {
    match op {
        Op::And | Op::Or => {
            let vals = args_of(ctx, args, at);
            let mut unknown = false;
            for v in &vals {
                match bool_of(v) {
                    Some(b) if b == (op == Op::Or) => return Ev::of(Val::Bool(b)),
                    Some(_) => {}
                    None => unknown = true,
                }
            }
            if unknown {
                Ev::none()
            } else {
                Ev::of(Val::Bool(op == Op::And))
            }
        }
        Op::Not => {
            let vals = args_of(ctx, args, at);
            match vals.first().and_then(bool_of) {
                Some(b) => Ev::of(Val::Bool(!b)),
                None => Ev::none(),
            }
        }
        Op::Eq | Op::Ne => {
            let vals = args_of(ctx, args, at);
            let (Some(a), Some(b)) = (vals.first(), vals.get(1)) else {
                return Ev::none();
            };
            match (a.v.as_ref(), b.v.as_ref()) {
                (Some(x), Some(y)) => match equal(x, y) {
                    Some(same) => Ev::of(Val::Bool(same == (op == Op::Eq))),
                    None => Ev::none(),
                },
                _ => Ev::none(),
            }
        }
        Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            let vals = args_of(ctx, args, at);
            let (Some(a), Some(b)) = (vals.first(), vals.get(1)) else {
                return Ev::none();
            };
            crossing(ctx, a, b);
            let (Some(x), Some(y)) = (a.v.as_ref(), b.v.as_ref()) else {
                return Ev::none();
            };
            match compare(x, y) {
                Some(o) => Ev::of(Val::Bool(match op {
                    Op::Lt => o.is_lt(),
                    Op::Le => o.is_le(),
                    Op::Gt => o.is_gt(),
                    _ => o.is_ge(),
                })),
                None => Ev::none(),
            }
        }
        Op::Between => {
            let vals = args_of(ctx, args, at);
            let (Some(v), Some(lo), Some(hi)) = (vals.first(), vals.get(1), vals.get(2)) else {
                return Ev::none();
            };
            crossing(ctx, v, lo);
            crossing(ctx, v, hi);
            let (Some(x), Some(l), Some(h)) = (v.v.as_ref(), lo.v.as_ref(), hi.v.as_ref()) else {
                return Ev::none();
            };
            match (compare(x, l), compare(x, h)) {
                (Some(a), Some(b)) => Ev::of(Val::Bool(a.is_ge() && b.is_le())),
                _ => Ev::none(),
            }
        }
        Op::In => {
            let vals = args_of(ctx, args, at);
            let (Some(Some(x)), Some(Some(Val::List(items)))) = (
                vals.first().map(|e| e.v.as_ref()),
                vals.get(1).map(|e| e.v.as_ref()),
            ) else {
                return Ev::none();
            };
            let mut any_unknown = false;
            for item in items {
                match equal(x, item) {
                    Some(true) => return Ev::of(Val::Bool(true)),
                    Some(false) => {}
                    None => any_unknown = true,
                }
            }
            if any_unknown {
                Ev::none()
            } else {
                Ev::of(Val::Bool(false))
            }
        }
        Op::Contains | Op::StartsWith | Op::EndsWith => {
            let vals = args_of(ctx, args, at);
            let (Some(Some(a)), Some(Some(b))) = (
                vals.first().map(|e| e.v.as_ref()),
                vals.get(1).map(|e| e.v.as_ref()),
            ) else {
                return Ev::none();
            };
            // Text is compared in any case: "Night shift" finds "night shift".
            let r = match (op, a, b) {
                (Op::Contains, Val::List(items), x) => {
                    let mut unknown = false;
                    for item in items {
                        match equal(x, item) {
                            Some(true) => return Ev::of(Val::Bool(true)),
                            Some(false) => {}
                            None => unknown = true,
                        }
                    }
                    if unknown {
                        return Ev::none();
                    }
                    false
                }
                (_, Val::Text(_) | Val::Words(_), Val::Text(_) | Val::Words(_)) => {
                    // Words a restart lost compare with nothing.
                    let (Some(t), Some(u)) = (a.text(), b.text()) else {
                        return Ev::none();
                    };
                    let (t, u) = (t.to_lowercase(), u.to_lowercase());
                    match op {
                        Op::Contains => t.contains(&u),
                        Op::StartsWith => t.starts_with(&u),
                        _ => t.ends_with(&u),
                    }
                }
                _ => return Ev::none(),
            };
            Ev::of(Val::Bool(r))
        }
        Op::Lower | Op::Upper => {
            let vals = args_of(ctx, args, at);
            match vals.first().and_then(|e| e.v.as_ref()) {
                Some(Val::Text(t)) => Ev::of(Val::Text(if op == Op::Lower {
                    t.to_lowercase()
                } else {
                    t.to_uppercase()
                })),
                // A person's words stay words, whatever their case.
                Some(Val::Words(w)) => match w.text() {
                    Some(t) => Ev::of(Val::Words(w.derived(if op == Op::Lower {
                        t.to_lowercase()
                    } else {
                        t.to_uppercase()
                    }))),
                    None => Ev::none(),
                },
                _ => Ev::none(),
            }
        }
        Op::Length => {
            let vals = args_of(ctx, args, at);
            match vals.first().and_then(|e| e.v.as_ref()) {
                Some(Val::Text(t)) => Ev::of(Val::Num(t.chars().count() as f64, Unit::NONE)),
                Some(Val::Words(w)) if w.text().is_some() => Ev::of(Val::Num(w.chars() as f64, Unit::NONE)),
                Some(Val::List(l)) => Ev::of(Val::Num(l.len() as f64, Unit::NONE)),
                _ => Ev::none(),
            }
        }
        Op::Join => {
            let vals = args_of(ctx, args, at);
            let Some(Some(Val::List(items))) = vals.first().map(|e| e.v.as_ref()) else {
                return Ev::none();
            };
            let sep = match vals.get(1).map(|e| e.v.as_ref()) {
                None => ", ".to_owned(),
                Some(Some(Val::Text(s))) => s.clone(),
                Some(_) => return Ev::none(),
            };
            if items.iter().any(Val::lost_words) {
                return Ev::none();
            }
            let parts: Vec<String> = items
                .iter()
                .map(|v| display(v, ctx.home, ctx.tz, ctx.now))
                .collect();
            let joined = parts.join(&sep);
            // A list that holds a person's words joins into words.
            match items.iter().flat_map(Val::words).next() {
                Some(w) => Ev::of(Val::Words(w.derived(joined))),
                None => Ev::of(Val::Text(joined)),
            }
        }
        Op::Add | Op::Sub => {
            let minus = op == Op::Sub;
            let mut acc: Option<Ev> = None;
            for (i, a) in args.iter().enumerate() {
                // After the first, a literal with a unit is a difference:
                // 20 °C + 2 °F is 21.1 °C.
                let ev = match a {
                    Expr::Number { number, unit } if i > 0 => {
                        if ctx.budget == 0 {
                            ctx.exhausted = true;
                            return Ev::none();
                        }
                        ctx.budget -= 1;
                        let ev = match delta_to_stored(*number, unit.as_deref()) {
                            Some((n, u)) => Ev::of(Val::Num(n, u)),
                            None => Ev::none(),
                        };
                        if let Some(rec) = ctx.record.as_deref_mut() {
                            let p = format!("{at}/args/{i}");
                            rec.insert(p, ev.v.as_ref().map_or(Value::Null, to_json));
                        }
                        ev
                    }
                    _ => child(ctx, a, at, "args", Some(i)),
                };
                acc = Some(match acc {
                    None => ev,
                    Some(prev) => plus(&prev, &ev, minus),
                });
                if minus && i >= 1 {
                    break;
                }
            }
            acc.unwrap_or_else(Ev::none)
        }
        Op::Mul | Op::Div => {
            let vals = args_of(ctx, args, at);
            let (Some(a), Some(b)) = (vals.first(), vals.get(1)) else {
                return Ev::none();
            };
            let Some(Val::Num(k, Unit(None))) = b.v.as_ref() else {
                return Ev::none();
            };
            let k = *k;
            if op == Op::Div && k == 0.0 {
                return Ev::none();
            }
            let f = if op == Op::Mul { k } else { 1.0 / k };
            let v = match a.v.as_ref() {
                Some(Val::Num(x, u)) => Some(Val::Num(x * f, *u)),
                Some(Val::Duration(ms)) => Some(Val::Duration((*ms as f64 * f).round() as i64)),
                _ => None,
            };
            Ev {
                v,
                slope: a.slope * f,
            }
        }
        Op::Min | Op::Max => {
            let vals = args_of(ctx, args, at);
            let mut best: Option<Ev> = None;
            for v in vals {
                let Some(x) = v.v.as_ref() else {
                    return Ev::none();
                };
                best = Some(match best {
                    None => v.clone(),
                    Some(b) => {
                        let Some(o) = b.v.as_ref().and_then(|y| compare(x, y)) else {
                            return Ev::none();
                        };
                        if (op == Op::Min && o.is_lt()) || (op == Op::Max && o.is_gt()) {
                            v.clone()
                        } else {
                            b
                        }
                    }
                });
            }
            best.unwrap_or_else(Ev::none)
        }
        Op::Abs => {
            let vals = args_of(ctx, args, at);
            let Some(a) = vals.first() else {
                return Ev::none();
            };
            match a.v.as_ref() {
                Some(Val::Num(x, u)) => Ev::moving(Val::Num(x.abs(), *u), a.slope * x.signum()),
                Some(Val::Duration(ms)) => {
                    Ev::moving(Val::Duration(ms.abs()), a.slope * (*ms as f64).signum())
                }
                _ => Ev::none(),
            }
        }
        Op::Round => {
            let vals = args_of(ctx, args, at);
            let Some(Some(Val::Num(x, u))) = vals.first().map(|e| e.v.as_ref()) else {
                return Ev::none();
            };
            let decimals = match vals.get(1).map(|e| e.v.as_ref()) {
                None => 0.0,
                Some(Some(Val::Num(d, Unit(None)))) => d.round().clamp(0.0, 9.0),
                Some(_) => return Ev::none(),
            };
            let p = 10f64.powf(decimals);
            Ev::of(Val::Num((x * p).round() / p, *u))
        }
        Op::Clamp => {
            let vals = args_of(ctx, args, at);
            let (Some(v), Some(lo), Some(hi)) = (vals.first(), vals.get(1), vals.get(2)) else {
                return Ev::none();
            };
            let (Some(x), Some(l), Some(h)) = (v.v.as_ref(), lo.v.as_ref(), hi.v.as_ref()) else {
                return Ev::none();
            };
            match (compare(x, l), compare(x, h)) {
                (Some(a), _) if a.is_lt() => lo.clone(),
                (_, Some(b)) if b.is_gt() => hi.clone(),
                (Some(_), Some(_)) => v.clone(),
                _ => Ev::none(),
            }
        }
    }
}

/// A random number from 0 up to 1 (xorshift64*).
pub(crate) fn random_unit(rng: &mut u64) -> f64 {
    let mut x = *rng;
    if x == 0 {
        x = 0x9e37_79b9_7f4a_7c15;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *rng = x;
    let out = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
    (out >> 11) as f64 / (1u64 << 53) as f64
}

/// The calendars a function names: its `{calendars}` node's list, every
/// calendar the reader may read when empty.
fn calendars_of(v: Option<&Val>) -> Option<Vec<String>> {
    match v {
        Some(Val::List(l)) => l
            .iter()
            .map(|x| match x {
                Val::Text(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// The reader of a run: its rule's saver. An evaluation with none reads
/// nothing of calendars and only the plain weekday of a day type.
fn reader<'a>(ctx: &Ctx<'a>) -> Option<&'a Reader> {
    ctx.reader
}

/// Items of the calendars from `from` to `to`, at most 92 days, as the
/// reader sees them.
fn items_between(ctx: &mut Ctx, calendars: &[String], from: i64, to: i64) -> Option<Vec<CalItem>> {
    let r = reader(ctx)?;
    let to = to.min(from + cal::FUNCTION_RANGE_MS);
    if to <= from {
        return Some(Vec::new());
    }
    let items = ctx.home.calendar_items(r, calendars, from, to);
    // Each item it looks at is a step of the budget.
    let cost = u32::try_from(items.len()).unwrap_or(u32::MAX);
    if ctx.budget < cost {
        ctx.budget = 0;
        ctx.exhausted = true;
        return None;
    }
    ctx.budget -= cost;
    Some(items)
}

/// The local day that holds an instant, and the next midnight as a moment
/// the result may change.
fn day_of(ctx: &mut Ctx, t: i64) -> i64 {
    let day = ctx.tz.local_day(t);
    ctx.at_moment(timing::next_midnight(ctx.tz, ctx.now));
    day
}

/// The day types that hold on a day, for the home or a person.
fn types_on(ctx: &mut Ctx, day: i64, person: Option<&str>) -> Vec<DayType> {
    match reader(ctx) {
        Some(r) => ctx.home.day_types(r, day, person),
        // A rule nobody saved reads the home's day alone.
        None if person.is_none() => ctx.home.day_types(&Reader::default(), day, None),
        None => cal::plain_day_types(day),
    }
}

/// The calendar and day functions (rules.md, "Operations and functions").
fn calendar_function(ctx: &mut Ctx, func: Func, args: &[Expr], at: &mut String) -> Ev {
    let vals = args_of(ctx, args, at);
    let arg = |i: usize| vals.get(i).and_then(|e| e.v.as_ref());
    let instant = |i: usize| match arg(i) {
        Some(Val::Instant(t)) => Some(*t),
        _ => None,
    };
    let person = |i: usize| match arg(i) {
        Some(Val::Person(p)) => Some(p.clone()),
        _ => None,
    };
    match func {
        Func::CalendarHas => {
            let (Some(cals), Some(from), Some(to)) = (calendars_of(arg(0)), instant(1), instant(2)) else {
                return Ev::none();
            };
            let words: Vec<String> = match arg(3) {
                Some(Val::Text(t)) if !t.is_empty() => vec![t.to_lowercase()],
                Some(Val::List(l)) => l
                    .iter()
                    .filter_map(|x| match x {
                        Val::Text(t) if !t.is_empty() => Some(t.to_lowercase()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let Some(items) = items_between(ctx, &cals, from, to) else {
                return Ev::none();
            };
            for i in &items {
                let need = if !words.is_empty() && i.detail >= Detail::Titles {
                    Detail::Titles
                } else {
                    Detail::Busy
                };
                read_of(ctx, &i.calendar, need, None);
            }
            let hit = items.iter().any(|i| {
                i.status != Status::Cancelled
                    && (words.is_empty()
                        || (i.detail >= Detail::Titles
                            && i.title.as_deref().is_some_and(|t| {
                                let t = t.to_lowercase();
                                words.iter().any(|w| t.contains(w.as_str()))
                            })))
            });
            Ev::of(Val::Bool(hit))
        }
        Func::NextEvent => {
            let Some(cals) = calendars_of(arg(0)) else {
                return Ev::none();
            };
            let now = ctx.now;
            let Some(items) = items_between(ctx, &cals, now, now + cal::HORIZON_AHEAD_MS) else {
                return Ev::none();
            };
            match items
                .iter()
                .filter(|i| i.kind == ItemKind::Event && i.status != Status::Cancelled && i.starts > now)
                .min_by_key(|i| i.starts)
            {
                Some(i) => {
                    let (t, c) = (i.starts, i.calendar.clone());
                    read_of(ctx, &c, Detail::Busy, None);
                    ctx.at_moment(t + 1);
                    Ev::of(Val::Instant(t))
                }
                None => {
                    ctx.miss("no event comes in these calendars".into());
                    Ev::none()
                }
            }
        }
        Func::Events => {
            let (Some(cals), Some(from), Some(to)) = (calendars_of(arg(0)), instant(1), instant(2)) else {
                return Ev::none();
            };
            let Some(mut items) = items_between(ctx, &cals, from, to) else {
                return Ev::none();
            };
            items.retain(|i| i.status != Status::Cancelled);
            items.sort_by_key(|i| (!i.all_day, i.starts));
            let mut lines: Vec<String> = Vec::new();
            let mut len = 0;
            for i in items.iter().take(cal::MAX_EVENTS_TEXT) {
                let title = i
                    .title
                    .clone()
                    .filter(|t| !t.is_empty() && i.detail >= Detail::Titles);
                match title {
                    Some(t) => {
                        ctx.texts.push(t.clone());
                        read_of(ctx, &i.calendar, Detail::Titles, Some(t));
                    }
                    None => read_of(ctx, &i.calendar, Detail::Busy, None),
                }
                let l = cal::event_line(i, ctx.tz);
                len += l.chars().count() + 2;
                if len > cal::MAX_EVENTS_TEXT_LEN {
                    break;
                }
                lines.push(l);
            }
            Ev::of(Val::Text(lines.join(", ")))
        }
        Func::Busy | Func::FreeBetween => {
            let Some(p) = person(0) else {
                return Ev::none();
            };
            let now = ctx.now;
            let (from, to) = if func == Func::Busy {
                (now, now + 1)
            } else {
                match (instant(1), instant(2)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => return Ev::none(),
                }
            };
            let Some(items) = items_between(ctx, &[], from.min(now) - cal::HORIZON_BACK_MS, to.max(from + 1))
            else {
                return Ev::none();
            };
            let stretches = cal::busy_stretches(&items, &p, 0);
            if func == Func::Busy {
                let inside = stretches.iter().find(|(s, e)| *s <= now && now < *e);
                let next = match inside {
                    Some((_, e)) => Some(*e),
                    None => stretches.iter().map(|(s, _)| *s).filter(|s| *s > now).min(),
                };
                if let Some(n) = next {
                    ctx.at_moment(n);
                }
                return Ev::of(Val::Bool(inside.is_some()));
            }
            let clash = stretches.iter().any(|(s, e)| *s < to && from < *e);
            Ev::of(Val::Bool(!clash))
        }
        Func::DayType | Func::IsWorkday | Func::SchoolDay | Func::PublicHoliday => {
            let Some(t) = instant(0) else {
                return Ev::none();
            };
            let who = if func == Func::PublicHoliday {
                None
            } else {
                person(1)
            };
            let day = day_of(ctx, t);
            let types = types_on(ctx, day, who.as_deref());
            Ev::of(match func {
                Func::DayType => Val::Opt(cal::day_type_of(&types).as_str().to_owned()),
                Func::IsWorkday => Val::Bool(!types.iter().any(|d| {
                    matches!(
                        d,
                        DayType::Vacation | DayType::DayOff | DayType::PublicHoliday | DayType::Weekend
                    )
                })),
                Func::SchoolDay => Val::Bool(!types.iter().any(|d| {
                    matches!(
                        d,
                        DayType::Vacation
                            | DayType::DayOff
                            | DayType::PublicHoliday
                            | DayType::SchoolHoliday
                            | DayType::Weekend
                    )
                })),
                _ => Val::Bool(types.contains(&DayType::PublicHoliday)),
            })
        }
        Func::DayIs => {
            let Some(Val::Opt(want)) = arg(0) else {
                return Ev::none();
            };
            let Some(want) = DayType::parse(want) else {
                return Ev::none();
            };
            let t = instant(1).unwrap_or(ctx.now);
            let who = person(2).or_else(|| person(1));
            let day = day_of(ctx, t);
            let types = types_on(ctx, day, who.as_deref());
            Ev::of(Val::Bool(types.contains(&want)))
        }
        _ => Ev::none(),
    }
}

fn function(ctx: &mut Ctx, func: Func, args: &[Expr], at: &mut String) -> Ev {
    if func.of_calendar() {
        return calendar_function(ctx, func, args, at);
    }
    match func {
        Func::Now => Ev::moving(Val::Instant(ctx.now), 1.0),
        Func::TodayAt => {
            let vals = args_of(ctx, args, at);
            let Some(Some(Val::TimeOfDay(s))) = vals.first().map(|e| e.v.as_ref()) else {
                return Ev::none();
            };
            let t = ctx.tz.at_day_time(ctx.tz.local_day(ctx.now), *s);
            let midnight = timing::next_midnight(ctx.tz, ctx.now);
            ctx.at_moment(midnight);
            Ev::of(Val::Instant(t))
        }
        Func::IsWeekday => {
            let wd = weekday(ctx.tz.local_day(ctx.now));
            let midnight = timing::next_midnight(ctx.tz, ctx.now);
            ctx.at_moment(midnight);
            Ev::of(Val::Bool((1..=5).contains(&wd)))
        }
        Func::SunIsUp => {
            let Some((lat, lon)) = ctx.location else {
                ctx.miss("the home's location is not set".into());
                return Ev::none();
            };
            let (up, next) = timing::sun_state(ctx.now, lat, lon);
            if let Some(n) = next {
                ctx.at_moment(n);
            }
            Ev::of(Val::Bool(up))
        }
        Func::AnyoneHome
        | Func::EveryoneAway
        | Func::EveryoneHome
        | Func::EveryoneAsleep
        | Func::PeopleHome
        | Func::VisitorsHome
        | Func::OnHoliday
        | Func::HomeMode => {
            let h = ctx.home.household();
            ctx.budget = ctx.budget.saturating_sub(4);
            let nobody = h.occupancy == crate::Occupancy::NobodyHome;
            Ev::of(match func {
                Func::AnyoneHome => Val::Bool(!nobody),
                Func::EveryoneAway => Val::Bool(nobody),
                Func::EveryoneHome => {
                    Val::Bool(h.residents_known > 0 && h.residents_home == h.residents_known)
                }
                Func::EveryoneAsleep => Val::Bool(h.occupancy == crate::Occupancy::EveryoneAsleep),
                Func::PeopleHome => Val::Num(h.residents_home as f64, Unit::NONE),
                Func::VisitorsHome => Val::Bool(h.visitors_home > 0),
                Func::HomeMode => Val::Opt(h.home_mode.as_str().to_owned()),
                _ => Val::Bool(h.on_holiday),
            })
        }
        Func::PersonHome | Func::PersonAsleep => {
            let vals = args_of(ctx, args, at);
            let Some(Some(Val::Person(id))) = vals.first().map(|e| e.v.as_ref()) else {
                return Ev::none();
            };
            let p = ctx.home.person(id).filter(|p| p.tracked);
            match p.as_ref().and_then(|p| p.home) {
                Some(h) if func == Func::PersonHome => Ev::of(Val::Bool(h)),
                Some(h) => Ev::of(Val::Bool(h && p.is_some_and(|p| p.asleep))),
                None => {
                    ctx.miss(format!("where {id} is is not known"));
                    Ev::none()
                }
            }
        }
        Func::PersonAt => {
            let vals = args_of(ctx, args, at);
            let (Some(Some(Val::Person(id))), Some(Some(Val::Place(place)))) = (
                vals.first().map(|e| e.v.as_ref()),
                vals.get(1).map(|e| e.v.as_ref()),
            ) else {
                return Ev::none();
            };
            let p = ctx.home.person(id).filter(|p| p.tracked);
            match p.as_ref().and_then(|p| p.home) {
                Some(h) if !crate::doc::is_zone(place) => Ev::of(Val::Bool(h)),
                Some(h) => Ev::of(Val::Bool(
                    !h && p.and_then(|p| p.zone).as_deref() == Some(place.as_str()),
                )),
                None => {
                    ctx.miss(format!("where {id} is is not known"));
                    Ev::none()
                }
            }
        }
        Func::InTimeRange => {
            let vals = args_of(ctx, args, at);
            let (Some(Some(Val::TimeOfDay(from))), Some(Some(Val::TimeOfDay(to)))) = (
                vals.first().map(|e| e.v.as_ref()),
                vals.get(1).map(|e| e.v.as_ref()),
            ) else {
                return Ev::none();
            };
            let (from, to) = (*from, *to);
            let s = ctx.tz.civil(ctx.now).seconds_of_day();
            for t in [from, to] {
                if let Some(next) = timing::next_time_of_day(ctx.tz, ctx.now, t, None) {
                    ctx.at_moment(next);
                }
            }
            let inside = match from.cmp(&to) {
                std::cmp::Ordering::Less => from <= s && s < to,
                std::cmp::Ordering::Greater => s >= from || s < to,
                std::cmp::Ordering::Equal => false,
            };
            Ev::of(Val::Bool(inside))
        }
        Func::QuietHours => {
            // Off without quiet hours; their settings changing makes the
            // core evaluate again, as a change of the time zone does.
            let Some(q) = ctx.home.quiet_hours() else {
                return Ev::of(Val::Bool(false));
            };
            if let Some(next) = q.next_change(ctx.tz, ctx.now) {
                ctx.at_moment(next);
            }
            Ev::of(Val::Bool(q.on_at(ctx.tz, ctx.now)))
        }
        Func::ListItems => {
            let vals = args_of(ctx, args, at);
            let ids: Vec<String> = match vals.first().and_then(|e| e.v.as_ref()) {
                Some(Val::Text(t)) => vec![t.clone()],
                Some(Val::List(l)) => l
                    .iter()
                    .filter_map(|x| match x {
                        Val::Text(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => return Ev::none(),
            };
            // An evaluation without a reader (a value trigger's `to`, an
            // event's filter, a routine's arguments) reads no list, as it
            // reads no calendar.
            if ctx.reader.is_none() {
                ctx.miss("no list: this evaluation reads lists as nobody".into());
                return Ev::none();
            }
            match ctx.home.list_items(ctx.reader, &ids) {
                Some(t) => {
                    for list in t.lists {
                        cal::keep_list_read(
                            &mut ctx.lists,
                            cal::ListRead {
                                list,
                                text: t.text.clone(),
                            },
                        );
                    }
                    Ev::of(Val::Text(t.text))
                }
                None => {
                    ctx.miss("no list of the home that the rule may read".into());
                    Ev::none()
                }
            }
        }
        Func::Random => {
            let vals = args_of(ctx, args, at);
            let (Some(Some(lo)), Some(Some(hi))) = (
                vals.first().map(|e| e.v.as_ref()),
                vals.get(1).map(|e| e.v.as_ref()),
            ) else {
                return Ev::none();
            };
            let r = random_unit(ctx.rng);
            match (lo, hi) {
                (Val::Num(a, ua), Val::Num(b, ub)) if ua == ub => Ev::of(Val::Num(a + r * (b - a), *ua)),
                (Val::Duration(a), Val::Duration(b)) => {
                    Ev::of(Val::Duration(*a + (r * (*b - *a) as f64).round() as i64))
                }
                _ => Ev::none(),
            }
        }
        Func::CalendarHas
        | Func::NextEvent
        | Func::Events
        | Func::Busy
        | Func::FreeBetween
        | Func::DayType
        | Func::DayIs
        | Func::IsWorkday
        | Func::PublicHoliday
        | Func::SchoolDay => Ev::none(),
    }
}

/// A group's parts that take `command`: those whose `capability` lists the
/// feature the catalogue says the command needs (a room's blinds that tilt,
/// for `set_tilt`). A part named on its own, or the part that fired, is
/// kept, so that the core says why it refused.
pub(crate) fn taking(
    home: &dyn Home,
    target: &Target,
    capability: &str,
    command: &str,
    mut parts: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let Some(def) = homesm_base::catalogue::Catalogue::get()
        .capability(capability)
        .and_then(|c| c.command(command))
        .filter(|d| d.feature.is_some())
    else {
        return parts;
    };
    if matches!(target, Target::Group { .. }) {
        parts.retain(|(d, p)| {
            home.device(d).is_some_and(|d| {
                d.part(p)
                    .and_then(|p| p.capability(capability))
                    .is_some_and(|c| def.taken_with(&c.features))
            })
        });
    }
    parts
}

/// The device parts a target names that have `capability`. A part target
/// that is gone, or lacks the capability, is an error; a group may be empty.
pub(crate) fn resolve_parts(
    home: &dyn Home,
    target: &Target,
    fired: Option<(&str, &str)>,
    capability: &str,
) -> Result<Vec<(String, String)>, String> {
    match target {
        Target::Part { device, part } => {
            let Some(d) = home.device(device) else {
                return Err(format!("{device} is not in the home"));
            };
            let Some(p) = d.part(part) else {
                return Err(format!("{device} has no part {part}"));
            };
            if p.capability(capability).is_none() {
                return Err(format!("{device} {part} has no {capability}"));
            }
            Ok(vec![(device.clone(), part.clone())])
        }
        Target::Group {
            place,
            kind,
            include_inner_places,
        } => {
            let inner = include_inner_places.unwrap_or(false);
            let mut out = Vec::new();
            for id in home.device_ids() {
                let Some(d) = home.device(&id).filter(|d| !d.firmware_too_old) else {
                    continue;
                };
                let Some(dp) = d.place.as_deref() else { continue };
                let here = dp == place || (inner && home.place_contains(place, dp));
                if !here {
                    continue;
                }
                for p in &d.parts {
                    let k = p.kind.as_deref().unwrap_or(&d.kind);
                    if k == kind && p.capability(capability).is_some() {
                        out.push((d.id.clone(), p.id.clone()));
                    }
                }
            }
            Ok(out)
        }
        Target::Trigger { .. } => {
            let Some((device, part)) = fired else {
                return Err("this run was not started by a device part".into());
            };
            let ok = home
                .device(device)
                .and_then(|d| d.part(part).map(|p| p.capability(capability).is_some()))
                .unwrap_or(false);
            if ok {
                Ok(vec![(device.to_owned(), part.to_owned())])
            } else {
                Err(format!("{device} {part}, which fired, has no {capability}"))
            }
        }
        Target::Blank { blank } => Err(format!("the blank {blank} was not filled")),
    }
}
