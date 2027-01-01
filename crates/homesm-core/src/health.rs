//! Rule health (docs/contracts/rules.md, "Rule health"): what needs a look
//! in a home's rules and routines, in one answer: problems that keep a
//! document from running, runs that ended in an error, devices it names that
//! cannot be reached, runs far more often than a rule usually does, a rule
//! that has not run for a long time, and automations that fight over a
//! device.
//!
//! **A fight** is two different rules, routines or scenes giving the same
//! part of a device different commands within a minute of each other (the
//! hall lamp turned on by one and off by the other). The core sees every
//! command an automation sends on its way to the one command path, so it
//! notices them there; they are kept in memory for a week.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy};
use homesm_rules::{DocKind, Document};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth};
use crate::core::{Core, lock};
use crate::model::Model;

/// Commands this close together fight.
pub const WINDOW_MS: i64 = 60_000;
/// How long a fight is remembered.
pub const KEEP_MS: i64 = 7 * DAY;
/// Runs in an hour from which a rule "runs very often".
pub const OFTEN: usize = 30;
/// A rule that has not run for this long is mentioned.
pub const QUIET_MS: i64 = 30 * DAY;
const MAX_FIGHTS: usize = 200;
const MAX_LAST: usize = 5_000;

/// The automation that gave a command.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Issuer {
    pub kind: &'static str,
    pub id: String,
}

impl Issuer {
    /// The rule, routine or scene a cause names; None for anything else.
    pub fn of(c: &Cause) -> Option<Issuer> {
        let kind = match c.by {
            CauseBy::Rule => "rule",
            CauseBy::Routine => "routine",
            CauseBy::Scene => "scene",
            _ => return None,
        };
        Some(Issuer {
            kind,
            id: c.id.clone()?,
        })
    }
    fn json(&self) -> Json {
        json!({ "type": self.kind, "id": self.id })
    }
}

#[derive(Debug, Clone)]
struct Last {
    by: Issuer,
    what: String,
    at: i64,
}

/// Two automations giving one part of a device different commands.
#[derive(Debug, Clone, PartialEq)]
pub struct Fight {
    pub home: String,
    pub device: String,
    pub part: String,
    pub capability: String,
    /// The two, in order of their ids.
    pub between: [Issuer; 2],
    /// What each gave last, as `command` or `command {args}`, in the order of `between`.
    pub commands: [String; 2],
    pub times: u32,
    pub first: i64,
    pub last: i64,
}

impl Fight {
    pub fn json(&self) -> Json {
        json!({
            "device": self.device, "part": self.part, "capability": self.capability,
            "between": [self.between[0].json(), self.between[1].json()],
            "commands": self.commands,
            "times": self.times,
            "first": format_rfc3339(self.first),
            "last": format_rfc3339(self.last),
        })
    }
    pub fn involves(&self, kind: &str, id: &str) -> bool {
        self.between.iter().any(|b| b.kind == kind && b.id == id)
    }
}

/// The commands automations gave lately, and the fights among them.
#[derive(Debug, Default)]
pub struct Fights {
    last: HashMap<(String, String, String, String), Last>,
    list: Vec<Fight>,
}

impl Fights {
    /// An automation gives a command: a fight when another gave the same
    /// part a different one within [`WINDOW_MS`].
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        home: &str,
        device: &str,
        part: &str,
        capability: &str,
        by: Issuer,
        what: String,
        at: i64,
    ) {
        let key = (
            home.to_owned(),
            device.to_owned(),
            part.to_owned(),
            capability.to_owned(),
        );
        if let Some(prev) = self.last.get(&key)
            && prev.by != by
            && prev.what != what
            && at - prev.at <= WINDOW_MS
        {
            let (a, b, ca, cb) = if prev.by < by {
                (prev.by.clone(), by.clone(), prev.what.clone(), what.clone())
            } else {
                (by.clone(), prev.by.clone(), what.clone(), prev.what.clone())
            };
            match self.list.iter_mut().find(|f| {
                f.home == home
                    && f.device == device
                    && f.part == part
                    && f.capability == capability
                    && f.between == [a.clone(), b.clone()]
            }) {
                Some(f) => {
                    f.times += 1;
                    f.last = at;
                    f.commands = [ca, cb];
                }
                None => {
                    self.list.push(Fight {
                        home: home.to_owned(),
                        device: device.to_owned(),
                        part: part.to_owned(),
                        capability: capability.to_owned(),
                        between: [a, b],
                        commands: [ca, cb],
                        times: 1,
                        first: at,
                        last: at,
                    });
                    if self.list.len() > MAX_FIGHTS {
                        self.list.sort_by_key(|f| std::cmp::Reverse(f.last));
                        self.list.truncate(MAX_FIGHTS);
                    }
                }
            }
        }
        self.last.insert(key, Last { by, what, at });
        if self.last.len() > MAX_LAST {
            self.last.retain(|_, l| at - l.at <= WINDOW_MS);
        }
    }

    /// A home's fights of the last week, the latest first.
    pub fn of_home(&mut self, home: &str, now: i64) -> Vec<Fight> {
        self.list.retain(|f| now - f.last <= KEEP_MS);
        let mut out: Vec<Fight> = self.list.iter().filter(|f| f.home == home).cloned().collect();
        out.sort_by_key(|f| std::cmp::Reverse(f.last));
        out
    }
}

