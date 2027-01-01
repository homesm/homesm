//! Operations: commands and long work, with their outcome. Those in
//! progress and those that ended within the last hour are kept, at most
//! [`MAX_OPS`]; one that ended goes within [`SWEEP_EVERY`] after its hour,
//! or, where nothing happens, when the core next wakes, which it does every
//! hour ([`crate::commands::deadlines`]).

use std::collections::{BTreeMap, HashMap, VecDeque};

use homesm_base::time::{HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_base::{Cause, Data};
use serde::{Serialize, Serializer};
use serde_json::Value as Json;

pub const MAX_OPS: usize = 2000;
/// How often those that ended are looked through for old ones.
const SWEEP_EVERY: i64 = 10 * MINUTE;
/// How long after its end a command is still found by its device
/// ([`Ops::of_device`]): longer than any reading is put down to it.
pub const RECENT: i64 = 10_000;

#[derive(Debug, Clone)]
pub struct OpPart {
    pub device: String,
    pub part: String,
    pub op: String,
    pub state: String,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Op {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub progress: Option<f64>,
    pub evidence: Option<String>,
    pub error: Option<String>,
    pub started: i64,
    pub ended: Option<i64>,
    pub cause: Cause,
    /// The person who started it, for the `operations` topic.
    pub person: Option<String>,
    pub module: Option<String>,
    pub device: Option<String>,
    pub part: Option<String>,
    pub capability: Option<String>,
    pub command: Option<String>,
    pub args: Option<Json>,
    pub deadline: Option<i64>,
    /// The group operation this belongs to.
    pub group: Option<String>,
    pub parts: Vec<OpPart>,
    /// For a command to a device of another home (what the common areas
    /// share with a flat): the home that sent it.
    pub asked_in: Option<String>,
    /// What a confirmed command gave back (a camera's picture address):
    /// for the core's own use, never in the API.
    pub result: Option<BTreeMap<String, Data>>,
    /// How the home's quiet hours changed the command on its way out
    /// (`Operation.quiet_hours`).
    pub quiet_hours: Option<Json>,
    /// The arguments that hold a person's words (`commands::Who::words`):
    /// the activity log keeps the placeholder for them.
    pub words: Vec<String>,
}

impl Op {
    pub fn new(kind: &str, cause: Cause, person: Option<String>) -> Op {
        Op {
            id: homesm_base::ids::new("op_"),
            kind: kind.into(),
            state: "running".into(),
            progress: None,
            evidence: None,
            error: None,
            started: now_ms(),
            ended: None,
            cause,
            person,
            module: None,
            device: None,
            part: None,
            capability: None,
            command: None,
            args: None,
            deadline: None,
            group: None,
            parts: Vec::new(),
            asked_in: None,
            result: None,
            quiet_hours: None,
            words: Vec::new(),
        }
    }

    pub fn is_final(&self) -> bool {
        !matches!(self.state.as_str(), "queued" | "running")
    }

    pub fn finish(&mut self, state: &str, evidence: Option<String>, error: Option<String>) {
        self.state = state.into();
        if evidence.is_some() {
            self.evidence = evidence;
        }
        if error.is_some() {
            self.error = error;
        }
        if self.is_final() && self.ended.is_none() {
            self.ended = Some(now_ms());
        }
    }

    pub fn json(&self) -> Json {
        serde_json::to_value(self).unwrap_or_default()
    }
}

/// An operation as the API shows it (`Operation`), written straight from the
/// record: a list of them is made as text, with no tree of it in between.
#[derive(Serialize)]
struct Seen<'a> {
    id: &'a str,
    kind: &'a str,
    state: &'a str,
    started: String,
    cause: &'a Cause,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quiet_hours: Option<&'a Json>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<SeenPart<'a>>,
}

#[derive(Serialize)]
struct SeenPart<'a> {
    device: &'a str,
    part: &'a str,
    state: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'a str>,
}

impl Serialize for Op {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let parts = self.parts.iter().map(|p| SeenPart {
            device: &p.device,
            part: &p.part,
            state: &p.state,
            evidence: p.evidence.as_deref(),
        });
        Seen {
            id: &self.id,
            kind: &self.kind,
            state: &self.state,
            started: format_rfc3339(self.started),
            cause: &self.cause,
            progress: self.progress,
            evidence: self.evidence.as_deref(),
            error: self.error.as_deref(),
            ended: self.ended.map(format_rfc3339),
            quiet_hours: self.quiet_hours.as_ref(),
            parts: parts.collect(),
        }
        .serialize(s)
    }
}

