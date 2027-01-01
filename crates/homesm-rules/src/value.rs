//! Values while a rule runs: typed, numbers in the stored unit of their
//! quantity (`contracts/units.yaml`), so that 68 °F and 20 °C compare
//! equal. Conversions to and from the `Data` of the contracts, the shape
//! values have in traces, and how they read in a notification.

use std::cmp::Ordering;

use homesm_base::Color;
use homesm_base::Data;
use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::{format_duration, format_rfc3339, parse_duration, parse_rfc3339, parse_time_of_day};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::Home;

/// A unit id from the catalogue, or none for a plain number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Unit(pub Option<&'static str>);

impl Unit {
    pub const NONE: Unit = Unit(None);

    /// The catalogue's own copy of a unit id.
    pub fn named(id: &str) -> Option<Unit> {
        Catalogue::get().units.unit(id).map(|u| Unit(Some(u.id.as_str())))
    }

    pub fn symbol(self) -> &'static str {
        match self.0 {
            Some(id) => Catalogue::get()
                .units
                .unit(id)
                .map(|u| u.symbol.as_str())
                .unwrap_or(""),
            None => "",
        }
    }
}

impl Serialize for Unit {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Unit {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        Ok(s.and_then(|s| Unit::named(&s)).unwrap_or(Unit::NONE))
    }
}

/// The quantity a unit measures (`temperature`); `None` for a unit the
/// catalogue does not know.
pub(crate) fn quantity(unit: &str) -> Option<&'static str> {
    Catalogue::get().units.unit(unit).map(|u| u.quantity.as_str())
}

/// The quantity that counts things. A number in it is a plain number: it
/// compares and adds with numbers written without a unit, and with nothing
/// that has one.
pub(crate) const COUNT: &str = "count";

/// What a number in `unit` measures, for its type: its quantity, or `None`
/// for a count.
pub(crate) fn measure(unit: &str) -> Option<&'static str> {
    quantity(unit).filter(|q| *q != COUNT)
}

/// The stored unit a value in `unit` takes; none for a count.
fn stored_for(u: &str) -> Option<Unit> {
    let units = &Catalogue::get().units;
    let def = units.unit(u)?;
    if def.quantity == COUNT {
        return Some(Unit::NONE);
    }
    Unit::named(units.stored_unit(u)?)
}

/// The stored unit of a quantity.
pub(crate) fn stored_unit_of(quantity: &str) -> Option<&'static str> {
    Catalogue::get()
        .units
        .quantities
        .iter()
        .find(|q| q.id == quantity)
        .and_then(|q| Unit::named(&q.stored))
        .and_then(|u| u.0)
}

/// A number in `unit` as a value in the stored unit of its quantity.
/// `None` for a unit the catalogue does not know.
pub(crate) fn to_stored(n: f64, unit: Option<&str>) -> Option<(f64, Unit)> {
    let Some(u) = unit else {
        return Some((n, Unit::NONE));
    };
    let def = Catalogue::get().units.unit(u)?;
    Some((n * def.factor + def.offset, stored_for(u)?))
}

/// A difference in `unit` (2 °F warmer) in the stored unit: no offset.
pub(crate) fn delta_to_stored(n: f64, unit: Option<&str>) -> Option<(f64, Unit)> {
    let Some(u) = unit else {
        return Some((n, Unit::NONE));
    };
    let def = Catalogue::get().units.unit(u)?;
    Some((n * def.factor, stored_for(u)?))
}

/// A value in the stored unit, in `unit`.
pub(crate) fn from_stored(n: f64, unit: &str) -> f64 {
    match Catalogue::get().units.unit(unit) {
        Some(u) if u.factor != 0.0 => (n - u.offset) / u.factor,
        _ => n,
    }
}

/// One remembered setting of a `snapshot` step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snap {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
    pub data: Data,
}

/// The characters of a person's words a run holds at most: `trigger.text`
/// and a `reply_into` are the first 1,000 (docs/contracts/rules.md, "Chat").
pub(crate) const MAX_SAID_CHARS: usize = 1000;

/// What every written form of a person's words is: a trace, a note, a kept
/// run (docs/contracts/rules.md, "Saved nowhere").
pub(crate) fn placeholder(chars: usize) -> String {
    format!("‹message, {chars} characters›")
}

