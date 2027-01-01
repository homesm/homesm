//! A rule started as one of its triggers would have, for the past of a
//! demo's home (homesm-core's demo/maker.rs): the story says what happened
//! at a moment, a leak or a bell, and the rule's own run then writes what
//! the home did. No part of the API leads here.

use homesm_base::time::parse_rfc3339;
use serde_json::{Map, Value, json};

use super::{Carry, Engine};
use crate::calendar::{CalItem, Detail, Reader};
use crate::doc::{self, Document, ValueRef, When};
use crate::value::{CalFacts, Facts, Val};
use crate::{DocKind, Home};

/// A condition's values as one line reads them: the outermost ones, which
/// say which part of it did not hold, and no more than a few.
fn in_short<V: std::fmt::Display>(values: &std::collections::BTreeMap<String, V>) -> String {
    const SHOWN: usize = 6;
    const LONGEST: usize = 60;
    let mut all: Vec<(&String, &V)> = values.iter().collect();
    all.sort_by_key(|(at, _)| at.matches('/').count());
    let mut out: Vec<String> = all
        .iter()
        .take(SHOWN)
        .map(|(at, v)| {
            let v = v.to_string();
            match v.char_indices().nth(LONGEST) {
                Some((i, _)) => format!("{at} = {}…", &v[..i]),
                None => format!("{at} = {v}"),
            }
        })
        .collect();
    if all.len() > SHOWN {
        out.push(format!("and {} more in the run's trace", all.len() - SHOWN));
    }
    out.join(", ")
}

/// Why a rule told to start did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStarted {
    /// There is no such rule or trigger, or its facts cannot be read.
    Wrong(String),
    /// The rule left the start out: its condition did not hold, it runs
    /// already, it ran too short a time ago.
    LeftOut(String),
}

impl Engine {
    /// Starts the rule `rule` now as its trigger `trigger` would have: its
    /// condition, its mode and its limits hold as always, its trace and its
    /// story name the trigger. The facts are those the trigger's own
    /// document says; `given` changes or adds some. The run's id, or why
    /// there is none.
    pub fn fire_told(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        trigger: &str,
        given: &Map<String, Value>,
    ) -> Result<String, NotStarted> {
        let wrong = NotStarted::Wrong;
        let Some(e) = self.docs.get(&(DocKind::Rule, rule.to_owned())) else {
            return Err(wrong(format!("there is no rule {rule}")));
        };
        if let Some(p) = e.problems.iter().find(|p| p.code.breaks()) {
            return Err(wrong(format!(
                "{rule} has problems and does not run: {} {}",
                p.at, p.message
            )));
        }
        let Some(doc) = e.doc.clone() else {
            return Err(wrong(format!("{rule} cannot be read")));
        };
        let Document::Rule(r) = doc.as_ref() else {
            return Err(wrong(format!("{rule} is no rule")));
        };
        if !r.enabled {
            return Err(wrong(format!("{rule} is switched off")));
        }
        let Some(i) = r.when.iter().position(|t| t.id == trigger) else {
            let has: Vec<&str> = r.when.iter().map(|t| t.id.as_str()).collect();
            return Err(wrong(format!(
                "{rule} has no trigger {trigger:?}: it has {}",
                if has.is_empty() {
                    "none".to_owned()
                } else {
                    has.join(", ")
                }
            )));
        };
        let facts = self
            .facts_told(home, now, trigger, &r.when[i].what, given)
            .map_err(wrong)?;
        let before = self
            .docs
            .get(&(DocKind::Rule, rule.to_owned()))
            .and_then(|e| e.traces.front())
            .map(|t| t.run.clone());
        let runs: Vec<u64> = self.runs.keys().copied().collect();
        let started = self.fire_carry(home, now, rule, i as u8, facts, None, Carry::default());
        let run = self
            .runs
            .iter()
            .find(|(k, x)| x.kind == DocKind::Rule && x.doc_id == rule && !runs.contains(k))
            .map(|(_, x)| x.id.clone());
        self.pump(home, now);
        if started {
            return run.ok_or_else(|| {
                NotStarted::LeftOut(format!("{rule} runs already: this start waits its turn"))
            });
        }
        let why = self
            .docs
            .get(&(DocKind::Rule, rule.to_owned()))
            .and_then(|e| e.traces.front())
            .filter(|t| Some(&t.run) != before.as_ref() || t.trigger.facts.contains_key("times"))
            .map_or("it did not start".to_owned(), |t| {
                let note = t.trigger.facts.get("note").and_then(Value::as_str);
                let mut why = note.unwrap_or("it did not start").to_owned();
                if let Some(c) = &t.condition
                    && !c.values.is_empty()
                {
                    why = format!("{why}: {}", in_short(&c.values));
                }
                why
            });
        Err(NotStarted::LeftOut(why))
    }

