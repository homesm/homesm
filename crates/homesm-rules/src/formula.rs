//! Formulas: one expression of the rules' language that a helper of the
//! core is worked out from (architecture.md, "Derived values"). It is
//! checked as a rule's expression is, when the helper is saved. It reads
//! values of the home, their quality and counts of parts, and nothing that
//! changes with time or presence, so its result changes only when a value
//! it reads changes: it is worked out again then, and never in between.

use homesm_base::Data;
use homesm_base::time::now_ms;
use serde_json::Value;

use crate::check::{self, Ty};
use crate::doc::{self, About, Expr, Target, ValueRef, ptr};
use crate::eval::{Ctx, eval};
use crate::value::{Val, from_stored};
use crate::{Home, Problem, ProblemCode};

/// Steps one evaluation of a formula may take, as for a rule's expression.
const BUDGET: u32 = 2000;

/// What a formula gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gives {
    Bool,
    /// A number; the quantity its unit measures, or `None` for a plain number.
    Number(Option<&'static str>),
}

/// A checked formula.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    expr: Expr,
    pub gives: Gives,
}

/// A value a formula reads: device, part, capability, value.
pub type ValueKey = (String, String, String, String);

/// Reads and checks a formula against the home.
pub fn check_formula(json: &Value, home: &dyn Home) -> Result<Formula, Vec<Problem>> {
    let expr = doc::parse_expr(json)?;
    let mut problems = Vec::new();
    allowed(&expr, "", &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }
    let (ty, problems) = check::check_expr(&expr, home);
    if !problems.is_empty() {
        return Err(problems);
    }
    let gives = match ty {
        Ty::Bool => Gives::Bool,
        Ty::Num(q) => Gives::Number(q),
        t => {
            return Err(vec![Problem::new(
                "",
                ProblemCode::WrongType,
                format!(
                    "this gives {}; a formula gives a number or true or false",
                    t.describe()
                ),
            )]);
        }
    };
    let f = Formula { expr, gives };
    if f.values().is_empty() && f.counted().is_empty() {
        return Err(vec![Problem::new(
            "",
            ProblemCode::Shape,
            "a formula reads at least one value of the home",
        )]);
    }
    Ok(f)
}

impl Formula {
    /// The expression, as the document stores it.
    pub fn json(&self) -> Value {
        serde_json::to_value(&self.expr).unwrap_or(Value::Null)
    }

    /// Every value it reads, in the order it reads them.
    pub fn values(&self) -> Vec<ValueKey> {
        let mut out = Vec::new();
        walk(&self.expr, &mut |e| {
            if let Expr::Value { value: r } | Expr::About { of: r, .. } = e
                && let ValueRef::Ref {
                    device,
                    part,
                    capability,
                    value,
                } = r
            {
                let k = (device.clone(), part.clone(), capability.clone(), value.clone());
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        });
        out
    }

    /// The capability and value of every count it makes: a change of that
    /// value on any part may change it.
    pub fn counted(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        walk(&self.expr, &mut |e| {
            if let Expr::Count {
                capability, value, ..
            }
            | Expr::Names {
                capability, value, ..
            } = e
            {
                let k = (capability.clone(), value.clone());
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        });
        out
    }

    /// The result now: `Data::Null` when it has none (a value it needs has
    /// no reading). A number is given in `unit`, or plain without one.
    pub fn eval(&self, home: &dyn Home, unit: Option<&str>) -> Data {
        let tz = home.time_zone();
        let mut rng = 0u64;
        let mut ctx = Ctx::new(home, now_ms(), &tz, &mut rng, BUDGET);
        let mut at = String::new();
        match eval(&mut ctx, &self.expr, &mut at).v {
            Some(Val::Bool(b)) if self.gives == Gives::Bool => Data::Bool(b),
            Some(Val::Num(n, _)) if self.gives != Gives::Bool => {
                let n = unit.map_or(n, |u| from_stored(n, u));
                if n.is_finite() {
                    Data::Number(crate::value::tidy(n))
                } else {
                    Data::Null
                }
            }
            _ => Data::Null,
        }
    }
}

fn walk<'a>(e: &'a Expr, f: &mut impl FnMut(&'a Expr)) {
    f(e);
    match e {
        Expr::List { list } => list.iter().for_each(|x| walk(x, f)),
        Expr::Count { equals: Some(x), .. } | Expr::Names { equals: Some(x), .. } => walk(x, f),
        Expr::Op { args, .. } => args.iter().for_each(|x| walk(x, f)),
        Expr::Fn { args: Some(a), .. } => a.iter().for_each(|x| walk(x, f)),
        _ => {}
    }
}

/// A formula reads values and counts only: nothing that changes with time
/// or presence, no history, no variables, no trigger.
fn allowed(e: &Expr, at: &str, out: &mut Vec<Problem>) {
    let refuse = |out: &mut Vec<Problem>, what: &str| {
        out.push(Problem::new(
            at,
            ProblemCode::WrongType,
            format!("a formula is worked out when a value it reads changes, so it cannot use {what}"),
        ));
    };
    match e {
        Expr::About { about, .. } if *about != About::Quality => {
            refuse(out, "how long a value has stayed or when it was seen")
        }
        Expr::History { .. } => refuse(out, "history"),
        Expr::Var { .. } => refuse(out, "variables"),
        Expr::Trigger { .. } => refuse(out, "a trigger's facts"),
        Expr::Blank { .. } => refuse(out, "a blank"),
        Expr::Fn { .. } => refuse(out, "functions of the time, the sun or who is home"),
        Expr::Count { count, equals, .. }
        | Expr::Names {
            names: count, equals, ..
        } => {
            if !matches!(count, Target::Part { .. } | Target::Group { .. }) {
                refuse(out, "the part that fired");
            }
            if let Some(x) = equals {
                allowed(x, &ptr(at, "equals"), out);
            }
        }
        Expr::List { list } => {
            for (i, x) in list.iter().enumerate() {
                allowed(x, &doc::idx(&ptr(at, "list"), i), out);
            }
        }
        Expr::Op { args, .. } => {
            for (i, x) in args.iter().enumerate() {
                allowed(x, &doc::idx(&ptr(at, "args"), i), out);
            }
        }
        _ => {}
    }
}