/// A person's words from a chat message, held in memory only. Every way it
/// is written (its `Debug`, its serialized form, a trace) is the
/// [`placeholder`]; read back (a run kept across a restart) it has no text,
/// and a run has no value for it.
#[derive(Clone, PartialEq)]
pub(crate) struct Said {
    text: Option<String>,
    chars: usize,
    /// Who wrote them and the message they came from: not words.
    from: Option<(String, String)>,
}

impl Said {
    /// The words, their first [`MAX_SAID_CHARS`] characters; `from` is the
    /// writer and the message.
    pub fn new(text: &str, from: Option<(String, String)>) -> Said {
        let text: String = text.chars().take(MAX_SAID_CHARS).collect();
        Said {
            chars: text.chars().count(),
            text: Some(text),
            from,
        }
    }
    /// Words made from these (lower case, joined), from the same writer.
    pub fn derived(&self, text: String) -> Said {
        Said::new(&text, self.from.clone())
    }
    /// The words, while they are held; `None` once a restart lost them.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
    pub fn chars(&self) -> usize {
        self.chars
    }
    /// The writer and the message they came from.
    pub fn from(&self) -> Option<&(String, String)> {
        self.from.as_ref()
    }
    pub fn placeholder(&self) -> String {
        placeholder(self.chars)
    }
}

impl std::fmt::Debug for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.placeholder())
    }
}

impl Serialize for Said {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.placeholder())
    }
}

impl<'de> Deserialize<'de> for Said {
    /// Read back from a kept run: the count of characters stays, the words
    /// do not.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let chars = s
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        Ok(Said {
            text: None,
            chars,
            from: None,
        })
    }
}

/// A typed value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub(crate) enum Val {
    Bool(bool),
    /// In the stored unit of its quantity.
    Num(f64, Unit),
    Text(String),
    Opt(String),
    /// Milliseconds.
    Duration(i64),
    /// Seconds since midnight.
    TimeOfDay(u32),
    Color(Color),
    Person(String),
    /// Where a person may be: the home's place or a zone's id.
    Place(String),
    /// Milliseconds since 1970 UTC.
    Instant(i64),
    List(Vec<Val>),
    Snapshot(Vec<Snap>),
    /// A person's words: text whose every written form is the placeholder.
    Words(Said),
}

impl Val {
    /// The text of a text, or of words while they are held.
    pub fn text(&self) -> Option<&str> {
        match self {
            Val::Text(t) => Some(t),
            Val::Words(w) => w.text(),
            _ => None,
        }
    }

    /// Whether it holds a person's words, itself or in a list.
    pub fn has_words(&self) -> bool {
        match self {
            Val::Words(_) => true,
            Val::List(items) => items.iter().any(Val::has_words),
            _ => false,
        }
    }

    /// Whether it holds words a restart lost.
    pub fn lost_words(&self) -> bool {
        match self {
            Val::Words(w) => w.text().is_none(),
            Val::List(items) => items.iter().any(Val::lost_words),
            _ => false,
        }
    }

    /// The words it holds, itself or in a list.
    pub fn words(&self) -> Vec<&Said> {
        match self {
            Val::Words(w) => vec![w],
            Val::List(items) => items.iter().flat_map(Val::words).collect(),
            _ => Vec::new(),
        }
    }

    /// A number for comparisons and crossings: the value, milliseconds or seconds.
    pub fn scalar(&self) -> Option<f64> {
        match self {
            Val::Num(n, _) => Some(*n),
            Val::Duration(ms) | Val::Instant(ms) => Some(*ms as f64),
            Val::TimeOfDay(s) => Some(*s as f64),
            _ => None,
        }
    }
}

fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn same_unit(a: Unit, b: Unit) -> bool {
    match (a.0, b.0) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y || quantity(x) == quantity(y),
        _ => false,
    }
}

