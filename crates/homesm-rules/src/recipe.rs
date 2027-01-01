//! Using a recipe: each blank is filled from the answers (or its default),
//! and the result is an ordinary rule that records the recipe it came from.
//! The rule is then saved like any other, and checked against the home.
//!
//! An answer is given in the blank's type: a part `{ "device", "part" }`, a
//! group `{ "place", "kind", "include_inner_places" }`, a value `{ "device",
//! "part", "capability", "value" }` (capability and value may be left out
//! when the blank names a capability with one value), a number (`30`, in the
//! blank's unit, or `{ "number": 30, "unit": "lux" }`), a duration
//! (`"PT5M"`), a time of day (`"22:30"`), a person (`"u_amy"`) or an option
//! (`"heat"`); each of the last four may also be written as its literal
//! (`{ "duration": "PT5M" }`).

use std::collections::BTreeMap;

use homesm_base::catalogue::Catalogue;
use serde_json::Value;

use crate::doc::{
    self, BlankDef, BlankType, Do, Document, Dur, Expr, Reminder, Rule, Step, Target, Trigger, ValueRef,
    When, ptr,
};
use crate::{Problem, ProblemCode};

#[derive(Debug, Clone)]
enum Filling {
    Target(Target),
    Value(ValueRef),
    Expr(Expr),
}

struct Fill(BTreeMap<String, Filling>);

impl Fill {
    fn expr(&self, blank: &str) -> Option<Expr> {
        match self.0.get(blank)? {
            Filling::Expr(e) => Some(e.clone()),
            _ => None,
        }
    }
    fn duration(&self, blank: &str) -> Option<String> {
        match self.0.get(blank)? {
            Filling::Expr(Expr::Duration { duration }) => Some(duration.clone()),
            _ => None,
        }
    }
    fn target(&self, blank: &str) -> Option<Target> {
        match self.0.get(blank)? {
            Filling::Target(t) => Some(t.clone()),
            _ => None,
        }
    }
    fn value(&self, blank: &str) -> Option<ValueRef> {
        match self.0.get(blank)? {
            Filling::Value(v) => Some(v.clone()),
            _ => None,
        }
    }
}

