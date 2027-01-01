//! Devices announced in Home Assistant's discovery format, as the module
//! serves them: their configs kept as they come and go, offered in "Add a
//! device", their topics followed, their messages read through their
//! templates, and their commands sent to their command topics.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, CommandParams, Limits, OpState, Operation, Reading, RpcError, code};
use tokio::time::{Duration, Instant};

use crate::ha::{self, Entity, HaPlan};
use crate::store::Stored;
use crate::{Live, MAX_DEVICES, MAX_PENDING, Module, Pending, describe, describe_value, same};

impl Module {
    /// A config came or went: kept, and the device it belongs to, when it
    /// is added, gets its new plan, in which each energy meter goes on
    /// reading the total it read ([`ha::replan`]), unless the plan would
    /// lose parts (while its configs arrive one by one after a start, or
    /// when one is removed at its source: the device keeps what it had), or
    /// would publish what was not listed when the device was added.
    pub(crate) fn on_config(&mut self, topic: &str, payload: &[u8]) {
        // A config held already is announced again: not one arriving after a
        // start.
        let again = self.configs.configs.contains_key(topic);
        self.configs.config(topic, payload);
        let devices = self.configs.devices();
        let mut changed = Vec::new();
        // A device's config with its components comes whole: a set it names
        // again is the program's set, not one still arriving.
        let whole: Vec<String> = if again && topic.starts_with(&format!("{}/device/", ha::PREFIX)) {
            self.configs
                .configs
                .get(topic)
                .into_iter()
                .flatten()
                .filter_map(|e| ha::key_of(topic, e))
                .collect()
        } else {
            Vec::new()
        };
        for s in self.store.devices.iter_mut().filter(|s| s.ha.is_some()) {
            let Some(entities) = devices.get(&s.key) else {
                continue;
            };
            let Some(old) = &s.ha else { continue };
            // A meter goes on reading the total it read.
            let plan = ha::replan(entities, old);
            let keeps = old
                .parts
                .iter()
                .all(|p| plan.parts.iter().any(|q| q.part == p.part));
            // A command to a topic, or with a template or payload, that was
            // not listed when the device was added.
            let new_command = plan.commands.iter().any(|c| {
                !old.commands
                    .iter()
                    .any(|o| o.topic == c.topic && o.template == c.template && o.out == c.out)
            });
            if plan != *old && keeps && !new_command && !plan.parts.is_empty() {
                s.ha = Some(plan);
                changed.push(s.clone());
                continue;
            }
            // Never lose a part, never publish elsewhere unasked: the device
            // keeps what it had, and its "left out" says why.
            let new_part = plan
                .parts
                .iter()
                .any(|q| !old.parts.iter().any(|p| p.part == q.part));
            let other_set = !keeps && (new_part || whole.contains(&s.key));
            let mut kept = old.clone();
            for (when, line) in [(other_set, ha::ANOTHER_SET), (new_command, ha::OTHER_COMMANDS)] {
                if when && !kept.left_out.iter().any(|l| l == line) {
                    kept.left_out.push(line.to_owned());
                }
            }
            if kept != *old {
                s.ha = Some(kept);
                changed.push(s.clone());
            }
        }
        if !changed.is_empty() {
            self.save();
            self.watch();
            for s in changed {
                let a = self
                    .live
                    .get(&s.id)
                    .and_then(|l| l.shown)
                    .unwrap_or(Availability::Unknown);
                self.notifier.device(describe(&s, a));
            }
            self.report_health();
        }
    }

    /// The devices announced that are not added yet, by key, with their
    /// entities.
    pub(crate) fn new_announced(&self) -> Vec<(String, Vec<Entity>)> {
        self.configs
            .devices()
            .into_iter()
            .filter(|(k, _)| {
                let id = ha::device_id(k);
                !self.store.devices.iter().any(|s| s.id == id)
            })
            .filter(|(_, e)| !ha::plan(e).parts.is_empty())
            .collect()
    }