/// Whether two values are equal; `None` when they cannot be compared.
pub(crate) fn equal(a: &Val, b: &Val) -> Option<bool> {
    Some(match (a, b) {
        (Val::Bool(x), Val::Bool(y)) => x == y,
        (Val::Num(x, ux), Val::Num(y, uy)) => {
            if !same_unit(*ux, *uy) {
                return None;
            }
            same_number(*x, *y)
        }
        (Val::Text(_) | Val::Words(_), Val::Text(_) | Val::Words(_)) => a.text()? == b.text()?,
        (Val::Opt(x), Val::Opt(y)) | (Val::Person(x), Val::Person(y)) | (Val::Place(x), Val::Place(y)) => {
            x == y
        }
        (Val::Duration(x), Val::Duration(y)) | (Val::Instant(x), Val::Instant(y)) => x == y,
        (Val::TimeOfDay(x), Val::TimeOfDay(y)) => x == y,
        (Val::Color(x), Val::Color(y)) => x.to_rgb() == y.to_rgb(),
        (Val::List(x), Val::List(y)) => {
            if x.len() != y.len() {
                return Some(false);
            }
            for (p, q) in x.iter().zip(y) {
                if !equal(p, q)? {
                    return Some(false);
                }
            }
            true
        }
        _ => return None,
    })
}