#[derive(Default)]
pub struct Ops {
    by_id: BTreeMap<String, Op>,
    order: VecDeque<String>,
    /// The operations of each device, by its id, but for those that had
    /// ended [`RECENT`] before the last one came: every changed reading looks
    /// for the command that brought it.
    by_device: HashMap<String, Vec<String>>,
    /// When those that ended were last looked through ([`Ops::expire`]).
    swept: i64,
}

impl Ops {
    pub fn insert(&mut self, op: Op) {
        let now = now_ms();
        self.expire(now);
        self.make_room();
        self.order.push_back(op.id.clone());
        if let Some(d) = &op.device {
            let ids = self.by_device.entry(d.clone()).or_default();
            ids.retain(|id| {
                let o = self.by_id.get(id);
                o.is_some_and(|o| o.ended.is_none_or(|e| now - e <= RECENT))
            });
            ids.push(op.id.clone());
        }
        self.by_id.insert(op.id.clone(), op);
    }
    pub fn get(&self, id: &str) -> Option<&Op> {
        self.by_id.get(id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Op> {
        self.by_id.get_mut(id)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Op> {
        self.by_id.values()
    }
    /// The operations of a device that go on or ended within [`RECENT`], and
    /// maybe older ones, in no order.
    pub fn of_device<'a>(&'a self, device: &str) -> impl Iterator<Item = &'a Op> {
        let ids = self.by_device.get(device).into_iter().flatten();
        ids.filter_map(|id| self.by_id.get(id))
    }
    /// Commands still running whose deadline has passed.
    pub fn overdue(&self, now: i64) -> Vec<String> {
        self.by_id
            .values()
            .filter(|o| !o.is_final() && o.deadline.is_some_and(|d| d < now))
            .map(|o| o.id.clone())
            .collect()
    }
    /// The earliest deadline of a running command.
    pub fn next_deadline(&self) -> Option<i64> {
        self.by_id
            .values()
            .filter(|o| !o.is_final())
            .filter_map(|o| o.deadline)
            .min()
    }
    /// Lets go of those that ended more than an hour ago, wherever they
    /// stand: work that goes on keeps none after it. Looks at most every
    /// [`SWEEP_EVERY`].
    pub fn expire(&mut self, now: i64) {
        if (0..SWEEP_EVERY).contains(&(now - self.swept)) {
            return;
        }
        self.swept = now;
        let mut gone = Vec::new();
        self.order.retain(|id| {
            let o = self.by_id.get(id);
            let keep = o.is_some_and(|o| o.ended.is_none_or(|e| now - e <= HOUR));
            if !keep {
                gone.push(id.clone());
            }
            keep
        });
        for id in &gone {
            self.drop_op(id);
        }
    }
    fn make_room(&mut self) {
        // When full, the oldest that ended goes first: long work in progress
        // (an update, a pairing window) outlasts a burst of commands.
        while self.order.len() >= MAX_OPS {
            let at = self
                .order
                .iter()
                .position(|id| self.by_id.get(id).is_none_or(|o| o.ended.is_some()))
                .unwrap_or(0);
            let Some(id) = self.order.remove(at) else { break };
            self.drop_op(&id);
        }
    }
    fn drop_op(&mut self, id: &str) {
        let Some(device) = self.by_id.remove(id).and_then(|o| o.device) else {
            return;
        };
        if let Some(ids) = self.by_device.get_mut(&device) {
            ids.retain(|x| x != id);
            if ids.is_empty() {
                self.by_device.remove(&device);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device's operations are found by it, and an operation let go is
    /// not looked for any more.
    #[test]
    fn a_devices_operations_are_found_by_it() {
        let mut ops = Ops::default();
        let cause = Cause {
            by: homesm_base::CauseBy::Person,
            id: Some("u_amy".into()),
            parent: None,
        };
        let mut add = |device: Option<&str>| {
            let mut op = Op::new("command", cause.clone(), None);
            op.device = device.map(Into::into);
            op.part = Some("main".into());
            op.capability = Some("onoff".into());
            op.ended = Some(op.started);
            let id = op.id.clone();
            ops.insert(op);
            id
        };
        let first = add(Some("d_a"));
        add(None);
        for _ in 0..MAX_OPS {
            add(Some("d_b"));
        }
        assert!(ops.get(&first).is_none(), "the oldest went when it was full");
        assert_eq!(ops.of_device("d_a").count(), 0);
        assert_eq!(ops.of_device("d_b").count(), MAX_OPS);
        assert!(ops.recent_cause("d_b", "main", "onoff").is_some());
        assert!(ops.recent_cause("d_b", "main", "brightness").is_none());
        assert!(ops.recent_cause("d_a", "main", "onoff").is_none());
        assert_eq!(ops.by_device.len(), 1, "nothing is kept of a device without one");
    }

    fn command(ops: &mut Ops, ended: Option<i64>) -> String {
        let mut op = Op::new("command", Cause::system(), None);
        op.device = Some("d_a".into());
        op.part = Some("main".into());
        op.capability = Some("onoff".into());
        op.ended = ended;
        let id = op.id.clone();
        ops.insert(op);
        id
    }

    /// Those that ended more than an hour ago go, also behind work that
    /// still goes on and with nothing new to make room for.
    #[test]
    fn what_ended_an_hour_ago_goes_behind_what_goes_on() {
        let mut ops = Ops::default();
        let now = now_ms();
        let long = command(&mut ops, None);
        let old = command(&mut ops, Some(now - MINUTE));
        let new = command(&mut ops, Some(now + 30 * MINUTE));
        let kept = |ops: &Ops| [&long, &old, &new].map(|id| ops.get(id).is_some());
        ops.expire(now + 58 * MINUTE);
        assert_eq!(kept(&ops), [true, true, true], "within the hour");
        ops.expire(now + 60 * MINUTE);
        assert_eq!(kept(&ops), [true, true, true], "looked through just before");
        ops.expire(now + 70 * MINUTE);
        assert_eq!(kept(&ops), [true, false, true]);
        assert_eq!(ops.order.len(), 2);
        ops.expire(now + 200 * MINUTE);
        assert_eq!(kept(&ops), [true, false, false]);
        assert_eq!(ops.by_device["d_a"], [long]);
    }

    /// A device's old commands are not looked through for each reading; one
    /// in progress and one that just ended are, in whatever order they came.
    #[test]
    fn a_devices_old_commands_are_looked_for_no_more() {
        let mut ops = Ops::default();
        let now = now_ms();
        let long = command(&mut ops, None);
        for _ in 0..100 {
            command(&mut ops, Some(now - RECENT - 1));
        }
        let just = command(&mut ops, Some(now));
        let last = command(&mut ops, None);
        let mut found: Vec<&str> = ops.of_device("d_a").map(|o| o.id.as_str()).collect();
        let mut want = [long.as_str(), just.as_str(), last.as_str()];
        found.sort_unstable();
        want.sort_unstable();
        assert_eq!(found, want);
        assert_eq!(ops.iter().count(), 103, "they are kept all the same");
    }

    /// What the API shows of one: only its public fields, those it has not
    /// left out, and the same as text and as a tree.
    #[test]
    fn an_operation_is_shown_by_its_public_fields_alone() {
        let mut op = Op::new("group_command", Cause::system(), Some("u_amy".into()));
        op.started = 0;
        op.device = Some("d_a".into());
        op.args = Some(serde_json::json!({ "text": "private" }));
        op.words = vec!["text".into()];
        let bare = serde_json::json!({ "id": op.id, "kind": "group_command", "state": "running",
            "started": "1970-01-01T00:00:00.000Z", "cause": op.cause });
        let read = |op: &Op| -> Json { serde_json::from_str(&serde_json::to_string(op).unwrap()).unwrap() };
        assert_eq!(op.json(), bare);
        assert_eq!(read(&op), bare);
        op.progress = Some(0.5);
        op.quiet_hours = Some(serde_json::json!({ "level": 20 }));
        for evidence in [None, Some("it said so".to_owned())] {
            op.parts.push(OpPart {
                device: "d_b".into(),
                part: "main".into(),
                op: "op_other".into(),
                state: "failed".into(),
                evidence,
            });
        }
        op.finish("failed", Some("none answered".into()), Some("away".into()));
        op.ended = Some(1_000);
        let mut whole = bare;
        for (k, v) in [
            ("state", serde_json::json!("failed")),
            ("progress", serde_json::json!(0.5)),
            ("quiet_hours", serde_json::json!({ "level": 20 })),
            ("evidence", serde_json::json!("none answered")),
            ("error", serde_json::json!("away")),
            ("ended", serde_json::json!("1970-01-01T00:00:01.000Z")),
            (
                "parts",
                serde_json::json!([
                    { "device": "d_b", "part": "main", "state": "failed" },
                    { "device": "d_b", "part": "main", "state": "failed", "evidence": "it said so" },
                ]),
            ),
        ] {
            whole[k] = v;
        }
        assert_eq!(op.json(), whole);
        assert_eq!(read(&op), whole);
    }
}