    /// Adds announced devices; the names added and what was not placed.
    pub(crate) fn add_announced(&mut self, chosen: Vec<(String, Vec<Entity>)>) -> (Vec<String>, Vec<String>) {
        let mut added = Vec::new();
        let mut left = Vec::new();
        for (key, entities) in chosen {
            if self.store.devices.len() >= MAX_DEVICES {
                left.push(format!(
                    "the rest: this module serves at most {MAX_DEVICES} devices"
                ));
                break;
            }
            let plan = ha::plan(&entities);
            let (name, maker, model, model_id, _) = ha::about(&entities);
            let name = if name.is_empty() { key.clone() } else { name };
            if plan.parts.is_empty() {
                left.push(format!("{name} (nothing this module can read)"));
                continue;
            }
            for l in &plan.left_out {
                left.push(format!("{name}: {l}"));
            }
            let id = ha::device_id(&key);
            if self.store.devices.iter().any(|s| s.id == id) {
                left.push(format!("{name} (another device has its id, {id})"));
                continue;
            }
            let s = Stored {
                id: id.clone(),
                base: ha::PREFIX.into(),
                ieee: String::new(),
                name: name.clone(),
                maker,
                model,
                model_id,
                plan: Default::default(),
                key,
                ha: Some(plan),
            };
            self.notifier.device(describe(&s, Availability::Unknown));
            self.live.insert(id.clone(), Live::default());
            added.push(name);
            self.store.devices.push(s);
            tracing::info!("added {id}");
        }
        (added, left)
    }

    /// A message on a topic of announced devices.
    pub(crate) fn on_announced(&mut self, ids: &[String], topic: &str, payload: &[u8]) {
        let at = homesm_base::time::now_ms();
        for id in ids {
            let Some(s) = self.store.devices.iter().find(|s| s.id == *id) else {
                continue;
            };
            let Some(plan) = &s.ha else { continue };
            let Some(l) = self.live.get_mut(id) else { continue };
            let seen = ha::seen_held(plan, topic, payload, &mut l.held);
            for f in &seen.failed {
                if l.failed.insert(f.clone()) {
                    tracing::warn!("{id}: the template of {f} is not understood; that value is not read");
                }
            }
            if let Some(a) = seen.available {
                l.avail.insert(topic.to_owned(), a);
                l.own = Some(match plan.mode.as_str() {
                    "all" => plan
                        .availability
                        .iter()
                        .all(|x| l.avail.get(&x.topic) == Some(&true)),
                    "any" => l.avail.values().any(|v| *v),
                    _ => a,
                });
            }
            if !seen.readings.is_empty() || !seen.events.is_empty() {
                l.heard = true;
            }
            for (part, cap, value, data) in &seen.readings {
                let key = format!("{part}/{cap}/{value}");
                if l.last.get(&key) == Some(data) {
                    continue;
                }
                l.last.insert(key, data.clone());
                self.notifier
                    .reading(Reading::new(id.as_str(), part, cap, value, data.clone()).at(at));
            }
            for (part, event, count) in &seen.events {
                let data = count.map(|n| BTreeMap::from([("count".to_owned(), Data::Number(f64::from(n)))]));
                self.notifier.event(id, part, "button", event, data);
            }
            let mut done = Vec::new();
            l.pending.retain(|p| {
                let hit = seen.readings.iter().any(|(part, cap, value, d)| {
                    *part == p.expect.0 && *cap == p.expect.1 && *value == p.expect.2 && same(d, &p.expect.3)
                });
                if hit {
                    done.push((p.op.clone(), describe_value(&p.expect.3)));
                }
                !hit
            });
            for (op, what) in done {
                self.notifier.operation(
                    Operation::new(&op, OpState::Confirmed).evidence(format!("The device reported {what}.")),
                );
            }
        }
        self.refresh_availability();
    }