/// Makes a rule document from a recipe and the answers for its blanks.
/// Problems point into the request: `/answers/<blank>`, `/id`, `/name`.
pub fn instantiate(
    recipe: &Document,
    answers: &Value,
    new_id: &str,
    name: &str,
) -> Result<Value, Vec<Problem>> {
    let Document::Recipe(r) = recipe else {
        return Err(vec![Problem::new("", ProblemCode::Shape, "this is not a recipe")]);
    };
    let mut problems = Vec::new();
    if !doc::is_id(new_id) {
        problems.push(Problem::new(
            "/id",
            ProblemCode::Shape,
            format!("`{new_id}` is not an id: lower case letters, digits and _"),
        ));
    }
    let n = name.chars().count();
    if n == 0 || n > 100 {
        problems.push(Problem::new(
            "/name",
            ProblemCode::Shape,
            "a name has 1 to 100 characters",
        ));
    }
    let empty = serde_json::Map::new();
    let given = match answers {
        Value::Object(m) => m,
        Value::Null => &empty,
        _ => {
            problems.push(Problem::new(
                "/answers",
                ProblemCode::Shape,
                "answers must be an object",
            ));
            return Err(problems);
        }
    };
    for k in given.keys() {
        if !r.blanks.iter().any(|b| b.id == *k) {
            problems.push(Problem::new(
                ptr("/answers", k),
                ProblemCode::Shape,
                format!("the recipe has no blank {k}"),
            ));
        }
    }
    let mut fill = BTreeMap::new();
    for b in &r.blanks {
        let at = ptr("/answers", &b.id);
        let filling = match (given.get(&b.id), &b.default) {
            (Some(v), _) => answer(b, v, &at),
            (None, Some(d)) => Ok(Filling::Expr(d.clone())),
            (None, None) => Err(Problem::new(
                at.clone(),
                ProblemCode::MissingArgument,
                format!("{}: an answer is needed", b.title),
            )),
        };
        match filling {
            Ok(f) => {
                fill.insert(b.id.clone(), f);
            }
            Err(p) => problems.push(p),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let fill = Fill(fill);
    let mut rule: Rule = r.rule.clone();
    rule.id = new_id.to_owned();
    rule.name = name.to_owned();
    rule.recipe = Some(r.id.clone());
    rule.recipe_answers = Some(given.clone());
    for t in &mut rule.when {
        sub_trigger(t, &fill);
    }
    if let Some(c) = &mut rule.condition {
        sub_expr(c, &fill);
    }
    for v in rule.variables.iter_mut().flatten() {
        if let Some(e) = &mut v.initial {
            sub_expr(e, &fill);
        }
    }
    sub_steps(&mut rule.then, &fill);
    serde_json::to_value(Document::Rule(rule)).map_err(|e| {
        vec![Problem::new(
            "",
            ProblemCode::Shape,
            format!("the rule cannot be written: {e}"),
        )]
    })
}

fn bad(at: &str, msg: impl Into<String>) -> Problem {
    Problem::new(at, ProblemCode::Shape, msg)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

/// One answer, read as its blank's type.
fn answer(b: &BlankDef, v: &Value, at: &str) -> Result<Filling, Problem> {
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    match b.ty {
        BlankType::Part => {
            let (Some(device), Some(part)) = (field("device"), field("part")) else {
                return Err(bad(at, "a part is { \"device\": \"d_…\", \"part\": \"main\" }"));
            };
            if !doc::is_device(&device) {
                return Err(bad(at, format!("`{device}` is not a device id")));
            }
            Ok(Filling::Target(Target::Part { device, part }))
        }
        BlankType::Group => {
            let (Some(place), Some(kind)) = (field("place"), field("kind").or_else(|| b.kind.clone())) else {
                return Err(bad(at, "a group is { \"place\": \"p_…\", \"kind\": \"light\" }"));
            };
            if !doc::is_place(&place) {
                return Err(bad(at, format!("`{place}` is not a place id")));
            }
            let inner = v.get("include_inner_places").and_then(Value::as_bool);
            Ok(Filling::Target(Target::Group {
                place,
                kind,
                include_inner_places: inner,
            }))
        }
        BlankType::Value => {
            let (Some(device), Some(part)) = (field("device"), field("part")) else {
                return Err(bad(
                    at,
                    "a value is { \"device\", \"part\", \"capability\", \"value\" }",
                ));
            };
            if !doc::is_device(&device) {
                return Err(bad(at, format!("`{device}` is not a device id")));
            }
            let Some(capability) = field("capability").or_else(|| b.capability.clone()) else {
                return Err(Problem::new(
                    at,
                    ProblemCode::MissingArgument,
                    "say which capability",
                ));
            };
            let only = Catalogue::get()
                .capability(&capability)
                .filter(|c| c.values.len() == 1)
                .map(|c| c.values[0].id.clone());
            let Some(value) = field("value").or(only) else {
                return Err(Problem::new(at, ProblemCode::MissingArgument, "say which value"));
            };
            Ok(Filling::Value(ValueRef::Ref {
                device,
                part,
                capability,
                value,
            }))
        }
        BlankType::Number => match v {
            Value::Number(n) => Ok(Filling::Expr(Expr::Number {
                number: n.as_f64().unwrap_or(0.0),
                unit: b.unit.clone(),
            })),
            _ => literal(v, at),
        },
        BlankType::Duration => match text(v) {
            Some(s) if doc::is_duration(&s) => Ok(Filling::Expr(Expr::Duration { duration: s })),
            Some(s) => Err(bad(at, format!("`{s}` is not a duration such as PT5M"))),
            None => literal(v, at),
        },
        BlankType::TimeOfDay => match text(v) {
            Some(s) if doc::is_time_of_day(&s) => Ok(Filling::Expr(Expr::TimeOfDay { time_of_day: s })),
            Some(s) => Err(bad(at, format!("`{s}` is not a time of day such as 22:30"))),
            None => literal(v, at),
        },
        BlankType::Person => match text(v) {
            Some(s) if doc::is_person(&s) => Ok(Filling::Expr(Expr::Person { person: s })),
            Some(s) => Err(bad(at, format!("`{s}` is not a person id"))),
            None => literal(v, at),
        },
        BlankType::Option => match text(v) {
            Some(s) => Ok(Filling::Expr(Expr::Opt { option: s })),
            None => literal(v, at),
        },
    }
}

fn literal(v: &Value, at: &str) -> Result<Filling, Problem> {
    match doc::parse_expr(v) {
        Ok(e) => Ok(Filling::Expr(e)),
        Err(_) => Err(bad(at, "this answer does not fit the blank")),
    }
}

fn sub_expr(e: &mut Expr, f: &Fill) {
    if let Expr::Blank { blank } = e {
        if let Some(x) = f.expr(blank) {
            *e = x;
        }
        return;
    }
    match e {
        Expr::Value { value } => sub_vref(value, f),
        Expr::About { of, .. } | Expr::History { of, .. } => sub_vref(of, f),
        Expr::Count { count, equals, .. }
        | Expr::Names {
            names: count, equals, ..
        } => {
            sub_target(count, f);
            if let Some(eq) = equals {
                sub_expr(eq, f);
            }
        }
        Expr::List { list } => list.iter_mut().for_each(|x| sub_expr(x, f)),
        Expr::Op { args, .. } | Expr::Fn { args: Some(args), .. } => {
            args.iter_mut().for_each(|x| sub_expr(x, f))
        }
        _ => {}
    }
}

fn sub_target(t: &mut Target, f: &Fill) {
    if let Target::Blank { blank } = t
        && let Some(x) = f.target(blank)
    {
        *t = x;
    }
}

fn sub_vref(v: &mut ValueRef, f: &Fill) {
    if let ValueRef::Blank { blank } = v
        && let Some(x) = f.value(blank)
    {
        *v = x;
    }
}

fn sub_dur(d: &mut Option<Dur>, f: &Fill) {
    if let Some(Dur::Blank { blank }) = d
        && let Some(s) = f.duration(blank)
    {
        *d = Some(Dur::Iso(s));
    }
}

fn sub_args(args: &mut Option<BTreeMap<String, Expr>>, f: &Fill) {
    for e in args.iter_mut().flat_map(|a| a.values_mut()) {
        sub_expr(e, f);
    }
}

fn sub_trigger(t: &mut Trigger, f: &Fill) {
    match &mut t.what {
        When::ValueChanges {
            value,
            from,
            to,
            hold,
        } => {
            sub_vref(value, f);
            for e in [from, to].into_iter().flatten() {
                sub_expr(e, f);
            }
            sub_dur(hold, f);
        }
        When::BecomesTrue { expr, hold } => {
            sub_expr(expr, f);
            sub_dur(hold, f);
        }
        When::Event { target, data, .. } => {
            sub_target(target, f);
            sub_args(data, f);
        }
        _ => {}
    }
}

fn sub_reminder(r: &mut Reminder, f: &Fill) {
    let mut a = Some(r.after.clone());
    sub_dur(&mut a, f);
    if let Some(a) = a {
        r.after = a;
    }
    sub_steps(&mut r.steps, f);
}

fn sub_steps(steps: &mut [Step], f: &Fill) {
    for s in steps {
        match &mut s.what {
            Do::Command {
                target,
                args,
                timeout,
                retry,
                failed,
                ..
            } => {
                sub_target(target, f);
                sub_args(args, f);
                sub_dur(timeout, f);
                if let Some(r) = retry {
                    let mut g = Some(r.gap.clone());
                    sub_dur(&mut g, f);
                    if let Some(g) = g {
                        r.gap = g;
                    }
                }
                if let Some(e) = failed {
                    sub_steps(e, f);
                }
            }
            Do::Delay { dur } => sub_expr(dur, f),
            Do::WaitUntil {
                expr,
                hold,
                timeout,
                timed_out,
                reminder,
                ..
            } => {
                sub_expr(expr, f);
                sub_dur(hold, f);
                let mut t = Some(timeout.clone());
                sub_dur(&mut t, f);
                if let Some(t) = t {
                    *timeout = t;
                }
                if let Some(e) = timed_out {
                    sub_steps(e, f);
                }
                if let Some(r) = reminder {
                    sub_reminder(r, f);
                }
            }
            Do::WaitFor {
                trigger,
                timeout,
                timed_out,
                reminder,
                ..
            } => {
                if let Some(e) = timed_out {
                    sub_steps(e, f);
                }
                if let Some(r) = reminder {
                    sub_reminder(r, f);
                }
                sub_trigger(trigger, f);
                let mut t = Some(timeout.clone());
                sub_dur(&mut t, f);
                if let Some(t) = t {
                    *timeout = t;
                }
            }
            Do::If { branches, otherwise } => {
                for b in branches {
                    sub_expr(&mut b.when, f);
                    sub_steps(&mut b.then, f);
                }
                if let Some(e) = otherwise {
                    sub_steps(e, f);
                }
            }
            Do::Repeat {
                count,
                while_,
                until,
                for_each,
                timeout,
                steps,
                ..
            } => {
                for e in [count, while_, until].into_iter().flatten() {
                    sub_expr(e, f);
                }
                if let Some(fe) = for_each {
                    sub_expr(&mut fe.items, f);
                }
                sub_dur(timeout, f);
                sub_steps(steps, f);
            }
            Do::Parallel { branches, .. } => {
                for b in branches {
                    sub_steps(b, f);
                }
            }
            Do::Set { value, .. } => sub_expr(value, f),
            Do::RunRoutine { args, .. } => sub_args(args, f),
            Do::Notify {
                title,
                message,
                wait,
                picture,
                ..
            } => {
                for p in title.iter_mut().flatten().chain(message.iter_mut()) {
                    if let doc::TextPart::Expr { expr } = p {
                        sub_expr(expr, f);
                    }
                }
                sub_dur(wait, f);
                if let Some(t) = picture {
                    sub_target(t, f);
                }
            }
            Do::SendMessage {
                text,
                wait,
                picture,
                failed,
                ..
            } => {
                for p in text.iter_mut() {
                    if let doc::TextPart::Expr { expr } = p {
                        sub_expr(expr, f);
                    }
                }
                sub_dur(wait, f);
                if let Some(t) = picture {
                    sub_target(t, f);
                }
                if let Some(e) = failed {
                    sub_steps(e, f);
                }
            }
            Do::WebRequest {
                service,
                path,
                headers,
                body,
                timeout,
                failed,
                ..
            } => {
                sub_target(service, f);
                let parts = path
                    .iter_mut()
                    .flatten()
                    .chain(body.iter_mut().flatten())
                    .chain(headers.iter_mut().flat_map(|h| h.value.iter_mut()));
                for p in parts {
                    if let doc::TextPart::Expr { expr } = p {
                        sub_expr(expr, f);
                    }
                }
                sub_dur(timeout, f);
                if let Some(steps) = failed {
                    sub_steps(steps, f);
                }
            }
            Do::AskAi {
                ai,
                prompt,
                timeout,
                failed,
                ..
            } => {
                sub_target(ai, f);
                for p in prompt.iter_mut() {
                    if let doc::TextPart::Expr { expr } = p {
                        sub_expr(expr, f);
                    }
                }
                sub_dur(timeout, f);
                if let Some(e) = failed {
                    sub_steps(e, f);
                }
            }
            Do::Say {
                text,
                voice,
                on,
                retry,
                failed,
                ..
            } => {
                for p in text.iter_mut() {
                    if let doc::TextPart::Expr { expr } = p {
                        sub_expr(expr, f);
                    }
                }
                sub_target(voice, f);
                on.iter_mut().for_each(|t| sub_target(t, f));
                if let Some(r) = retry {
                    let mut g = Some(r.gap.clone());
                    sub_dur(&mut g, f);
                    if let Some(g) = g {
                        r.gap = g;
                    }
                }
                if let Some(e) = failed {
                    sub_steps(e, f);
                }
            }
            Do::Snapshot { targets, .. } => targets.iter_mut().for_each(|t| sub_target(t, f)),
            Do::Restore { transition, .. } => sub_dur(transition, f),
            Do::ApplyScene { .. }
            | Do::Stop { .. }
            | Do::Presence { .. }
            | Do::SwitchRule { .. }
            | Do::SetHomeMode { .. }
            | Do::StopRuns { .. } => {}
        }
    }
}
