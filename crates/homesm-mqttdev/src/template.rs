//! Home Assistant's templates (`docs/modules/mqtt.md#templates`): the
//! common forms compiled to a path when a config is read, so that most
//! messages never touch a template engine; the rest run in HomeSM's own
//! small Jinja (`jinja.rs`), sandboxed with a step budget and size limits.
//!
//! The common forms: `{{ value }}`, `{{ value_json.x }}`, `value_json.x.y`,
//! `value_json['x']`, `value_json[0]`, with the filters `float`, `int`,
//! `round(n)`, `lower`, `upper`, `default(v)` and `is_defined`.

use serde_json::Value;

use crate::jinja::V;

/// The longest result kept, in characters.
pub const MAX_OUTPUT: usize = 255;
/// The longest template run, in bytes.
pub const MAX_TEMPLATE: usize = 4096;

/// One step of a path: a field or an index.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Field(String),
    Index(usize),
}

/// A filter of the common forms.
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Float,
    Int,
    Round(u32),
    Lower,
    Upper,
    Default(Value),
    IsDefined,
}

/// A template, compiled.
#[derive(Debug, Clone, PartialEq)]
pub enum Template {
    /// The payload as it came.
    Value(Vec<Filter>),
    /// A path into the payload's JSON.
    Path(Vec<Key>, Vec<Filter>),
    /// Anything else, for the engine.
    Engine(String),
}

fn filters(rest: &str) -> Option<Vec<Filter>> {
    let mut out = Vec::new();
    for f in rest.split('|').map(str::trim).filter(|f| !f.is_empty()) {
        let (name, arg) = match f.split_once('(') {
            Some((n, a)) => (n.trim(), Some(a.strip_suffix(')')?.trim())),
            None => (f, None),
        };
        out.push(match (name, arg) {
            ("float", None | Some("")) => Filter::Float,
            ("int", None | Some("")) => Filter::Int,
            ("round", None) => Filter::Round(0),
            ("round", Some(n)) => Filter::Round(n.parse().ok().filter(|n| *n <= 10)?),
            ("lower", None) => Filter::Lower,
            ("upper", None) => Filter::Upper,
            ("is_defined", None) => Filter::IsDefined,
            ("default", Some(a)) => Filter::Default(literal(a)?),
            _ => return None,
        });
    }
    Some(out)
}

fn literal(a: &str) -> Option<Value> {
    let a = a.trim();
    if let Some(s) = a.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Some(Value::String(s.to_owned()));
    }
    serde_json::from_str(a).ok()
}

fn path(expr: &str) -> Option<Vec<Key>> {
    let mut keys = Vec::new();
    let mut rest = expr;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            let name = &r[..end];
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            keys.push(Key::Field(name.to_owned()));
            rest = &r[end..];
        } else {
            let r = rest.strip_prefix('[')?;
            let end = r.find(']')?;
            let inner = r[..end].trim();
            let key = if let Some(s) = inner
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .or_else(|| inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            {
                Key::Field(s.to_owned())
            } else {
                Key::Index(inner.parse().ok()?)
            };
            keys.push(key);
            rest = &r[end + 1..];
        }
    }
    Some(keys)
}

impl Template {
    pub fn compile(src: &str) -> Template {
        let s = src.trim();
        let simple = s
            .strip_prefix("{{")
            .and_then(|x| x.strip_suffix("}}"))
            .filter(|x| !x.contains("{{") && !x.contains("}}") && !s.contains("{%"));
        if let Some(inner) = simple {
            let (expr, rest) = match inner.split_once('|') {
                Some((e, r)) => (e.trim(), r),
                None => (inner.trim(), ""),
            };
            if let Some(fs) = filters(rest) {
                if expr == "value" {
                    return Template::Value(fs);
                }
                if let Some(p) = expr.strip_prefix("value_json").and_then(path) {
                    return Template::Path(p, fs);
                }
            }
        }
        Template::Engine(src.to_owned())
    }

    pub fn is_compiled(&self) -> bool {
        !matches!(self, Template::Engine(_))
    }