    /// A command to an announced device, sent to its command topic.
    pub(crate) fn command_announced(
        &mut self,
        s: &Stored,
        plan: &HaPlan,
        p: &CommandParams,
    ) -> Result<(), RpcError> {
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} {} is not a command of this part", p.capability, p.command),
            )
        };
        let bad = |what: &str| RpcError::new(code::INVALID_ARGUMENTS, format!("{} needs {what}", p.command));
        let num = |name: &str| p.args.get(name).and_then(|d| d.as_f64());
        let last = |value: &str| {
            self.live
                .get(&s.id)
                .and_then(|l| l.last.get(&format!("{}/{}/{value}", p.part, p.capability)))
                .cloned()
        };
        // Which of its commands, with what value, and the value that confirms it.
        let (command, data, value): (&str, Data, &str) = match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", "turn_on") => ("turn", Data::Bool(true), "on"),
            ("onoff", "turn_off") => ("turn", Data::Bool(false), "on"),
            // A toggle is sent as on or off: off when it is known to be on.
            ("onoff", "toggle") => (
                "turn",
                Data::Bool(last("on").and_then(|d| d.as_bool()) != Some(true)),
                "on",
            ),
            ("level", "set_level") => (
                "set_level",
                Data::Number(num("level").ok_or_else(|| bad("level"))?.clamp(0.0, 100.0)),
                "level",
            ),
            ("color_temperature", "set_color_temperature") => (
                "set_color_temperature",
                Data::Number(num("kelvin").ok_or_else(|| bad("kelvin"))?),
                "kelvin",
            ),
            ("color", "set_color") => (
                "set_color",
                p.args
                    .get("color")
                    .filter(|d| matches!(d, Data::Color(_)))
                    .cloned()
                    .ok_or_else(|| bad("a colour"))?,
                "",
            ),
            ("window_covering", c @ ("open" | "close" | "stop")) => (c, Data::Null, ""),
            ("window_covering", "set_position") => (
                "set_position",
                Data::Number(num("position").ok_or_else(|| bad("position"))?.clamp(0.0, 100.0)),
                "",
            ),
            ("lock", "lock") => ("lock", Data::Null, "state"),
            ("lock", "unlock") => ("unlock", Data::Null, "state"),
            ("thermostat", "set_setpoint") => (
                "set_setpoint",
                Data::Number(num("setpoint").ok_or_else(|| bad("setpoint"))?),
                "setpoint",
            ),
            ("thermostat" | "fan", "set_mode") => (
                "set_mode",
                p.args.get("mode").cloned().ok_or_else(|| bad("mode"))?,
                "mode",
            ),
            ("fan", "set_speed") => (
                "set_speed",
                Data::Number(num("speed").ok_or_else(|| bad("speed"))?.clamp(0.0, 100.0)),
                "speed",
            ),
            ("number", c @ ("set_value" | "increment" | "decrement")) => {
                let l = limits_of(plan, &p.part, "number", "value");
                let (min, max, step) = (
                    l.and_then(|l| l.min).unwrap_or(1.0),
                    l.and_then(|l| l.max).unwrap_or(100.0),
                    l.and_then(|l| l.step).unwrap_or(1.0),
                );
                let wanted = if c == "set_value" {
                    num("value").ok_or_else(|| bad("value"))?
                } else {
                    // Worked out here from the last value, which must be known.
                    let now = last("value").and_then(|d| d.as_f64()).ok_or_else(|| {
                        RpcError::new(
                            code::NOT_READY,
                            format!("{c} needs the number's value, which the device has not reported yet"),
                        )
                    })?;
                    let by = num("by").unwrap_or(step).abs();
                    if c == "increment" { now + by } else { now - by }
                };
                let v = to_step(wanted, min, max, step);
                if !v.is_finite() {
                    return Err(bad("a value the device takes"));
                }
                ("set_value", Data::Number(v), "value")
            }
            ("choice", "choose") => (
                "choose",
                p.args
                    .get("option")
                    .and_then(Data::as_str)
                    .map(|o| Data::Text(o.to_owned()))
                    .ok_or_else(|| bad("an option"))?,
                "option",
            ),
            ("text", "set_text") => {
                let t = p
                    .args
                    .get("text")
                    .and_then(Data::as_str)
                    .ok_or_else(|| bad("a text"))?;
                let max = limits_of(plan, &p.part, "text", "text")
                    .and_then(|l| l.max)
                    .unwrap_or(ha::MAX_TEXT as f64);
                if t.chars().count() as f64 > max {
                    return Err(bad(&format!("a text of at most {max} characters")));
                }
                ("set_text", Data::Text(t.to_owned()), "text")
            }
            ("push_button", "press") => ("press", Data::Null, ""),
            _ => return Err(unsupported()),
        };
        let cmd = plan
            .commands
            .iter()
            .find(|c| c.part == p.part && c.capability == p.capability && c.command == command)
            .ok_or_else(unsupported)?;
        let (topic, body) = ha::payload(cmd, &data).ok_or_else(|| bad("a value the device takes"))?;
        let expect = match (command, &data) {
            ("lock", _) => Some(Data::Text("locked".into())),
            ("unlock", _) => Some(Data::Text("unlocked".into())),
            (_, d) if !value.is_empty() && !matches!(d, Data::Null) => Some(d.clone()),
            _ => None,
        }
        .filter(|_| {
            plan.binds
                .iter()
                .any(|b| b.part == p.part && b.capability == p.capability && b.value == value)
        });
        if self.live.get(&s.id).and_then(|l| l.shown) == Some(Availability::Offline) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("The device is offline."));
            return Ok(());
        }
        if !self.publish_raw(topic, body) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("The MQTT broker is not connected."));
            return Ok(());
        }
        if command == "press" {
            // A press is an event of its own once it is handed to the MQTT
            // connection (QoS 0: nothing confirms more), and the time of the
            // last one is a value.
            let at = homesm_base::time::now_ms();
            self.notifier.reading(
                Reading::new(
                    s.id.as_str(),
                    &p.part,
                    "push_button",
                    "last_pressed",
                    Data::Text(homesm_base::time::format_rfc3339(at)),
                )
                .at(at),
            );
            self.notifier
                .event(&s.id, &p.part, "push_button", "pressed", None);
            self.notifier.operation(
                Operation::new(&p.op, OpState::Sent)
                    .evidence("The press was handed to the MQTT connection for the device's program."),
            );
            return Ok(());
        }
        match expect {
            Some(d) => {
                let l = self.live.entry(s.id.clone()).or_default();
                if l.pending.len() >= MAX_PENDING {
                    l.pending.remove(0);
                }
                l.pending.push(Pending {
                    op: p.op.clone(),
                    deadline: Instant::now() + Duration::from_millis(p.deadline_ms.max(1)),
                    expect: (p.part.clone(), p.capability.clone(), value.to_owned(), d),
                });
            }
            None => self.notifier.operation(
                Operation::new(&p.op, OpState::Sent)
                    .evidence("The command was published; this device's state does not show it."),
            ),
        }
        Ok(())
    }
}