/// The order of two numbers, durations, instants or times of day.
pub(crate) fn compare(a: &Val, b: &Val) -> Option<Ordering> {
    match (a, b) {
        (Val::Num(x, ux), Val::Num(y, uy)) => {
            if !same_unit(*ux, *uy) {
                return None;
            }
            if same_number(*x, *y) {
                Some(Ordering::Equal)
            } else {
                x.partial_cmp(y)
            }
        }
        (Val::Duration(x), Val::Duration(y)) | (Val::Instant(x), Val::Instant(y)) => Some(x.cmp(y)),
        (Val::TimeOfDay(x), Val::TimeOfDay(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

/// A value of the home as a typed value, by the catalogue's type of it.
pub(crate) fn from_data(d: &Data, kind: Option<ValueType>, unit: Option<&str>) -> Option<Val> {
    let kind = match kind {
        Some(k) => k,
        None => match d {
            Data::Bool(_) => ValueType::Boolean,
            Data::Number(_) => ValueType::Number,
            Data::Text(_) => ValueType::Text,
            Data::Color(_) => ValueType::Color,
            Data::Null => return None,
        },
    };
    Some(match (kind, d) {
        (ValueType::Boolean, Data::Bool(b)) => Val::Bool(*b),
        (ValueType::Number | ValueType::Integer, Data::Number(n)) => {
            let (n, u) = to_stored(*n, unit)?;
            Val::Num(n, u)
        }
        (ValueType::Enum, Data::Text(s)) => Val::Opt(s.clone()),
        (ValueType::Text, Data::Text(s)) => Val::Text(s.clone()),
        (ValueType::Instant, Data::Number(n)) => Val::Instant(*n as i64),
        (ValueType::Instant, Data::Text(s)) => Val::Instant(parse_rfc3339(s)?),
        (ValueType::Duration, Data::Text(s)) => Val::Duration(parse_duration(s)?),
        (ValueType::Duration, Data::Number(n)) => Val::Duration((*n * 1000.0) as i64),
        (ValueType::Color, Data::Color(c)) => Val::Color(c.clone()),
        (ValueType::TimeOfDay, Data::Text(s)) => Val::TimeOfDay(parse_time_of_day(s)?),
        _ => return None,
    })
}

/// The type and unit of a capability's value in the catalogue.
pub(crate) fn value_def(capability: &str, value: &str) -> (Option<ValueType>, Option<&'static str>) {
    match Catalogue::get()
        .capability(capability)
        .and_then(|c| c.value(value))
    {
        Some(v) => (Some(v.kind), v.unit.as_deref()),
        None => (None, None),
    }
}

/// A value as a command's argument (or an event's data), in its unit.
pub(crate) fn to_data(v: &Val, kind: Option<ValueType>, unit: Option<&str>) -> Option<Data> {
    Some(match v {
        Val::Bool(b) => Data::Bool(*b),
        Val::Num(n, _) => {
            let mut n = match unit {
                Some(u) => from_stored(*n, u),
                None => *n,
            };
            if kind == Some(ValueType::Integer) {
                n = n.round();
            }
            Data::Number(tidy(n))
        }
        Val::Text(s) | Val::Opt(s) | Val::Person(s) | Val::Place(s) => Data::Text(s.clone()),
        Val::Duration(ms) => Data::Text(format_duration(*ms)),
        Val::TimeOfDay(s) => Data::Text(format_time_of_day(*s)),
        Val::Color(c) => Data::Color(c.clone()),
        // Instants travel as text (capabilities.md).
        Val::Instant(ms) => Data::Text(format_rfc3339(*ms)),
        // Only where a conversation allows passing words on (the check).
        Val::Words(w) => Data::Text(w.text()?.to_owned()),
        Val::List(_) | Val::Snapshot(_) => return None,
    })
}

/// Rounds away the noise of unit conversions (20.000000000000004).
pub(crate) fn tidy(n: f64) -> f64 {
    if !n.is_finite() {
        return n;
    }
    let r = (n * 1e9).round() / 1e9;
    if r == 0.0 { 0.0 } else { r }
}

pub(crate) fn format_time_of_day(s: u32) -> String {
    if s.is_multiple_of(60) {
        format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    }
}

fn json_number(n: f64) -> Value {
    let n = tidy(n);
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        json!(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

/// A value as a trace shows it: in the shape of a literal, so it keeps its
/// type and unit (`{ "number": 12.5, "unit": "lux" }`).
pub(crate) fn to_json(v: &Val) -> Value {
    match v {
        Val::Bool(b) => json!({ "bool": b }),
        Val::Num(n, u) => {
            let mut m = Map::new();
            m.insert("number".into(), json_number(*n));
            if let Some(u) = u.0 {
                m.insert("unit".into(), json!(u));
            }
            Value::Object(m)
        }
        Val::Text(s) => json!({ "text": s }),
        Val::Opt(s) => json!({ "option": s }),
        Val::Duration(ms) => json!({ "duration": format_duration(*ms) }),
        Val::TimeOfDay(s) => json!({ "time_of_day": format_time_of_day(*s) }),
        Val::Color(c) => json!({ "color": c }),
        Val::Person(p) => json!({ "person": p }),
        Val::Place(p) => json!({ "place": p }),
        Val::Instant(ms) => json!({ "instant": format_rfc3339(*ms) }),
        Val::List(items) => json!({ "list": items.iter().map(to_json).collect::<Vec<_>>() }),
        Val::Snapshot(items) => json!({ "snapshot": items.len() }),
        Val::Words(w) => json!({ "words": w.placeholder() }),
    }
}

/// A plain number as text: at most two decimals, without trailing zeros.
fn plain(n: f64) -> String {
    let s = format!("{:.2}", tidy(n));
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_owned() }
}

/// A duration as words: `5 min`, `1 h 30 min`, `45 s`.
pub(crate) fn duration_words(ms: i64) -> String {
    let total_s = ms.abs() / 1000;
    let (d, h, m, s) = (
        total_s / 86_400,
        (total_s % 86_400) / 3600,
        (total_s % 3600) / 60,
        total_s % 60,
    );
    let mut parts = Vec::new();
    if d > 0 {
        parts.push(format!("{d} d"));
    }
    if h > 0 {
        parts.push(format!("{h} h"));
    }
    if m > 0 {
        parts.push(format!("{m} min"));
    }
    if s > 0 || parts.is_empty() {
        if ms.abs() < 1000 && ms != 0 {
            parts.push(format!("{} ms", ms.abs()));
        } else {
            parts.push(format!("{s} s"));
        }
    }
    let text = parts.join(" ");
    if ms < 0 { format!("-{text}") } else { text }
}

/// A value as it reads in a notification, in English; instants and times
/// in the home's time zone.
pub(crate) fn display(v: &Val, home: &dyn Home, tz: &TimeZone, now: i64) -> String {
    match v {
        Val::Bool(true) => "yes".into(),
        Val::Bool(false) => "no".into(),
        Val::Num(n, u) => {
            let shown = match u.0 {
                Some(id) => from_stored(*n, id),
                None => *n,
            };
            let sym = u.symbol();
            if sym.is_empty() {
                plain(shown)
            } else {
                format!("{} {sym}", plain(shown))
            }
        }
        Val::Text(s) => s.clone(),
        Val::Opt(s) => s.replace('_', " "),
        Val::Duration(ms) => duration_words(*ms),
        Val::TimeOfDay(s) => format_time_of_day(*s),
        Val::Color(c) => match c.to_rgb() {
            Some((r, g, b)) => format!("#{r:02x}{g:02x}{b:02x}"),
            None => "a colour".into(),
        },
        Val::Person(id) => home.person(id).map(|p| p.name).unwrap_or_else(|| id.clone()),
        Val::Place(id) => home
            .zone(id)
            .or_else(|| home.place(id).map(|p| p.name))
            .unwrap_or_else(|| id.clone()),
        Val::Instant(ms) => {
            let c = tz.civil(*ms);
            let today = tz.local_day(now) == tz.local_day(*ms);
            if today {
                format!("{:02}:{:02}", c.hour, c.minute)
            } else {
                format!(
                    "{}-{:02}-{:02} {:02}:{:02}",
                    c.year, c.month, c.day, c.hour, c.minute
                )
            }
        }
        Val::List(items) => items
            .iter()
            .map(|i| display(i, home, tz, now))
            .collect::<Vec<_>>()
            .join(", "),
        Val::Snapshot(items) => format!("{} settings", items.len()),
        // The words themselves, for what the run puts out where the check
        // let them go; notes write them with [`noted`].
        Val::Words(w) => w.text().map_or_else(|| w.placeholder(), str::to_owned),
    }
}

/// A value as a note of a trace writes it: as [`display`], with the
/// placeholder in the place of a person's words.
pub(crate) fn noted(v: &Val, home: &dyn Home, tz: &TimeZone, now: i64) -> String {
    match v {
        Val::Words(w) => w.placeholder(),
        Val::List(items) if v.has_words() => items
            .iter()
            .map(|i| noted(i, home, tz, now))
            .collect::<Vec<_>>()
            .join(", "),
        _ => display(v, home, tz, now),
    }
}

/// Facts about the trigger that started a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Facts {
    pub id: Option<String>,
    pub at: i64,
    pub value: Option<Val>,
    pub previous: Option<Val>,
    pub event: Option<String>,
    pub person: Option<String>,
    pub device: Option<String>,
    pub device_name: Option<String>,
    pub part: Option<String>,
    /// More facts for the trace: the capability, the webhook, the module.
    pub extra: Map<String, Value>,
    /// A chat message's words (`trigger.text`): a trace and a kept run
    /// write the placeholder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<Said>,
    /// The calendar event that started the run, at the level of the person
    /// who saved the rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<Box<CalFacts>>,
}

/// The facts of a calendar event that started a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CalFacts {
    pub item: crate::calendar::CalItem,
    /// Its calendar's name, as the reader sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
    pub moment: crate::doc::Moment,
    /// The instant the moment was planned for.
    pub planned: i64,
    /// `changed`: which fields changed, of those the reader sees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

impl CalFacts {
    /// What a saved run keeps of them: references and times, never the
    /// item's text; [`crate::Engine::restore_runs`] reads it again.
    pub fn without_text(&self) -> CalFacts {
        let mut c = self.clone();
        c.item.title = None;
        c.item.place = None;
        c.item.people.clear();
        c.item.tags.clear();
        c.calendar_name = None;
        c
    }
}

impl Facts {
    /// The facts as a trace shows them. A calendar event's are references
    /// and times, never its text: the core fills the text in when someone
    /// reads the trace, at that reader's level (rules.md, "Traces").
    pub fn to_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(c) = &self.calendar {
            let i = &c.item;
            m.insert(
                "calendar_item".into(),
                json!({ "calendar": i.calendar, "event": i.event, "occurrence": i.occurrence, "kind": i.kind.as_str() }),
            );
            m.insert("event_calendar_id".into(), json!(i.calendar));
            m.insert("event_id".into(), json!(i.event));
            m.insert("event_occurrence".into(), json!(i.occurrence));
            m.insert("moment".into(), json!(c.moment.as_str()));
            m.insert("planned".into(), json!(format_rfc3339(c.planned)));
            m.insert("event_starts".into(), json!(format_rfc3339(i.starts)));
            m.insert("event_ends".into(), json!(format_rfc3339(i.ends)));
            m.insert("event_all_day".into(), json!(i.all_day));
            m.insert("event_busy".into(), json!(i.busy));
            if !c.fields.is_empty() {
                m.insert("fields".into(), json!(c.fields));
            }
        }
        m.insert("at".into(), json!(format_rfc3339(self.at)));
        if let Some(d) = &self.device {
            m.insert("device".into(), json!(d));
        }
        if let Some(n) = &self.device_name {
            m.insert("device_name".into(), json!(n));
        }
        if let Some(p) = &self.part {
            m.insert("part".into(), json!(p));
        }
        if let Some(v) = &self.value {
            m.insert("value".into(), to_json(v));
        }
        if let Some(v) = &self.previous {
            m.insert("previous_value".into(), to_json(v));
        }
        if let Some(e) = &self.event {
            m.insert("event".into(), json!(e));
        }
        if let Some(p) = &self.person {
            m.insert("person".into(), json!(p));
        }
        for (k, v) in &self.extra {
            m.insert(k.clone(), v.clone());
        }
        if let Some(w) = &self.said {
            m.insert("text".into(), json!(w.placeholder()));
        }
        m
    }

    /// The part that fired, if a part did.
    pub fn part_ref(&self) -> Option<(&str, &str)> {
        Some((self.device.as_deref()?, self.part.as_deref()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_convert_and_compare() {
        let (f, u) = to_stored(68.0, Some("fahrenheit")).unwrap();
        assert_eq!(u.0, Some("celsius"));
        let c = Val::Num(20.0, Unit::named("celsius").unwrap());
        assert_eq!(equal(&Val::Num(f, u), &c), Some(true));
        let (d, _) = delta_to_stored(9.0, Some("fahrenheit")).unwrap();
        assert!((d - 5.0).abs() < 1e-9);
        assert_eq!(from_stored(100.0, "fahrenheit").round(), 212.0);
        let lux = Val::Num(20.0, Unit::named("lux").unwrap());
        assert_eq!(equal(&lux, &c), None);
        assert_eq!(compare(&Val::Num(1.0, Unit::NONE), &c), None);
        assert_eq!(to_stored(1.0, Some("parsec")), None);
    }

    #[test]
    fn words() {
        assert_eq!(duration_words(5 * 60_000), "5 min");
        assert_eq!(duration_words(90 * 60_000), "1 h 30 min");
        assert_eq!(duration_words(45_000), "45 s");
        assert_eq!(plain(21.456), "21.46");
        assert_eq!(plain(20.000000000000004), "20");
        assert_eq!(format_time_of_day(22 * 3600 + 30 * 60), "22:30");
    }

    #[test]
    fn a_persons_words_are_written_only_as_the_placeholder() {
        let said = Said::new("buy milk, please", Some(("u_amy".into(), "m_1".into())));
        let v = Val::Words(said.clone());
        assert_eq!(format!("{said:?}"), "‹message, 16 characters›");
        assert!(!format!("{v:?}").contains("milk"));
        let kept = serde_json::to_string(&v).unwrap();
        assert_eq!(kept, r#"{"t":"words","v":"‹message, 16 characters›"}"#);
        assert_eq!(to_json(&v), json!({ "words": "‹message, 16 characters›" }));
        // Read back after a restart: the count stays, the words do not.
        let back: Val = serde_json::from_str(&kept).unwrap();
        assert!(back.lost_words());
        let Val::Words(w) = &back else { panic!() };
        assert_eq!((w.text(), w.chars()), (None, 16));
        assert_eq!(to_data(&back, None, None), None);
        assert_eq!(equal(&back, &Val::Text("buy milk, please".into())), None);
        // While held, they compare and pass on as text.
        assert_eq!(equal(&v, &Val::Text("buy milk, please".into())), Some(true));
        assert_eq!(
            to_data(&v, None, None),
            Some(Data::Text("buy milk, please".into()))
        );
        let facts = Facts {
            said: Some(said),
            ..Facts::default()
        };
        assert_eq!(facts.to_json()["text"], json!("‹message, 16 characters›"));
        assert!(!serde_json::to_string(&facts).unwrap().contains("milk"));
    }

    #[test]
    fn words_are_cut_at_a_thousand_characters() {
        let long = "x".repeat(MAX_SAID_CHARS + 50);
        let said = Said::new(&long, None);
        assert_eq!(said.chars(), MAX_SAID_CHARS);
        assert_eq!(said.text().map(str::len), Some(MAX_SAID_CHARS));
        assert_eq!(said.derived(long).chars(), MAX_SAID_CHARS);
    }
}