/// What a command was, for telling two apart: its name and its arguments.
pub fn what(command: &str, args: &serde_json::Map<String, Json>) -> String {
    if args.is_empty() {
        command.to_owned()
    } else {
        format!("{command} {}", Json::Object(args.clone()))
    }
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/automation/health", get(health))
}

/// Every device a document names, once each.
fn devices_named(doc: &Document) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Json, out: &mut Vec<String>) {
        match v {
            Json::Object(o) => {
                if let Some(Json::String(d)) = o.get("device")
                    && !out.contains(d)
                {
                    out.push(d.clone());
                }
                o.values().for_each(|x| walk(x, out));
            }
            Json::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    if let Ok(v) = serde_json::to_value(doc) {
        walk(&v, &mut out);
    }
    out
}

/// The note of the step a run ended on in an error, as its trace shows it
/// to `reader` (`chat::rules::hide_traces`; `None` for a token,
/// which is in no conversation): none where it holds what they may not see,
/// a `send_message`'s note in a conversation they are not in.
fn error_note(
    m: &Model,
    home: &str,
    reader: Option<&str>,
    doc: &Document,
    t: &homesm_rules::Trace,
) -> Option<String> {
    let mut traces = Json::Array(vec![serde_json::to_value(t).ok()?]);
    let doc = serde_json::to_value(doc).ok();
    crate::chat::rules::hide_traces(m, home, reader, doc.as_ref(), &mut traces);
    let hidden = json!({ "hidden": true });
    traces
        .get(0)?
        .get("steps")?
        .as_array()?
        .iter()
        .rev()
        .find(|s| matches!(s["result"].as_str(), Some("error" | "failed")) && s["note"].is_string())
        .and_then(|s| s["note"].as_str())
        .filter(|n| serde_json::from_str::<Json>(n).ok().as_ref() != Some(&hidden))
        .map(str::to_owned)
}

async fn health(State(core): State<Arc<Core>>, Auth(p): Auth) -> Result<Response, ApiError> {
    let now = now_ms();
    let home = p.home.clone();
    // Only a person's session reads a conversation, and only where they are
    // a member, as the traces are read (`automation::traces`).
    let reader = p.is_person().then_some(p.person.as_str());
    let fights = lock(&core.auto).fights.of_home(&home, now);
    let offline: BTreeMap<String, String> = {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| d.home == home && d.info.availability == homesm_protocol::Availability::Offline)
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect()
    };
    let docs: Vec<Json> = {
        let a = lock(&core.auto);
        let Some(e) = a.engine(&home) else {
            return Ok(
                axum::Json(json!({ "documents": [], "fights": [], "checked": format_rfc3339(now) }))
                    .into_response(),
            );
        };
        let mut out = Vec::new();
        for kind in [DocKind::Rule, DocKind::Routine] {
            for d in e.list(kind) {
                let id = d.id().to_owned();
                let Some(state) = e.state(kind, &id) else { continue };
                let mut issues: Vec<Json> = Vec::new();
                if state.broken {
                    issues.push(json!({ "code": "broken", "count": state.problems.len() }));
                }
                let traces = e.traces(kind, &id);
                let real: Vec<&homesm_rules::Trace> = traces
                    .iter()
                    .filter(|t| !t.dry && !t.replay && t.result != "ignored")
                    .collect();
                let errors: Vec<&&homesm_rules::Trace> =
                    real.iter().filter(|t| t.result == "error").collect();
                if !errors.is_empty() {
                    let latest = errors[0];
                    let text = error_note(&lock(&core.model), &home, reader, d, latest);
                    issues.push(json!({ "code": "errors", "count": errors.len(), "of": real.len(), "at": format_rfc3339(latest.started), "run": latest.run, "text": text }));
                }
                let troubled = real
                    .iter()
                    .filter(|t| t.result == "finished_with_problems")
                    .count();
                if troubled > 0 {
                    issues.push(json!({ "code": "problems_in_runs", "count": troubled, "of": real.len() }));
                }
                let hour = real.iter().filter(|t| now - t.started <= HOUR).count();
                if hour >= OFTEN {
                    issues.push(json!({ "code": "often", "count": hour }));
                }
                for dev in devices_named(d) {
                    if let Some(name) = offline.get(&dev) {
                        issues.push(json!({ "code": "offline", "device": dev, "name": name }));
                    }
                }
                let enabled = match d {
                    Document::Rule(r) => r.enabled,
                    _ => true,
                };
                // An archived rule is put away: nothing about it needs a look.
                if matches!(d, Document::Rule(r) if r.archived) {
                    continue;
                }
                if kind == DocKind::Rule && enabled {
                    let last = state
                        .last_run
                        .as_deref()
                        .and_then(homesm_base::time::parse_rfc3339);
                    let saved = a.changed.get(&(home.clone(), kind, id.clone())).map(|c| c.0);
                    let since = last.or(saved);
                    if let Some(s) = since
                        && now - s >= QUIET_MS
                    {
                        issues.push(json!({ "code": if last.is_some() { "quiet" } else { "never" }, "since": format_rfc3339(s) }));
                    }
                }
                // Of chat (docs/contracts/rules.md, "Rule health").
                let has = |c: homesm_rules::ProblemCode| state.problems.iter().any(|p| p.code == c);
                if has(homesm_rules::ProblemCode::ChatOff) {
                    issues.push(json!({ "code": "chat_off" }));
                }
                let met = e.chat_issue_of(kind, &id);
                let saver_out = crate::chat::rules::saver_out(&lock(&core.model), &home, kind, &id);
                // A draft does nothing until a person approves it: its
                // members are judged when they do. The drafts'
                // lock is taken last.
                let draft = crate::drafts::get(&core, &home, kind, &id).is_some();
                if !draft
                    && (has(homesm_rules::ProblemCode::NotMember)
                        || saver_out
                        || met.is_some_and(|(c, _)| c == "not_member"))
                {
                    let mut x = json!({ "code": "not_member" });
                    if let Some((_, at)) = met.filter(|(c, _)| *c == "not_member") {
                        x["at"] = json!(format_rfc3339(at));
                    }
                    issues.push(x);
                }
                if let Some((_, at)) = met.filter(|(c, _)| *c == "limit_reached") {
                    issues.push(json!({ "code": "limit_reached", "at": format_rfc3339(at) }));
                }
                // What the rule's calendars need (rules.md, "Rule health").
                if kind == DocKind::Rule {
                    issues.extend(crate::automation::calendar_issues(&core, e, &home, &id));
                }
                for f in fights.iter().filter(|f| f.involves(kind.as_str(), &id)) {
                    let other = if f.between[0].kind == kind.as_str() && f.between[0].id == id {
                        &f.between[1]
                    } else {
                        &f.between[0]
                    };
                    issues.push(json!({ "code": "fights", "with": other.json(), "device": f.device, "part": f.part, "capability": f.capability, "count": f.times, "at": format_rfc3339(f.last) }));
                }
                if !issues.is_empty() {
                    out.push(json!({ "type": kind.as_str(), "id": id, "name": d.name(), "enabled": enabled, "issues": issues }));
                }
            }
        }
        out
    };
    let fights: Vec<Json> = fights.iter().map(Fight::json).collect();
    Ok(
        axum::Json(json!({ "documents": docs, "fights": fights, "checked": format_rfc3339(now) }))
            .into_response(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str) -> Issuer {
        Issuer {
            kind: "rule",
            id: id.into(),
        }
    }

    #[test]
    fn two_rules_giving_different_commands_within_a_minute_fight() {
        let mut f = Fights::default();
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("night_on"),
            "turn_on".into(),
            0,
        );
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("day_off"),
            "turn_off".into(),
            2_000,
        );
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("night_on"),
            "turn_on".into(),
            4_000,
        );
        let list = f.of_home("h", 5_000);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].times, 2);
        assert_eq!(list[0].between, [rule("day_off"), rule("night_on")]);
        assert_eq!(list[0].commands, ["turn_off".to_owned(), "turn_on".to_owned()]);
        assert!(list[0].involves("rule", "night_on"));
        assert!(f.of_home("other", 5_000).is_empty());
    }

    #[test]
    fn the_same_rule_or_the_same_command_or_a_later_one_does_not_fight() {
        let mut f = Fights::default();
        // One rule turning a lamp on and off is its own business.
        f.command("h", "d_lamp", "main", "onoff", rule("a"), "turn_on".into(), 0);
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("a"),
            "turn_off".into(),
            1_000,
        );
        // Two rules agreeing do not fight.
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("b"),
            "turn_off".into(),
            2_000,
        );
        // A minute and more apart is not a fight.
        f.command(
            "h",
            "d_lamp",
            "main",
            "onoff",
            rule("c"),
            "turn_on".into(),
            2_000 + WINDOW_MS + 1,
        );
        assert!(f.of_home("h", 3 * WINDOW_MS).is_empty());
    }

    #[test]
    fn fights_are_forgotten_after_a_week() {
        let mut f = Fights::default();
        f.command(
            "h",
            "d_lamp",
            "main",
            "level",
            rule("a"),
            what("set_level", &json!({ "level": 30 }).as_object().unwrap().clone()),
            0,
        );
        f.command(
            "h",
            "d_lamp",
            "main",
            "level",
            rule("b"),
            what("set_level", &json!({ "level": 80 }).as_object().unwrap().clone()),
            1_000,
        );
        assert_eq!(f.of_home("h", KEEP_MS).len(), 1);
        assert!(f.of_home("h", KEEP_MS + 2_000).is_empty());
    }
}