/// The limits of a value of a part in a plan.
fn limits_of<'a>(plan: &'a HaPlan, part: &str, capability: &str, value: &str) -> Option<&'a Limits> {
    plan.parts
        .iter()
        .find(|x| x.part == part)?
        .capabilities
        .iter()
        .find(|c| c.capability == capability)?
        .limits
        .get(value)
}

/// A number put on its step from the lowest, within its range, with six
/// decimals at most; not finite when `v` is not.
pub(crate) fn to_step(v: f64, min: f64, max: f64, step: f64) -> f64 {
    if !v.is_finite() {
        return f64::NAN;
    }
    let n = if step > 0.0 {
        ((v - min) / step).round()
    } else {
        0.0
    };
    let r = if step > 0.0 { min + n * step } else { v };
    let r = if r.is_finite() { r } else { v };
    let r = r.max(min).min(max);
    ha::six_decimals(r)
}

#[cfg(test)]
mod tests {
    use super::to_step;

    #[test]
    fn a_number_is_put_on_its_step_within_its_range() {
        assert_eq!(to_step(21.3, 5.0, 35.0, 0.5), 21.5);
        assert_eq!(to_step(21.2, 5.0, 35.0, 0.5), 21.0);
        assert_eq!(to_step(99.0, 5.0, 35.0, 0.5), 35.0);
        assert_eq!(to_step(-4.0, 5.0, 35.0, 0.5), 5.0);
        // From the lowest: 1, 4, 7 …
        assert_eq!(to_step(5.0, 1.0, 100.0, 3.0), 4.0);
        // Six decimals at most.
        assert_eq!(to_step(0.123_456_789, 0.0, 1.0, 0.000_000_1), 0.123_457);
        // A value that is not finite stays so, and is refused by the caller.
        assert!(to_step(f64::NAN, 5.0, 35.0, 0.5).is_nan());
        // A huge range: on its step and within it, never infinite.
        let big = to_step(1e303, -1e303, 1e303, 1.0);
        assert_eq!(big, 1e303);
        assert_eq!(to_step(f64::MAX, -f64::MAX, f64::MAX, 1.0), f64::MAX);
    }
}