    /// The facts the trigger `what` starts a run with, with those `given`.
    fn facts_told(
        &mut self,
        home: &dyn Home,
        now: i64,
        id: &str,
        what: &When,
        given: &Map<String, Value>,
    ) -> Result<Facts, String> {
        let mut f = match what {
            When::ValueChanges { value, to, .. } => {
                let new = match to {
                    Some(to) => self.eval_free(home, now, to, None, false).0,
                    None => None,
                };
                match value {
                    ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    } => self.value_facts(home, now, id, device, part, capability, value, new, None),
                    _ => Facts {
                        value: new,
                        ..Facts::default()
                    },
                }
            }
            When::Event {
                target,
                capability,
                event,
                ..
            } => {
                let at = serde_json::to_value(target).unwrap_or(Value::Null);
                let part = |k: &str| at[k].as_str().unwrap_or_default().to_owned();
                self.event_facts(
                    home,
                    now,
                    id,
                    &part("device"),
                    &part("part"),
                    capability,
                    event,
                    &Default::default(),
                )
            }
            When::Message { .. } => {
                return Err(format!(
                    "the trigger {id:?} hears a message: write the message in the chat, and the rule starts by itself"
                ));
            }
            _ => Facts::default(),
        };
        f.id = Some(id.to_owned());
        f.at = now;
        if let When::Calendar(c) = what {
            // The reader's level is that of the calendar the trigger hears.
            let of = c.calendars.as_ref().and_then(|l| l.first()).cloned();
            f.calendar = Some(Box::new(told_event(now, c.moment, of, given)?));
        }
        for (k, v) in given {
            let text = || {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("facts: {k} is a text"))
            };
            match k.as_str() {
                "value" => f.value = Some(self.told_value(home, now, k, v)?),
                "previous_value" => f.previous = Some(self.told_value(home, now, k, v)?),
                "person" => f.person = Some(text()?),
                "device" => {
                    let d = text()?;
                    // A rule reads the device's name; a name may be told as well.
                    match home.device(&d) {
                        Some(x) => {
                            f.device_name = Some(x.name);
                            f.device = Some(d);
                        }
                        None => f.device_name = Some(d),
                    }
                }
                "part" => f.part = Some(text()?),
                "event" => f.event = Some(text()?),
                "item" => {
                    f.extra.insert("data".into(), json!({ "text": text()? }));
                }
                k if k.starts_with("event_") && f.calendar.is_some() => {}
                _ => {
                    return Err(format!(
                        "facts: the trigger {id:?} has no {k}: value, previous_value, person, device, part, event, item, or an event's event_title and the like"
                    ));
                }
            }
        }
        // Who arrived, as the run of an arrival keeps it.
        if let (When::Presence { change, .. }, Some(p)) = (what, f.person.clone())
            && matches!(change, doc::PresenceChange::Arrives)
        {
            f.extra.insert("arrival".into(), json!(p));
        }
        Ok(f)
    }

    fn told_value(&mut self, home: &dyn Home, now: i64, k: &str, v: &Value) -> Result<Val, String> {
        let e = doc::parse_expr(v)
            .map_err(|_| format!("facts: {k} is a value as rules write it: {{\"bool\": true}}, {{\"number\": 21.5, \"unit\": \"celsius\"}}, {{\"option\": \"home\"}}, {{\"text\": \"…\"}}"))?;
        self.eval_free_as(home, now, &e, None, false, None::<&Reader>)
            .0
            .ok_or_else(|| format!("facts: {k} has no value now"))
    }
}

/// The event of a calendar trigger, as `given` tells it.
fn told_event(
    now: i64,
    moment: doc::Moment,
    calendar: Option<String>,
    given: &Map<String, Value>,
) -> Result<CalFacts, String> {
    let text = |k: &str| given.get(k).and_then(Value::as_str).map(str::to_owned);
    let at = |k: &str| match text(k) {
        None => Ok(None),
        Some(s) => parse_rfc3339(&s)
            .map(Some)
            .ok_or_else(|| format!("facts: {k} is a moment: \"@at:-0d 10:00\"")),
    };
    let starts = at("event_starts")?.unwrap_or(now);
    let ends = at("event_ends")?.unwrap_or(starts + homesm_base::time::HOUR);
    if let Some(k) = given.keys().find(|k| {
        k.starts_with("event_")
            && ![
                "event_title",
                "event_starts",
                "event_ends",
                "event_all_day",
                "event_place",
                "event_calendar",
                "event_calendar_id",
                "event_people",
            ]
            .contains(&k.as_str())
    }) {
        return Err(format!("facts: {k} cannot be told"));
    }
    let id = text("event_calendar_id").or(calendar).unwrap_or_default();
    Ok(CalFacts {
        item: CalItem {
            calendar: id,
            event: "told".into(),
            occurrence: "told".into(),
            starts,
            ends,
            all_day: given
                .get("event_all_day")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            title: text("event_title"),
            place: text("event_place"),
            people: given
                .get("event_people")
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
            busy: true,
            detail: Detail::Full,
            ..CalItem::default()
        },
        calendar_name: text("event_calendar"),
        moment,
        planned: now,
        fields: Vec::new(),
    })
}