    /// The template's result for a payload, or none when it fails: a path
    /// that is not there, a filter that cannot apply, the engine's error.
    pub fn render(&self, payload: &str, json: Option<&Value>) -> Option<String> {
        let out = match self {
            Template::Value(fs) => apply(Some(Value::String(payload.to_owned())), fs)?,
            Template::Path(keys, fs) => {
                let mut v = json?;
                let mut found = true;
                for k in keys {
                    let next = match k {
                        Key::Field(f) => v.get(f),
                        Key::Index(i) => v.get(i),
                    };
                    match next {
                        Some(n) => v = n,
                        None => {
                            found = false;
                            break;
                        }
                    }
                }
                apply(found.then(|| v.clone()), fs)?
            }
            Template::Engine(src) => engine(src, payload, json)?,
        };
        Some(out.chars().take(MAX_OUTPUT).collect())
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

fn apply(mut v: Option<Value>, fs: &[Filter]) -> Option<String> {
    for f in fs {
        v = match (f, v) {
            (Filter::Default(d), None | Some(Value::Null)) => Some(d.clone()),
            (Filter::Default(_), Some(x)) => Some(x),
            (Filter::IsDefined, x) => Some(x?),
            (_, None) => return None,
            (Filter::Float, Some(x)) => Some(serde_json::json!(number(&x)?)),
            (Filter::Int, Some(x)) => Some(serde_json::json!(number(&x)?.trunc() as i64)),
            (Filter::Round(n), Some(x)) => {
                let p = 10f64.powi(i32::try_from(*n).ok()?);
                Some(serde_json::json!((number(&x)? * p).round() / p))
            }
            (Filter::Lower, Some(x)) => Some(Value::String(text(&x).to_lowercase())),
            (Filter::Upper, Some(x)) => Some(Value::String(text(&x).to_uppercase())),
        };
    }
    v.map(|x| text(&x))
}

fn engine(src: &str, payload: &str, json: Option<&Value>) -> Option<String> {
    if src.len() > MAX_TEMPLATE {
        return None;
    }
    let vars = vec![
        ("value".to_owned(), V::Str(payload.to_owned())),
        (
            "value_json".to_owned(),
            json.map(V::from_json).unwrap_or(V::Undefined),
        ),
    ];
    crate::jinja::render(src, vars).map(|s| s.trim().to_owned())
}

/// A command's template: the value it is given as `value`.
pub fn render_command(src: &str, value: &Value) -> Option<String> {
    let t = Template::compile(src);
    match &t {
        Template::Value(_) => t.render(&text(value), None),
        _ => {
            if src.len() > MAX_TEMPLATE {
                return None;
            }
            crate::jinja::render(src, vec![("value".to_owned(), V::from_json(value))])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_common_forms_are_compiled() {
        let j = json!({"temperature": 21.37, "a": {"b": [5, 6]}, "on": true, "state": "ON", "x y": 3});
        for (src, want) in [
            ("{{ value_json.temperature }}", "21.37"),
            ("{{value_json.temperature|round(1)}}", "21.4"),
            ("{{ value_json['x y'] }}", "3"),
            ("{{ value_json.a.b[1] }}", "6"),
            ("{{ value_json.state | lower }}", "on"),
            ("{{ value_json.missing | default('n/a') }}", "n/a"),
            ("{{ value_json.temperature | int }}", "21"),
            ("{{ value_json.on }}", "true"),
        ] {
            let t = Template::compile(src);
            assert!(t.is_compiled(), "{src}");
            assert_eq!(t.render("", Some(&j)).as_deref(), Some(want), "{src}");
        }
        assert_eq!(
            Template::compile("{{ value | float }}")
                .render("3.5", None)
                .as_deref(),
            Some("3.5")
        );
        assert_eq!(
            Template::compile("{{ value_json.missing }}").render("", Some(&j)),
            None
        );
        assert_eq!(
            Template::compile("{{ value_json.tempc | is_defined }}").render("", Some(&j)),
            None
        );
    }

    #[test]
    fn the_rest_runs_in_the_engine_within_its_budget() {
        let j = json!({"value": 1, "power": "12.5"});
        let t = Template::compile("{{ {0: 'off', 1: 'on'}[value_json.value] | default('unknown') }}");
        assert!(!t.is_compiled());
        assert_eq!(t.render("", Some(&j)).as_deref(), Some("on"));
        let t = Template::compile("{% if value_json.power | float > 10 %}high{% else %}low{% endif %}");
        assert_eq!(t.render("", Some(&j)).as_deref(), Some("high"));
        // A loop that would run for ever stops at its budget.
        let t = Template::compile("{% for i in range(100000000) %}x{% endfor %}");
        assert_eq!(t.render("", Some(&j)), None);
        assert_eq!(
            Template::compile("{{ value_json.nope | is_defined }}").render("", Some(&j)),
            None
        );
        assert_eq!(Template::compile("{{ broken").render("", Some(&j)), None);
    }

    #[test]
    fn commands_get_their_value() {
        assert_eq!(render_command("{{ value }}", &json!(42)).as_deref(), Some("42"));
        assert_eq!(
            render_command(r#"{"state": "{{ value }}"}"#, &json!("ON")).as_deref(),
            Some(r#"{"state": "ON"}"#)
        );
        assert_eq!(
            render_command("{{ (value * 2.55) | round(0) | int }}", &json!(100)).as_deref(),
            Some("255")
        );
    }
}
