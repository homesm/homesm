//! The save-time check (`docs/contracts/rules.md`): every id exists, types
//! and units fit, commands exist on their targets, arguments are in range,
//! limits hold, routines do not run each other in a circle, and no blank of
//! a recipe is left. Every problem is marked with a JSON Pointer.
//!
//! A recipe is checked without the home: its rule names no particular
//! device, and is checked again when it is used.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use homesm_base::catalogue::{ArgDef, ArgMax, Capability, Catalogue, ValueType};
use homesm_base::time::{DAY, SECOND, parse_duration};
use serde_json::Value;

use crate::calendar::Reader;
use crate::doc::{
    self, About, ActionDef, BlankDef, BlankType, Do, Document, Dur, Expr, Fact, Func, Op, Recipe, Recipients,
    Routine, Rule, Scene, Step, Target, TextPart, Trigger, ValueRef, VarType, Variable, When, idx, ptr,
};
use crate::value::{from_stored, measure, quantity, stored_unit_of, to_stored};
use crate::{DocKind, Home, PartInfo, Problem, ProblemCode};

mod ask_ai;
pub(crate) mod calendar;
mod chat;
pub(crate) mod web_request;
mod words;
pub use ask_ai::MAX_PROMPT;
pub(crate) use ask_ai::{ANSWER, ASK, LANGUAGE_MODEL};
pub use chat::MAX_MESSAGE_CHARS;

/// The largest document, in bytes of JSON.
pub const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
/// Nodes in one expression.
pub const MAX_NODES: usize = 200;
/// Depth of an expression.
pub const MAX_DEPTH: usize = 16;
/// Steps inside steps.
pub const MAX_STEP_DEPTH: u32 = 8;
/// A delay, a wait or a timeout.
pub const MAX_WAIT_MS: i64 = 7 * DAY;
/// A command's timeout.
pub const MAX_COMMAND_TIMEOUT_MS: i64 = 60 * SECOND;

/// The engine's other documents, by type and id.
pub type Lookup<'a> = &'a dyn Fn(DocKind, &str) -> Option<Arc<Document>>;

/// What a snapshot keeps and `restore` puts back: (capability, value,
/// command, argument). An empty command depends on the value kept (see
/// [`restore_command`]). Within a capability, values are put back in this
/// order.
pub(crate) const RESTORABLE: &[(&str, &str, &str, &str)] = &[
    ("onoff", "on", "", ""),
    ("level", "level", "set_level", "level"),
    ("color_temperature", "kelvin", "set_color_temperature", "kelvin"),
    ("color", "color", "set_color", "color"),
    ("light_effect", "effect", "set_effect", "effect"),
    ("stored_scenes", "current", "recall", "scene"),
    ("window_covering", "position", "set_position", "position"),
    ("window_covering", "tilt", "set_tilt", "tilt"),
    ("thermostat", "mode", "set_mode", "mode"),
    ("thermostat", "setpoint", "set_setpoint", "setpoint"),
    ("fan", "speed", "set_speed", "speed"),
    ("fan", "mode", "set_mode", "mode"),
    ("volume", "volume", "set_volume", "volume"),
    ("volume", "muted", "mute", "muted"),
    ("valve", "state", "", ""),
    ("valve", "level", "set_level", "level"),
    ("number", "value", "set_value", "value"),
    ("media_playback", "state", "", ""),
];

/// Never kept nor put back: putting a lock or an alarm back as it was could
/// unlock a door or disarm the alarm with no person deciding it.
pub(crate) const NEVER_RESTORED: &[&str] = &["lock", "alarm_panel"];

/// The command, and its argument, that puts a kept value back; `None` when
/// the value has no command (a media player that was off).
pub(crate) fn restore_command(
    capability: &str,
    value: &str,
    data: &homesm_base::Data,
) -> Option<(&'static str, Option<&'static str>)> {
    let text = data.as_str();
    match (capability, value) {
        ("onoff", "on") => Some((if data.as_bool()? { "turn_on" } else { "turn_off" }, None)),
        ("valve", "state") => match text? {
            "open" | "opening" => Some(("open", None)),
            "closed" | "closing" => Some(("close", None)),
            _ => None,
        },
        ("media_playback", "state") => match text? {
            "playing" => Some(("play", None)),
            "paused" => Some(("pause", None)),
            "stopped" => Some(("stop", None)),
            _ => None,
        },
        _ => RESTORABLE
            .iter()
            .find(|r| r.0 == capability && r.1 == value && !r.2.is_empty())
            .map(|r| (r.2, Some(r.3))),
    }
}

/// Whether a command opens the home to whoever stands at the door: it
/// unlocks a lock, disarms an alarm panel, or opens a garage door or a gate
/// (`open`, or `set_position` above 0, or not known). `kind` is the part's.
pub(crate) fn opens_door(kind: Option<&str>, capability: &str, command: &str, position: Option<f64>) -> bool {
    let gate = matches!(kind, Some("garage_door" | "gate"));
    match (capability, command) {
        ("lock", "unlock") | ("alarm_panel", "disarm") => true,
        ("window_covering", "open") => gate,
        ("window_covering", "set_position") => gate && position.is_none_or(|p| p > 0.0),
        _ => false,
    }
}

/// Whether steps (and the steps inside them) send a command that opens the
/// home ([`opens_door`]).
pub(crate) fn opens_in(home: &dyn Home, steps: &[Step]) -> bool {
    steps
        .iter()
        .any(|s| s.what.inner_lists().into_iter().any(|(_, e)| opens_in(home, e)) || opens_one(home, s))
}

/// What a generic event trigger on a calendar may filter by: what carries
/// no text of the event. Its words, place, people and tags are read at the
/// saver's level by the trigger "A calendar event".
const EVENT_FILTERS: &[&str] = &[
    "event",
    "occurrence",
    "starts",
    "ends",
    "all_day",
    "busy",
    "kind",
    "changed",
];

/// Whether one step itself (not its inner lists) opens a door.
fn opens_one(home: &dyn Home, s: &Step) -> bool {
    match &s.what {
        Do::Command {
            target,
            capability,
            command,
            args,
            ..
        } => {
            let kind = match target {
                Target::Part { device, part } => home.device(device).map(|d| {
                    d.part(part)
                        .and_then(|p| p.kind.clone())
                        .unwrap_or_else(|| d.kind.clone())
                }),
                Target::Group { kind, .. } => Some(kind.clone()),
                _ => None,
            };
            let position = args.as_ref().and_then(|a| match a.get("position") {
                Some(Expr::Number { number, .. }) => Some(*number),
                _ => None,
            });
            opens_door(kind.as_deref(), capability, command, position)
        }
        Do::If { branches, otherwise } => {
            branches.iter().any(|b| opens_in(home, &b.then))
                || otherwise.as_ref().is_some_and(|e| opens_in(home, e))
        }
        Do::WaitUntil { .. } | Do::WaitFor { .. } => false,
        Do::Repeat { steps, .. } => opens_in(home, steps),
        Do::Parallel { branches, .. } => branches.iter().any(|b| opens_in(home, b)),
        _ => false,
    }
}

/// Whether a device part is of a protected kind (a lock, a garage door).
pub(crate) fn part_is_protected(home: &dyn Home, device: &str, part: &str) -> bool {
    home.device(device).is_some_and(|d| {
        let kind = d
            .part(part)
            .and_then(|p| p.kind.clone())
            .unwrap_or_else(|| d.kind.clone());
        Catalogue::get().is_protected_kind(&kind)
    })
}

/// Whether a document's own commands go to a device of a protected kind:
/// a lock, an alarm, a garage door, a gate. Rules may command them, since a
/// person built the rule, and the rule shows it.
pub(crate) fn commands_protected(doc: &Document, home: &dyn Home) -> bool {
    let cat = Catalogue::get();
    let fired: Vec<(String, String)> = match doc {
        Document::Rule(r) => r
            .when
            .iter()
            .filter_map(|t| match &t.what {
                When::ValueChanges {
                    value: ValueRef::Ref { device, part, .. },
                    ..
                }
                | When::Event {
                    target: Target::Part { device, part },
                    ..
                } => Some((device.clone(), part.clone())),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let fired_group = match doc {
        Document::Rule(r) => r.when.iter().any(|t| {
            matches!(&t.what, When::Event { target: Target::Group { kind, .. }, .. } if cat.is_protected_kind(kind))
        }),
        _ => false,
    };
    let protected = |t: &Target| match t {
        Target::Part { device, part } => part_is_protected(home, device, part),
        Target::Group { kind, .. } => cat.is_protected_kind(kind),
        Target::Trigger { .. } => fired_group || fired.iter().any(|(d, p)| part_is_protected(home, d, p)),
        Target::Blank { .. } => false,
    };
    match doc {
        Document::Scene(s) => s.settings.iter().any(|x| protected(&x.target)),
        _ => {
            let mut found = false;
            walk_steps(doc.steps(), &mut |s| {
                if let Do::Command { target, .. } = &s.what
                    && protected(target)
                {
                    found = true;
                }
            });
            found
        }
    }
}

/// Whether a document itself names a device whose values come from the
/// internet (a weather service): in a trigger, a condition, a step or a
/// scene's setting.
pub(crate) fn uses_internet(doc: &Document, home: &dyn Home) -> bool {
    fn walk(v: &Value, home: &dyn Home) -> bool {
        match v {
            Value::Object(m) => m.iter().any(|(k, x)| match x {
                Value::String(d) if k == "device" => home.needs_internet(d),
                _ => walk(x, home),
            }),
            Value::Array(a) => a.iter().any(|x| walk(x, home)),
            _ => false,
        }
    }
    serde_json::to_value(doc).is_ok_and(|v| walk(&v, home))
}

/// The linked homes whose devices a document itself names, by the link's
/// id: in a trigger, a condition, a step or a scene's setting.
pub(crate) fn other_homes(doc: &Document, home: &dyn Home) -> Vec<String> {
    fn walk(v: &Value, home: &dyn Home, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    match x {
                        Value::String(d) if k == "device" => {
                            if let Some(l) = home.other_home(d)
                                && !out.contains(&l)
                            {
                                out.push(l);
                            }
                        }
                        _ => walk(x, home, out),
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, home, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(doc) {
        walk(&v, home, &mut out);
    }
    out
}

/// The routines and scenes a document runs itself (`run_routine`,
/// `apply_scene`); not the routines a notification's button offers.
pub(crate) fn runs_of(doc: &Document) -> Vec<(DocKind, String)> {
    let mut out = Vec::new();
    walk_steps(doc.steps(), &mut |s| match &s.what {
        Do::RunRoutine { routine, .. } => out.push((DocKind::Routine, routine.clone())),
        Do::ApplyScene { scene, .. } => out.push((DocKind::Scene, scene.clone())),
        _ => {}
    });
    out
}

/// Reads and checks a document. `docs` answers for the other documents the
/// engine holds; the document itself is used in place of a stored one with
/// the same type and id.
pub fn check(json: &Value, home: &dyn Home, docs: Lookup) -> Result<Document, Vec<Problem>> {
    check_as(json, home, docs, &Reader::default())
}

/// As [`check`], for a document `reader` saves: a rule reads calendars at
/// that person's level (rules.md, "Calendars in rules").
pub fn check_as(
    json: &Value,
    home: &dyn Home,
    docs: Lookup,
    reader: &Reader,
) -> Result<Document, Vec<Problem>> {
    let size = serde_json::to_string(json).map(|s| s.len()).unwrap_or(0);
    if size > MAX_DOCUMENT_BYTES {
        return Err(vec![Problem::new(
            "",
            ProblemCode::Limit,
            format!("the document is {} KiB, at most 64 KiB", size.div_ceil(1024)),
        )]);
    }
    let doc = doc::parse(json)?;
    let problems = check_document_as(&doc, home, docs, reader);
    if problems.is_empty() {
        Ok(doc)
    } else {
        Err(problems)
    }
}

/// The problems of a document that has the right shape.
pub fn check_document(doc: &Document, home: &dyn Home, docs: Lookup) -> Vec<Problem> {
    check_document_as(doc, home, docs, &Reader::default())
}

/// As [`check_document`], for a document `reader` saves.
pub fn check_document_as(doc: &Document, home: &dyn Home, docs: Lookup, reader: &Reader) -> Vec<Problem> {
    let protected = commands_protected(doc, home)
        || runs_of(doc)
            .iter()
            .filter_map(|(k, id)| docs(*k, id))
            .any(|d| commands_protected(&d, home));
    let mut ck = Ck {
        // Trust is checked on its own (`untrusted_calendar`): the check reads
        // every calendar the saver sees.
        reader: Reader {
            person: reader.person.clone(),
            trusted_only: false,
        },
        protected,
        home,
        docs,
        cat: Catalogue::get(),
        problems: Vec::new(),
        portable: false,
        blanks: None,
        used_blanks: BTreeSet::new(),
        vars: BTreeMap::new(),
        declared: BTreeSet::new(),
        snapshots: BTreeSet::new(),
        triggers: Vec::new(),
        this: doc,
        has_location: home.location().is_some(),
    };
    match doc {
        Document::Rule(r) => ck.rule(r, ""),
        Document::Routine(r) => ck.routine(r),
        Document::Scene(s) => ck.scene(s),
        Document::Recipe(r) => ck.recipe(r),
    }
    ck.problems
}

/// The type and the problems of one expression that stands alone (a
/// helper's formula): checked as a scene's are, with no variables and no
/// trigger.
pub(crate) fn check_expr(e: &Expr, home: &dyn Home) -> (Ty, Vec<Problem>) {
    let none: Lookup = &|_, _| None;
    let this = Document::Scene(Scene {
        format: 1,
        doc_type: DocKind::Scene,
        id: String::new(),
        name: String::new(),
        settings: Vec::new(),
        labels: None,
    });
    let mut ck = Ck {
        reader: Reader::default(),
        protected: false,
        home,
        docs: none,
        cat: Catalogue::get(),
        problems: Vec::new(),
        portable: false,
        blanks: None,
        used_blanks: BTreeSet::new(),
        vars: BTreeMap::new(),
        declared: BTreeSet::new(),
        snapshots: BTreeSet::new(),
        triggers: Vec::new(),
        this: &this,
        has_location: home.location().is_some(),
    };
    let ty = ck.root(e, "", Scope::Scene);
    (ty, ck.problems)
}

/// The routines, scenes and rules a document uses: by `run_routine`, a
/// notification's button, `apply_scene` or `switch_rule`.
pub(crate) fn references(doc: &Document) -> Vec<(DocKind, String)> {
    let mut out: Vec<(DocKind, String)> = Vec::new();
    let steps: &[Step] = match doc {
        Document::Rule(r) => &r.then,
        Document::Routine(r) => &r.steps,
        Document::Recipe(r) => &r.rule.then,
        Document::Scene(_) => &[],
    };
    walk_steps(steps, &mut |s| match &s.what {
        Do::RunRoutine { routine, .. } => out.push((DocKind::Routine, routine.clone())),
        Do::ApplyScene { scene, .. } => out.push((DocKind::Scene, scene.clone())),
        Do::SwitchRule { rule, .. } => out.push((DocKind::Rule, rule.clone())),
        Do::StopRuns { rule, routine } => {
            if let Some(r) = rule {
                out.push((DocKind::Rule, r.clone()));
            }
            if let Some(r) = routine {
                out.push((DocKind::Routine, r.clone()));
            }
        }
        Do::Notify {
            actions: Some(actions),
            ..
        }
        | Do::SendMessage {
            actions: Some(actions),
            ..
        } => {
            for a in actions {
                if let ActionDef::Routine { routine, .. } = a {
                    out.push((DocKind::Routine, routine.clone()));
                }
            }
        }
        _ => {}
    });
    out.sort();
    out.dedup();
    out
}

/// The capability and its feature a notification's picture comes from.
pub(crate) const CAMERA: &str = "camera";
const SNAPSHOT: &str = "snapshot";
/// The capability a `say` step's voice has, and the capability and feature
/// of the players it says it on.
pub(crate) const SPEECH: &str = "speech";
pub(crate) const PLAYBACK: &str = "media_playback";
pub(crate) const PLAY_URL: &str = "play_url";

/// The longest gap before a command is sent again.
pub(crate) const MAX_RETRY_GAP_MS: i64 = 10 * 60 * 1000;

/// The pointer of a place under a step, given as its keys.
fn under(at: &str, place: &[&str]) -> String {
    place.iter().fold(at.to_owned(), |a, k| ptr(&a, k))
}

/// Calls `f` for every step, nested ones included.
pub(crate) fn walk_steps<'a>(steps: &'a [Step], f: &mut impl FnMut(&'a Step)) {
    for s in steps {
        f(s);
        match &s.what {
            Do::If { branches, otherwise } => {
                for b in branches {
                    walk_steps(&b.then, f);
                }
                if let Some(e) = otherwise {
                    walk_steps(e, f);
                }
            }
            Do::Repeat { steps, .. } => walk_steps(steps, f),
            Do::Parallel { branches, .. } => {
                for b in branches {
                    walk_steps(b, f);
                }
            }
            _ => {}
        }
        for (_, e) in s.what.inner_lists() {
            walk_steps(e, f);
        }
    }
}

/// A type an expression has.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ty {
    /// Not known before the run (a trigger's value when triggers differ).
    Any,
    Bool,
    /// A number; the quantity its unit measures, or none for a plain count.
    Num(Option<&'static str>),
    Text,
    /// One of a fixed list, with the list when it is known.
    Opt(Option<Vec<String>>),
    Duration,
    TimeOfDay,
    Color,
    Person,
    /// Where a person may be: the home's place or one of its zones.
    Place,
    Instant,
    List(Box<Ty>),
    Snapshot,
}

impl Ty {
    pub(crate) fn describe(&self) -> String {
        match self {
            Ty::Any => "anything".into(),
            Ty::Bool => "true or false".into(),
            Ty::Num(None) => "a plain number".into(),
            Ty::Num(Some(q)) => {
                let unit = stored_unit_of(q)
                    .and_then(|u| Catalogue::get().units.unit(u))
                    .map(|u| u.symbol.clone())
                    .unwrap_or_default();
                format!("a {} in {unit}", q.replace('_', " "))
            }
            Ty::Text => "text".into(),
            Ty::Opt(_) => "one of a list".into(),
            Ty::Duration => "a duration".into(),
            Ty::TimeOfDay => "a time of day".into(),
            Ty::Color => "a colour".into(),
            Ty::Person => "a person".into(),
            Ty::Place => "the home or one of its zones".into(),
            Ty::Instant => "an instant".into(),
            Ty::List(t) => format!("a list of {}", t.describe()),
            Ty::Snapshot => "a snapshot".into(),
        }
    }

    fn same_kind(&self, other: &Ty) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// The type of a catalogue value or argument.
fn ty_of(kind: ValueType, unit: Option<&str>, options: &[String], device_options: Option<&[String]>) -> Ty {
    match kind {
        ValueType::Boolean => Ty::Bool,
        ValueType::Integer | ValueType::Number => Ty::Num(unit.and_then(measure)),
        // The part's own options, where it lists them (a thermostat that
        // only heats), else the catalogue's.
        ValueType::Enum => match device_options.filter(|o| !o.is_empty()) {
            Some(d) => Ty::Opt(Some(d.to_vec())),
            None if !options.is_empty() => Ty::Opt(Some(options.to_vec())),
            None => Ty::Opt(None),
        },
        ValueType::Text => Ty::Text,
        ValueType::Instant => Ty::Instant,
        ValueType::Duration => Ty::Duration,
        ValueType::Color => Ty::Color,
        ValueType::TimeOfDay => Ty::TimeOfDay,
    }
}

pub(crate) fn var_type(ty: VarType, unit: Option<&str>) -> Ty {
    let q = unit.and_then(measure);
    match ty {
        VarType::Boolean => Ty::Bool,
        VarType::Number | VarType::Integer => Ty::Num(q),
        VarType::Text => Ty::Text,
        VarType::Enum => Ty::Opt(None),
        VarType::Instant => Ty::Instant,
        VarType::Duration => Ty::Duration,
        VarType::TimeOfDay => Ty::TimeOfDay,
        VarType::Color => Ty::Color,
        VarType::Person => Ty::Person,
        VarType::List => Ty::List(Box::new(Ty::Any)),
    }
}

/// Nodes and depth of an expression.
fn size(e: &Expr) -> (usize, usize) {
    let kids: Vec<&Expr> = match e {
        Expr::List { list } => list.iter().collect(),
        Expr::Count { equals: Some(x), .. } | Expr::Names { equals: Some(x), .. } => vec![x.as_ref()],
        Expr::Op { args, .. } | Expr::Fn { args: Some(args), .. } => args.iter().collect(),
        _ => Vec::new(),
    };
    let mut nodes = 1;
    let mut depth = 0;
    for k in kids {
        let (n, d) = size(k);
        nodes += n;
        depth = depth.max(d);
    }
    (nodes, depth + 1)
}

/// Where an expression or a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A rule's trigger: no run yet, so no variables and no trigger facts.
    Trigger,
    /// A rule's condition and steps.
    Rule,
    /// A routine's steps: variables and parameters, no trigger.
    Routine,
    /// A scene's settings and a recipe's defaults.
    Scene,
}

impl Scope {
    fn vars(self) -> bool {
        matches!(self, Scope::Rule | Scope::Routine)
    }
    fn facts(self) -> bool {
        self == Scope::Rule
    }
}

/// The type of the home's mode: one of the four.
fn home_mode_ty() -> Ty {
    Ty::Opt(Some(
        crate::HomeMode::ALL
            .iter()
            .map(|m| m.as_str().to_owned())
            .collect(),
    ))
}

#[derive(Debug, Default)]
struct TrigInfo {
    id: String,
    /// The part that fires it, when it is one part.
    part: Option<(String, String)>,
    /// A part fires it, which one is known only when it fires (a group).
    some_part: bool,
    value_ty: Option<Ty>,
    person: bool,
    event: bool,
    device: bool,
    /// An event that carries a text: a list's item, a calendar event's title.
    item: bool,
    /// A chat message, heard in this conversation.
    message: Option<doc::Conversation>,
    /// A calendar event: it gives the `event_` facts.
    calendar: bool,
    /// The calendars a calendar trigger can name.
    calendars: Option<Vec<String>>,
}

struct Ck<'a> {
    /// Who calendars are read as: the person who saves the document, and
    /// trusted calendars alone for a protected rule.
    reader: Reader,
    /// The rule has a step on a lock, a door or the alarm panel.
    protected: bool,
    home: &'a dyn Home,
    docs: Lookup<'a>,
    cat: &'static Catalogue,
    problems: Vec<Problem>,
    /// In a recipe: nothing of the home is checked.
    portable: bool,
    blanks: Option<&'a [BlankDef]>,
    used_blanks: BTreeSet<String>,
    vars: BTreeMap<String, Ty>,
    /// Variables a `set` may change: declared ones and parameters.
    declared: BTreeSet<String>,
    snapshots: BTreeSet<String>,
    triggers: Vec<TrigInfo>,
    this: &'a Document,
    has_location: bool,
}

impl<'a> Ck<'a> {
    fn prob(&mut self, at: impl Into<String>, code: ProblemCode, msg: impl Into<String>) {
        self.problems.push(Problem::new(at, code, msg));
    }

    // --- documents

    fn rule(&mut self, r: &'a Rule, at: &str) {
        self.duration_field(r.cooldown.as_ref(), &ptr(at, "cooldown"), MAX_WAIT_MS);
        let at_when = ptr(at, "when");
        for (i, t) in r.when.iter().enumerate() {
            let info = self.trigger(t, &idx(&at_when, i), Scope::Trigger);
            self.triggers.push(info);
        }
        self.variables(r.variables.as_deref(), &ptr(at, "variables"), Scope::Rule);
        self.implicit_vars(&r.then, &ptr(at, "then"));
        if let Some(c) = &r.condition {
            let p = ptr(at, "if");
            let t = self.root(c, &p, Scope::Rule);
            self.expect(&t, &Ty::Bool, &p);
        }
        self.steps(&r.then, &ptr(at, "then"), Scope::Rule, 1);
        self.words_stay(
            &r.then,
            &[r.variables.as_deref().unwrap_or(&[])],
            &ptr(at, "then"),
        );
        self.unlock_after_arrival(r, &at_when);
        let mut seen = BTreeMap::new();
        for (i, t) in r.when.iter().enumerate() {
            self.seen_id(&mut seen, &t.id, &ptr(&idx(&at_when, i), "id"));
        }
        self.step_ids(&r.then, &ptr(at, "then"), &mut seen);
    }

    /// An unlock, a disarm or an opening after an arrival waits for the
    /// arriving person to confirm it, which a person without a sign-in
    /// cannot do: such a rule would never open anything.
    fn unlock_after_arrival(&mut self, r: &Rule, at_when: &str) {
        if self.portable || !opens_in(self.home, &r.then) {
            return;
        }
        for (i, t) in r.when.iter().enumerate() {
            let When::Presence {
                who: doc::Who::People(people),
                change: doc::PresenceChange::Arrives,
                ..
            } = &t.what
            else {
                continue;
            };
            let known: Vec<crate::PersonInfo> = people.iter().filter_map(|p| self.home.person(p)).collect();
            if known.len() == people.len() && !known.iter().any(|p| p.signs_in) {
                let names: Vec<&str> = known.iter().map(|p| p.name.as_str()).collect();
                self.prob(
                    ptr(&idx(at_when, i), "who"),
                    ProblemCode::WrongType,
                    format!(
                        "an unlock, a disarm or an opening after an arrival waits for the arriving person to confirm it, and {} cannot: give them a sign-in, or leave that step out",
                        names.join(", ")
                    ),
                );
            }
        }
    }

    fn routine(&mut self, r: &'a Routine) {
        self.variables(r.parameters.as_deref(), "/parameters", Scope::Routine);
        self.variables(r.variables.as_deref(), "/variables", Scope::Routine);
        self.implicit_vars(&r.steps, "/steps");
        self.steps(&r.steps, "/steps", Scope::Routine, 1);
        self.words_stay(
            &r.steps,
            &[
                r.parameters.as_deref().unwrap_or(&[]),
                r.variables.as_deref().unwrap_or(&[]),
            ],
            "/steps",
        );
        let mut seen = BTreeMap::new();
        self.step_ids(&r.steps, "/steps", &mut seen);
    }

    fn scene(&mut self, s: &'a Scene) {
        for (i, set) in s.settings.iter().enumerate() {
            let at = idx("/settings", i);
            let parts = self.target(
                &set.target,
                &ptr(&at, "target"),
                Some(&set.capability),
                Scope::Scene,
                ProblemCode::UnknownCommand,
            );
            self.command_args(
                &set.capability,
                &set.command,
                set.args.as_ref(),
                &at,
                Scope::Scene,
                &parts,
            );
        }
    }

    fn recipe(&mut self, r: &'a Recipe) {
        self.portable = true;
        self.blanks = Some(&r.blanks);
        let mut ids = BTreeSet::new();
        for (i, b) in r.blanks.iter().enumerate() {
            let at = idx("/blanks", i);
            if !ids.insert(b.id.clone()) {
                self.prob(
                    ptr(&at, "id"),
                    ProblemCode::Shape,
                    format!("the blank {} is declared twice", b.id),
                );
            }
            if let Some(c) = &b.capability {
                self.capability(c, &ptr(&at, "capability"));
            }
            if let Some(k) = &b.kind
                && self.cat.kind(k).is_none()
            {
                self.prob(
                    ptr(&at, "kind"),
                    ProblemCode::UnknownId,
                    format!("there is no kind {k}"),
                );
            }
            if let Some(u) = &b.unit
                && quantity(u).is_none()
            {
                self.prob(
                    ptr(&at, "unit"),
                    ProblemCode::WrongUnit,
                    format!("there is no unit {u}"),
                );
            }
            if let Some(d) = &b.default {
                let p = ptr(&at, "default");
                let want = match b.ty {
                    BlankType::Number => Some(Ty::Num(b.unit.as_deref().and_then(measure))),
                    BlankType::Duration => Some(Ty::Duration),
                    BlankType::TimeOfDay => Some(Ty::TimeOfDay),
                    BlankType::Person => Some(Ty::Person),
                    BlankType::Option => Some(Ty::Opt(None)),
                    BlankType::Part | BlankType::Group | BlankType::Value => None,
                };
                match want {
                    Some(want) => {
                        let t = self.root(d, &p, Scope::Scene);
                        self.expect(&t, &want, &p);
                    }
                    None => self.prob(
                        p,
                        ProblemCode::Shape,
                        "a part, group or value blank has no default",
                    ),
                }
            }
        }
        self.rule(&r.rule, "/rule");
        for (i, b) in r.blanks.iter().enumerate() {
            if !self.used_blanks.contains(&b.id) {
                self.prob(
                    idx("/blanks", i),
                    ProblemCode::Shape,
                    format!("the blank {} is not used in the rule", b.id),
                );
            }
        }
    }

    fn seen_id(&mut self, seen: &mut BTreeMap<String, String>, id: &str, at: &str) {
        if let Some(first) = seen.get(id) {
            let msg = format!("the id {id} is also used at {first}");
            self.prob(at, ProblemCode::Shape, msg);
        } else {
            seen.insert(id.to_owned(), at.to_owned());
        }
    }

    fn step_ids(&mut self, steps: &[Step], at: &str, seen: &mut BTreeMap<String, String>) {
        for (i, s) in steps.iter().enumerate() {
            let p = idx(at, i);
            self.seen_id(seen, &s.id, &ptr(&p, "id"));
            match &s.what {
                Do::If { branches, otherwise } => {
                    for (b, br) in branches.iter().enumerate() {
                        self.step_ids(&br.then, &ptr(&idx(&ptr(&p, "branches"), b), "then"), seen);
                    }
                    if let Some(e) = otherwise {
                        self.step_ids(e, &ptr(&p, "else"), seen);
                    }
                }
                Do::Repeat { steps, .. } => self.step_ids(steps, &ptr(&p, "steps"), seen),
                Do::Parallel { branches, .. } => {
                    for (b, br) in branches.iter().enumerate() {
                        self.step_ids(br, &idx(&ptr(&p, "branches"), b), seen);
                    }
                }
                Do::WaitFor { trigger, .. } => {
                    self.seen_id(seen, &trigger.id, &ptr(&ptr(&p, "trigger"), "id"));
                }
                _ => {}
            }
            for (place, e) in s.what.inner_lists() {
                self.step_ids(e, &under(&p, place), seen);
            }
        }
    }

    fn variables(&mut self, vars: Option<&[Variable]>, at: &str, scope: Scope) {
        for (i, v) in vars.unwrap_or(&[]).iter().enumerate() {
            let p = idx(at, i);
            if self.vars.contains_key(&v.name) {
                self.prob(
                    ptr(&p, "name"),
                    ProblemCode::Shape,
                    format!("a variable named {} is declared twice", v.name),
                );
            }
            if let Some(u) = &v.unit
                && quantity(u).is_none()
            {
                self.prob(
                    ptr(&p, "unit"),
                    ProblemCode::WrongUnit,
                    format!("there is no unit {u}"),
                );
            }
            let ty = var_type(v.ty, v.unit.as_deref());
            if let Some(init) = &v.initial {
                let pi = ptr(&p, "initial");
                let t = self.root(init, &pi, scope);
                self.expect(&t, &ty, &pi);
                self.opt_literal(init, &pi, &ty);
            }
            self.vars.insert(v.name.clone(), ty);
            self.declared.insert(v.name.clone());
        }
    }

    /// Variables that steps make: `answer_into`, `for_each`'s `as`, a
    /// snapshot's `into`, an AI model's answer (`ask_ai`'s `into`).
    fn implicit_vars(&mut self, steps: &[Step], at: &str) {
        for (i, s) in steps.iter().enumerate() {
            let p = idx(at, i);
            match &s.what {
                Do::Notify {
                    answer_into: Some(v),
                    actions,
                    ..
                } => {
                    let answers: Vec<String> = actions
                        .iter()
                        .flatten()
                        .filter_map(|a| match a {
                            ActionDef::Answer { answer, .. } => Some(answer.clone()),
                            ActionDef::Routine { .. } => None,
                        })
                        .collect();
                    self.implicit(v, Ty::Opt(Some(answers)), &ptr(&p, "answer_into"));
                }
                Do::Snapshot { into, .. } => {
                    self.snapshots.insert(into.clone());
                    self.implicit(into, Ty::Snapshot, &ptr(&p, "into"));
                }
                Do::AskAi { into, .. } => self.implicit(into, Ty::Text, &ptr(&p, "into")),
                Do::SendMessage {
                    actions,
                    answer_into,
                    answered_by_into,
                    reply_into,
                    ..
                } => {
                    if let Some(v) = answer_into {
                        let answers: Vec<String> = actions
                            .iter()
                            .flatten()
                            .filter_map(|a| match a {
                                ActionDef::Answer { answer, .. } => Some(answer.clone()),
                                ActionDef::Routine { .. } => None,
                            })
                            .collect();
                        self.implicit(v, Ty::Opt(Some(answers)), &ptr(&p, "answer_into"));
                    }
                    if let Some(v) = answered_by_into {
                        self.implicit(v, Ty::Person, &ptr(&p, "answered_by_into"));
                    }
                    if let Some(v) = reply_into {
                        self.implicit(v, Ty::Text, &ptr(&p, "reply_into"));
                    }
                }
                Do::WebRequest { into: Some(into), .. } => self.implicit(into, Ty::Text, &ptr(&p, "into")),
                Do::Repeat { for_each, steps, .. } => {
                    if let Some(fe) = for_each {
                        self.implicit(&fe.var, Ty::Any, &ptr(&ptr(&p, "for_each"), "as"));
                    }
                    self.implicit_vars(steps, &ptr(&p, "steps"));
                }
                Do::If { branches, otherwise } => {
                    for (b, br) in branches.iter().enumerate() {
                        self.implicit_vars(&br.then, &ptr(&idx(&ptr(&p, "branches"), b), "then"));
                    }
                    if let Some(e) = otherwise {
                        self.implicit_vars(e, &ptr(&p, "else"));
                    }
                }
                Do::Parallel { branches, .. } => {
                    for (b, br) in branches.iter().enumerate() {
                        self.implicit_vars(br, &idx(&ptr(&p, "branches"), b));
                    }
                }
                _ => {}
            }
            for (place, e) in s.what.inner_lists() {
                self.implicit_vars(e, &under(&p, place));
            }
        }
    }

    fn implicit(&mut self, name: &str, ty: Ty, at: &str) {
        match self.vars.get(name).cloned() {
            None => {
                self.vars.insert(name.to_owned(), ty);
            }
            Some(existing) => {
                let fits = match (&existing, &ty) {
                    (Ty::Snapshot, Ty::Snapshot) => !self.declared.contains(name),
                    (_, Ty::Snapshot) | (Ty::Snapshot, _) => false,
                    (Ty::Opt(_) | Ty::Text, Ty::Opt(_)) => true,
                    (_, Ty::Any) | (Ty::Any, _) => true,
                    (a, b) => a.same_kind(b),
                };
                if !fits {
                    let msg = format!(
                        "{name} is {} here, but {} elsewhere",
                        ty.describe(),
                        existing.describe()
                    );
                    self.prob(at, ProblemCode::WrongType, msg);
                }
            }
        }
    }

    // --- triggers

    fn trigger(&mut self, t: &Trigger, at: &str, scope: Scope) -> TrigInfo {
        let mut info = TrigInfo {
            id: t.id.clone(),
            ..TrigInfo::default()
        };
        match &t.what {
            When::ValueChanges {
                value,
                from,
                to,
                hold,
            } => {
                let ty = self.trigger_value_ref(value, &ptr(at, "value"));
                if let ValueRef::Ref { device, part, .. } = value {
                    info.part = Some((device.clone(), part.clone()));
                } else {
                    info.some_part = true;
                }
                info.device = true;
                for (key, e) in [("from", from), ("to", to)] {
                    if let Some(e) = e {
                        let p = ptr(at, key);
                        let te = self.root(e, &p, scope);
                        self.expect(&te, &ty, &p);
                        self.opt_literal(e, &p, &ty);
                    }
                }
                info.value_ty = Some(ty);
                self.duration_field(hold.as_ref(), &ptr(at, "for"), MAX_WAIT_MS);
            }
            When::BestHours {
                device,
                capability,
                value,
                ..
            } => {
                let cap = self.capability(capability, &ptr(at, "capability"));
                let vdef = cap.and_then(|c| c.value(value));
                if cap.is_some() && vdef.is_none() {
                    self.prob(
                        ptr(at, "value"),
                        ProblemCode::UnknownId,
                        format!("{capability} has no value {value}"),
                    );
                }
                let ty = vdef.map_or(Ty::Any, |v| ty_of(v.kind, v.unit.as_deref(), &v.options, None));
                if !matches!(ty, Ty::Num(_) | Ty::Any) {
                    let msg = format!("the best hours need a number; this is {}", ty.describe());
                    self.prob(ptr(at, "value"), ProblemCode::WrongType, msg);
                }
                if cap.is_some_and(|c| c.value("starts").is_none()) {
                    self.prob(
                        ptr(at, "capability"),
                        ProblemCode::WrongType,
                        format!("{capability} has no hours: its parts give no starts"),
                    );
                }
                if !self.portable {
                    match self.home.device(device) {
                        None => self.prob(
                            ptr(at, "device"),
                            ProblemCode::UnknownId,
                            format!("there is no device {device}"),
                        ),
                        Some(d) => {
                            let hourly = d.parts.iter().any(|p| {
                                p.id.starts_with("hour_")
                                    && p.capability(capability)
                                        .is_some_and(|pc| pc.values.iter().any(|v| v == value))
                            });
                            if !hourly {
                                self.prob(
                                    ptr(at, "device"),
                                    ProblemCode::UnknownId,
                                    format!("{device} has no hours of {capability}.{value}"),
                                );
                            }
                        }
                    }
                }
                info.device = true;
                info.value_ty = Some(ty);
            }
            When::HomeMode { from, to } => {
                if from.is_some() && from == to {
                    self.prob(
                        ptr(at, "to"),
                        ProblemCode::Shape,
                        "the mode changes from one mode to another: from and to are the same",
                    );
                }
                info.value_ty = Some(home_mode_ty());
            }
            When::BecomesTrue { expr, hold } => {
                let p = ptr(at, "expr");
                let te = self.root(expr, &p, scope);
                self.expect(&te, &Ty::Bool, &p);
                self.duration_field(hold.as_ref(), &ptr(at, "for"), MAX_WAIT_MS);
            }
            When::Event {
                target,
                capability,
                event,
                data,
            } => {
                let pt = ptr(at, "target");
                if matches!(target, Target::Trigger { .. }) {
                    self.prob(
                        &pt,
                        ProblemCode::Shape,
                        "a trigger cannot listen to the part that fired",
                    );
                } else {
                    self.target(target, &pt, Some(capability), scope, ProblemCode::UnknownId);
                }
                match target {
                    Target::Part { device, part } => info.part = Some((device.clone(), part.clone())),
                    _ => info.some_part = true,
                }
                info.event = true;
                info.device = true;
                info.calendar = capability == calendar::CALENDAR;
                if info.calendar && !self.portable {
                    if let Target::Part { device, .. } = target
                        && self
                            .home
                            .calendar_info(&self.reader, device)
                            .is_none_or(|c| c.level.is_none())
                    {
                        self.prob(
                            ptr(at, "target"),
                            ProblemCode::UnknownId,
                            format!("there is no calendar {device}"),
                        );
                    }
                    for k in data.iter().flatten().map(|(k, _)| k) {
                        if !EVENT_FILTERS.contains(&k.as_str()) {
                            self.prob(
                                ptr(&ptr(at, "data"), k),
                                ProblemCode::Shape,
                                format!(
                                    "an event of a calendar is filtered by {k} with the trigger A calendar event (its words, place, people and tags at its saver's level), not here"
                                ),
                            );
                        }
                    }
                }
                if info.calendar && self.protected && !self.portable {
                    match target {
                        Target::Part { device, .. } => {
                            let trusted = self
                                .home
                                .calendar_info(&self.reader, device)
                                .is_some_and(|c| c.trusted_enough());
                            if !trusted {
                                self.prob(
                                    ptr(at, "target"),
                                    ProblemCode::UntrustedCalendar,
                                    "a rule with a step on a lock, a door or the alarm reads only calendars an administrator marked trusted",
                                );
                            }
                        }
                        _ => self.prob(
                            ptr(at, "target"),
                            ProblemCode::UntrustedCalendar,
                            "a rule with a step on a lock, a door or the alarm names its calendars, each trusted",
                        ),
                    }
                }
                if let Some(cap) = self.capability(capability, &ptr(at, "capability")) {
                    match cap.event(event) {
                        None => self.prob(
                            ptr(at, "event"),
                            ProblemCode::UnknownId,
                            format!("{capability} has no event {event}"),
                        ),
                        Some(ev) => {
                            // An event that carries a text (a list's item, a calendar
                            // event's title, a message on a topic) gives `trigger.item`.
                            info.item = ev.data.iter().any(|d| d.id == "text");
                            for (k, e) in data.iter().flatten() {
                                let p = ptr(&ptr(at, "data"), k);
                                let te = self.root(e, &p, scope);
                                match ev.data.iter().find(|d| d.id == *k) {
                                    None => self.prob(
                                        &p,
                                        ProblemCode::UnknownId,
                                        format!("the event {event} has no {k}"),
                                    ),
                                    Some(d) => {
                                        let want = ty_of(d.kind, d.unit.as_deref(), &[], None);
                                        self.expect(&te, &want, &p);
                                        if let Expr::Number { number, unit } = e
                                            && let Some((v, _)) = to_stored(*number, unit.as_deref())
                                        {
                                            let v = d.unit.as_deref().map_or(v, |u| from_stored(v, u));
                                            let low = d.min.is_some_and(|m| v < m - 1e-9);
                                            let high = d.max.is_some_and(|m| v > m + 1e-9);
                                            if low || high {
                                                self.prob(
                                                    ptr(&p, "number"),
                                                    ProblemCode::OutOfRange,
                                                    format!(
                                                        "{k} is from {} to {}",
                                                        d.min.unwrap_or(f64::MIN),
                                                        d.max.unwrap_or(f64::MAX)
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            When::Time { at: when, days } => {
                if days.as_ref().is_some_and(Vec::is_empty) {
                    self.prob(
                        ptr(at, "days"),
                        ProblemCode::Shape,
                        "name at least one day, or leave days out for every day",
                    );
                }
                if let doc::TimeAt::Value(r) = when {
                    let pa = ptr(at, "at");
                    match self.value_ref(r, &pa) {
                        Ty::Any | Ty::TimeOfDay => {}
                        Ty::Instant if days.is_some() => self.prob(
                            ptr(at, "days"),
                            ProblemCode::Shape,
                            "an instant happens once: leave the days out",
                        ),
                        Ty::Instant => {}
                        t => {
                            let msg = format!(
                                "this is {}, here a time of day or an instant is needed",
                                t.describe()
                            );
                            self.prob(pa, ProblemCode::WrongType, msg);
                        }
                    }
                }
            }
            When::Sun { .. } => {
                if !self.portable && !self.has_location {
                    self.prob(
                        at,
                        ProblemCode::UnknownId,
                        "the home's location is not set, so sunrise and sunset are not known: set it in the settings",
                    );
                }
            }
            When::Presence {
                who,
                which,
                change,
                place,
            } => {
                info.person = true;
                if let doc::Who::People(people) = who {
                    for (i, p) in people.iter().enumerate() {
                        self.person(p, &idx(&ptr(at, "who"), i));
                    }
                }
                if *who == doc::Who::All(doc::WhoAll::Everyone) {
                    if which.is_some() {
                        self.prob(
                            ptr(at, "which"),
                            ProblemCode::Shape,
                            "everyone is the last of the people who live here already: leave which out, or use anyone with first or last",
                        );
                    }
                    if !matches!(change, doc::PresenceChange::Arrives | doc::PresenceChange::Leaves) {
                        self.prob(
                            ptr(at, "change"),
                            ProblemCode::Shape,
                            "everyone arrives or leaves; for sleep, use anyone with first or last",
                        );
                    }
                }
                if doc::is_zone(place)
                    && matches!(
                        change,
                        doc::PresenceChange::FallsAsleep | doc::PresenceChange::WakesUp
                    )
                {
                    self.prob(
                        ptr(at, "change"),
                        ProblemCode::Shape,
                        "a person falls asleep and wakes up at home: with a zone, choose arrives or leaves",
                    );
                }
                self.presence_place(place, &ptr(at, "place"));
            }
            When::System { device, .. } => {
                if let Some(d) = device
                    && !self.portable
                    && self.home.device(d).is_none()
                {
                    self.prob(
                        ptr(at, "device"),
                        ProblemCode::UnknownId,
                        format!("there is no device {d}"),
                    );
                }
            }
            When::Webhook { .. } => {}
            When::Message { in_, from, words, .. } => {
                info.person = true;
                info.message = Some(in_.clone());
                self.message_trigger(in_, from.as_deref(), words.as_ref(), at);
            }
            When::Calendar(c) => {
                if scope != Scope::Trigger {
                    self.prob(
                        at,
                        ProblemCode::Shape,
                        "a calendar event starts a rule: a wait for one is not offered",
                    );
                }
                self.calendar_trigger(c, at, &mut info);
            }
        }
        info
    }

    // --- references

    /// A live value (a radar's position) is never kept and reaches no
    /// rule: naming one is a problem.
    fn not_live(&mut self, capability: &str, value: &str, at: &str) {
        if homesm_base::catalogue::is_live(capability, value) {
            self.prob(
                ptr(at, "value"),
                ProblemCode::WrongType,
                format!("{capability} {value} is live only and never kept: a rule cannot use it"),
            );
        }
    }

    fn capability(&mut self, id: &str, at: &str) -> Option<&'static Capability> {
        let c = self.cat.capability(id);
        if c.is_none() && !id.starts_with("vendor.") {
            self.prob(at, ProblemCode::UnknownId, format!("there is no capability {id}"));
        }
        c
    }

    fn person(&mut self, id: &str, at: &str) {
        if !self.portable && self.home.person(id).is_none() {
            self.prob(at, ProblemCode::UnknownId, format!("there is no person {id}"));
        }
    }

    /// Where a person may be: the home's place, or one of its zones.
    fn presence_place(&mut self, place: &str, at: &str) {
        if self.portable {
            return;
        }
        if doc::is_zone(place) {
            if self.home.zone(place).is_none() {
                self.prob(
                    at,
                    ProblemCode::UnknownId,
                    format!("the home has no zone {place}"),
                );
            }
            return;
        }
        match self.home.place(place) {
            None => self.prob(at, ProblemCode::UnknownId, format!("there is no place {place}")),
            Some(p) if p.kind != "home" => self.prob(
                at,
                ProblemCode::WrongType,
                format!(
                    "presence is known at the home and in its zones, and {} is a {}: choose the home or a zone",
                    p.name, p.kind
                ),
            ),
            Some(_) => {}
        }
    }

    fn part_info(&mut self, device: &str, part: &str, at: &str) -> Option<PartInfo> {
        let Some(d) = self.home.device(device) else {
            self.prob(
                ptr(at, "device"),
                ProblemCode::UnknownId,
                format!("there is no device {device}"),
            );
            return None;
        };
        let Some(p) = d.part(part) else {
            self.prob(
                ptr(at, "part"),
                ProblemCode::UnknownId,
                format!("{} ({device}) has no part {part}", d.name),
            );
            return None;
        };
        Some(p.clone())
    }

    fn blank_use(&mut self, blank: &str, at: &str, allowed: &[BlankType]) -> Option<&'a BlankDef> {
        let Some(blanks) = self.blanks else {
            self.prob(
                at,
                ProblemCode::BlankLeft,
                format!("the blank {blank} is not filled"),
            );
            return None;
        };
        self.used_blanks.insert(blank.to_owned());
        let Some(def) = blanks.iter().find(|b| b.id == blank) else {
            self.prob(
                at,
                ProblemCode::UnknownId,
                format!("no blank {blank} is declared"),
            );
            return None;
        };
        if !allowed.contains(&def.ty) {
            self.prob(
                at,
                ProblemCode::WrongType,
                format!(
                    "the blank {blank} is a {:?} blank, which cannot stand here",
                    def.ty
                )
                .to_lowercase(),
            );
        }
        Some(def)
    }

    fn value_ref(&mut self, r: &ValueRef, at: &str) -> Ty {
        if matches!(r, ValueRef::Group { .. }) {
            self.prob(
                at,
                ProblemCode::Shape,
                "only a trigger can watch the value of a group; elsewhere name one device part",
            );
            return Ty::Any;
        }
        self.any_value_ref(r, at)
    }

    /// A value a trigger watches: one part's, or each part's of a group.
    fn trigger_value_ref(&mut self, r: &ValueRef, at: &str) -> Ty {
        let ValueRef::Group {
            place,
            kind,
            include_inner_places,
            capability,
            value,
        } = r
        else {
            return self.any_value_ref(r, at);
        };
        self.target(
            &Target::Group {
                place: place.clone(),
                kind: kind.clone(),
                include_inner_places: *include_inner_places,
            },
            at,
            None,
            Scope::Rule,
            ProblemCode::UnknownId,
        );
        let cap = self.capability(capability, &ptr(at, "capability"));
        self.not_live(capability, value, at);
        match cap.and_then(|c| c.value(value)) {
            Some(v) => ty_of(v.kind, v.unit.as_deref(), &v.options, None),
            None => {
                if cap.is_some() {
                    self.prob(
                        ptr(at, "value"),
                        ProblemCode::UnknownId,
                        format!("{capability} has no value {value}"),
                    );
                }
                Ty::Any
            }
        }
    }

    fn any_value_ref(&mut self, r: &ValueRef, at: &str) -> Ty {
        match r {
            ValueRef::Group { .. } => Ty::Any,
            ValueRef::Blank { blank } => {
                let Some(def) = self.blank_use(blank, at, &[BlankType::Value]) else {
                    return Ty::Any;
                };
                match def.capability.as_deref().and_then(|c| self.cat.capability(c)) {
                    Some(cap) if cap.values.len() == 1 => {
                        let v = &cap.values[0];
                        ty_of(v.kind, v.unit.as_deref(), &v.options, None)
                    }
                    _ => Ty::Any,
                }
            }
            ValueRef::Ref {
                device,
                part,
                capability,
                value,
            } => {
                let cap = self.capability(capability, &ptr(at, "capability"));
                self.not_live(capability, value, at);
                if capability == calendar::CALENDAR {
                    // A calendar's value (event, next_event, next_starts) is
                    // a calendar input: of a calendar the saver sees, and in
                    // a protected rule a trusted one.
                    self.calendar_input(device, at);
                }
                let vdef = cap.and_then(|c| c.value(value));
                if cap.is_some() && vdef.is_none() {
                    self.prob(
                        ptr(at, "value"),
                        ProblemCode::UnknownId,
                        format!("{capability} has no value {value}"),
                    );
                }
                let mut device_options: Vec<String> = Vec::new();
                if !self.portable
                    && let Some(p) = self.part_info(device, part, at)
                {
                    match p.capability(capability) {
                        None => self.prob(
                            ptr(at, "capability"),
                            ProblemCode::UnknownId,
                            format!("{device} {part} has no {capability}"),
                        ),
                        Some(pc) => {
                            if vdef.is_some() && !pc.values.iter().any(|v| v == value) {
                                self.prob(
                                    ptr(at, "value"),
                                    ProblemCode::UnknownId,
                                    format!("{device} {part} does not report {capability}.{value}"),
                                );
                            }
                            if let Some(l) = pc.limits.get(value) {
                                device_options = l.options.clone();
                            }
                        }
                    }
                }
                match vdef {
                    Some(v) => ty_of(v.kind, v.unit.as_deref(), &v.options, Some(&device_options)),
                    None => Ty::Any,
                }
            }
        }
    }

    /// Checks a target; gives the parts it names when they are known now.
    fn target(
        &mut self,
        t: &Target,
        at: &str,
        capability: Option<&str>,
        scope: Scope,
        code: ProblemCode,
    ) -> Vec<(String, String)> {
        match t {
            Target::Part { device, part } => {
                if self.portable {
                    return Vec::new();
                }
                let Some(info) = self.part_info(device, part, at) else {
                    return Vec::new();
                };
                if let Some(c) = capability
                    && info.capability(c).is_none()
                {
                    self.prob(at, code, format!("{device} {part} has no {c}"));
                    return Vec::new();
                }
                vec![(device.clone(), part.clone())]
            }
            Target::Group { place, kind, .. } => {
                if !self.portable && self.home.place(place).is_none() {
                    self.prob(
                        ptr(at, "place"),
                        ProblemCode::UnknownId,
                        format!("there is no place {place}"),
                    );
                }
                if self.cat.kind(kind).is_none() {
                    self.prob(
                        ptr(at, "kind"),
                        ProblemCode::UnknownId,
                        format!("there is no kind {kind}"),
                    );
                }
                Vec::new()
            }
            Target::Trigger { .. } => {
                if !scope.facts() {
                    self.prob(
                        at,
                        ProblemCode::Shape,
                        "only a rule's steps can use the part that fired",
                    );
                    return Vec::new();
                }
                let parts: Vec<(String, String)> =
                    self.triggers.iter().filter_map(|t| t.part.clone()).collect();
                let some = self.triggers.iter().any(|t| t.some_part);
                if parts.is_empty() && !some {
                    self.prob(
                        at,
                        ProblemCode::UnknownId,
                        "no trigger of this rule is a device part",
                    );
                }
                let mut fit = Vec::new();
                for (d, p) in parts {
                    if self.portable {
                        continue;
                    }
                    let has = self.home.device(&d).and_then(|dev| {
                        dev.part(&p)
                            .map(|pi| capability.is_none_or(|c| pi.capability(c).is_some()))
                    });
                    match has {
                        Some(true) => fit.push((d, p)),
                        Some(false) => {
                            let c = capability.unwrap_or_default();
                            self.prob(
                                at,
                                code,
                                format!("{d} {p}, which can start this rule, has no {c}"),
                            );
                        }
                        None => {}
                    }
                }
                fit
            }
            Target::Blank { blank } => {
                if let Some(def) = self.blank_use(blank, at, &[BlankType::Part, BlankType::Group])
                    && let (Some(bc), Some(c)) = (def.capability.as_deref(), capability)
                    && bc != c
                {
                    self.prob(
                        at,
                        ProblemCode::WrongType,
                        format!("the blank {blank} offers parts with {bc}, but this uses {c}"),
                    );
                }
                Vec::new()
            }
        }
    }

    /// A `say` step: its voice is one part with `speech` (and a voice it
    /// names one of that part's), its players parts with `media_playback`
    /// that play addresses, or groups; its text's values check like a
    /// notification's.
    #[allow(clippy::too_many_arguments)]
    fn say(
        &mut self,
        text: &[TextPart],
        voice: &Target,
        voice_name: Option<&str>,
        on: &[Target],
        retry: Option<&doc::Retry>,
        at: &str,
        scope: Scope,
    ) {
        let mut written = 0;
        for (i, tp) in text.iter().enumerate() {
            match tp {
                TextPart::Expr { expr } => {
                    self.root(expr, &ptr(&idx(&ptr(at, "text"), i), "expr"), scope);
                }
                TextPart::Text { text } => written += text.chars().count(),
            }
        }
        if written > doc::MAX_SAY_TEXT {
            self.prob(
                ptr(at, "text"),
                ProblemCode::Limit,
                format!("a voice says at most {} characters at once", doc::MAX_SAY_TEXT),
            );
        }
        let pv = ptr(at, "voice");
        match voice {
            Target::Group { .. } => self.prob(&pv, ProblemCode::Shape, "a voice is one device's part"),
            Target::Blank { blank } => {
                if let Some(def) = self.blank_use(blank, &pv, &[BlankType::Part])
                    && let Some(c) = def.capability.as_deref().filter(|c| *c != SPEECH)
                {
                    self.prob(
                        &pv,
                        ProblemCode::WrongType,
                        format!("the blank {blank} offers parts with {c}, but a voice has speech"),
                    );
                }
            }
            _ => {
                let parts = self.target(voice, &pv, Some(SPEECH), scope, ProblemCode::WrongType);
                if let (Some(name), Target::Part { device, part }) = (voice_name, voice)
                    && parts.len() == 1
                {
                    let voices: Vec<String> = self
                        .home
                        .device(device)
                        .and_then(|d| {
                            d.part(part)?
                                .capability(SPEECH)?
                                .limits
                                .get("voice")
                                .map(|l| l.options.clone())
                        })
                        .unwrap_or_default();
                    if !voices.is_empty() && !voices.iter().any(|v| v == name) {
                        self.prob(
                            ptr(at, "voice_name"),
                            ProblemCode::OutOfRange,
                            format!("{device} {part} has no voice {name}: {}", voices.join(", ")),
                        );
                    }
                }
            }
        }
        for (i, t) in on.iter().enumerate() {
            let p = idx(&ptr(at, "on"), i);
            for (d, part) in self.target(t, &p, Some(PLAYBACK), scope, ProblemCode::WrongType) {
                let plays = self.home.device(&d).is_some_and(|x| {
                    x.part(&part)
                        .and_then(|x| x.capability(PLAYBACK))
                        .is_some_and(|c| c.features.iter().any(|f| f == PLAY_URL))
                });
                if !plays {
                    self.prob(
                        &p,
                        ProblemCode::WrongType,
                        format!("{d} {part} does not play addresses, so it cannot say anything"),
                    );
                }
            }
        }
        if let Some(r) = retry {
            self.duration_field(Some(&r.gap), &ptr(&ptr(at, "retry"), "gap"), MAX_RETRY_GAP_MS);
        }
    }

    /// A notification's picture: one part with `camera` and its feature
    /// `snapshot`.
    fn picture(&mut self, t: &Target, at: &str, scope: Scope) {
        match t {
            Target::Group { .. } => self.prob(
                at,
                ProblemCode::Shape,
                "a picture comes from one camera, not from a group",
            ),
            Target::Blank { blank } => {
                if let Some(def) = self.blank_use(blank, at, &[BlankType::Part])
                    && let Some(c) = def.capability.as_deref().filter(|c| *c != CAMERA)
                {
                    self.prob(
                        at,
                        ProblemCode::WrongType,
                        format!("the blank {blank} offers parts with {c}, but a picture comes from a camera"),
                    );
                }
            }
            _ => {
                for (d, p) in self.target(t, at, Some(CAMERA), scope, ProblemCode::WrongType) {
                    let takes = self.home.device(&d).is_some_and(|x| {
                        x.part(&p)
                            .and_then(|x| x.capability(CAMERA))
                            .is_some_and(|c| c.features.iter().any(|f| f == SNAPSHOT))
                    });
                    if !takes {
                        self.prob(
                            at,
                            ProblemCode::WrongType,
                            format!("{d} {p} takes no still pictures"),
                        );
                    }
                }
            }
        }
    }

    fn duration_field(&mut self, d: Option<&Dur>, at: &str, max: i64) {
        match d {
            Some(Dur::Blank { blank }) => {
                self.blank_use(blank, at, &[BlankType::Duration]);
            }
            Some(Dur::Iso(s)) if parse_duration(s).is_some_and(|ms| ms > max) => {
                let limit = if max == MAX_COMMAND_TIMEOUT_MS {
                    "60 s"
                } else {
                    "7 days"
                };
                self.prob(at, ProblemCode::Limit, format!("{s} is longer than {limit}"));
            }
            None | Some(Dur::Iso(_)) => {}
        }
    }

    // --- commands

    fn command_args(
        &mut self,
        capability: &str,
        command: &str,
        args: Option<&std::collections::BTreeMap<String, Expr>>,
        at: &str,
        scope: Scope,
        parts: &[(String, String)],
    ) {
        let pa = ptr(at, "args");
        let cap = self.capability(capability, &ptr(at, "capability"));
        let cmd = cap.and_then(|c| c.command(command));
        if cap.is_some() && cmd.is_none() {
            self.prob(
                ptr(at, "command"),
                ProblemCode::UnknownCommand,
                format!("{capability} has no command {command}"),
            );
        }
        // A part named on its own must have the feature the command needs;
        // a group leaves out the parts that do not (eval::taking).
        if let Some(f) = cmd.and_then(|c| c.feature.as_deref()) {
            for (d, p) in parts {
                let has = self.home.device(d).is_some_and(|x| {
                    x.part(p)
                        .and_then(|x| x.capability(capability))
                        .is_some_and(|c| c.features.iter().any(|x| x == f))
                });
                if !has {
                    self.prob(
                        ptr(at, "command"),
                        ProblemCode::UnknownCommand,
                        format!("{d} {p} cannot {command}: it does not have the feature {f}"),
                    );
                }
            }
        }
        for (name, e) in args.into_iter().flatten() {
            let p = ptr(&pa, name);
            let t = self.root(e, &p, scope);
            let Some(cmd) = cmd else { continue };
            match cmd.args.iter().find(|a| a.id == *name) {
                None => self.prob(
                    &p,
                    ProblemCode::UnknownId,
                    format!("{command} has no argument {name}"),
                ),
                Some(def) => self.arg(e, &t, def, &p, capability, parts),
            }
        }
        // A removal by `event` needs no title: the title is then ignored.
        let by_id = capability == calendar::CALENDAR
            && command == "remove_event"
            && args.is_some_and(|a| a.contains_key("event"));
        if let Some(cmd) = cmd {
            for def in &cmd.args {
                if by_id && def.id == "title" {
                    continue;
                }
                if def.required && !args.is_some_and(|a| a.contains_key(&def.id)) {
                    let where_ = if args.is_some() { pa.clone() } else { at.to_owned() };
                    self.prob(
                        where_,
                        ProblemCode::MissingArgument,
                        format!("{command} needs {}", def.id),
                    );
                }
            }
        }
    }

    fn arg(
        &mut self,
        e: &Expr,
        t: &Ty,
        def: &ArgDef,
        at: &str,
        capability: &str,
        parts: &[(String, String)],
    ) {
        let limits: Vec<(String, crate::ValueLimits)> = parts
            .iter()
            .filter_map(|(d, p)| {
                let dev = self.home.device(d)?;
                let l = dev.part(p)?.capability(capability)?.limits.get(&def.id)?.clone();
                Some((format!("{d} {p}"), l))
            })
            .collect();
        let device_options = limits.first().map(|(_, l)| l.options.as_slice());
        let want = ty_of(def.kind, def.unit.as_deref(), &def.options, device_options);
        // Lists travel to a calendar as text: ids and words separated by commas.
        if capability == calendar::CALENDAR && want == Ty::Text && matches!(t, Ty::List(_)) {
            return;
        }
        self.expect(t, &want, at);
        self.opt_literal(e, at, &want);
        match e {
            Expr::Number { number, unit } if matches!(want, Ty::Num(_)) => {
                let Some((stored, _)) = to_stored(*number, unit.as_deref()) else {
                    return;
                };
                let v = def.unit.as_deref().map_or(stored, |u| from_stored(stored, u));
                let sym = def
                    .unit
                    .as_deref()
                    .and_then(|u| self.cat.units.unit(u))
                    .map(|u| format!(" {}", u.symbol))
                    .unwrap_or_default();
                let pn = ptr(at, "number");
                if def.kind == ValueType::Integer && (v - v.round()).abs() > 1e-9 {
                    self.prob(
                        &pn,
                        ProblemCode::WrongType,
                        format!("{} must be a whole number", def.id),
                    );
                }
                if let Some(min) = def.min
                    && v < min - 1e-9
                {
                    self.prob(
                        &pn,
                        ProblemCode::OutOfRange,
                        format!("{} is at least {min}{sym}", def.id),
                    );
                }
                if let Some(ArgMax::Number(max)) = def.max
                    && v > max + 1e-9
                {
                    self.prob(
                        &pn,
                        ProblemCode::OutOfRange,
                        format!("{} is at most {max}{sym}", def.id),
                    );
                }
                for (who, l) in &limits {
                    if let Some(min) = l.min
                        && v < min - 1e-9
                    {
                        self.prob(
                            &pn,
                            ProblemCode::OutOfRange,
                            format!("{who} allows at least {min}{sym}"),
                        );
                    }
                    if let Some(max) = l.max
                        && v > max + 1e-9
                    {
                        self.prob(
                            &pn,
                            ProblemCode::OutOfRange,
                            format!("{who} allows at most {max}{sym}"),
                        );
                    }
                }
            }
            Expr::Text { text } => {
                // A text's limit `max` is its longest length, in characters.
                for (who, l) in &limits {
                    if let Some(max) = l.max
                        && text.chars().count() as f64 > max
                    {
                        self.prob(
                            ptr(at, "text"),
                            ProblemCode::OutOfRange,
                            format!("{who} allows at most {max} characters"),
                        );
                    }
                }
            }
            Expr::Duration { duration } => {
                if let Some(ArgMax::Duration(max)) = &def.max
                    && let (Some(v), Some(m)) = (parse_duration(duration), parse_duration(max))
                    && v > m
                {
                    self.prob(
                        ptr(at, "duration"),
                        ProblemCode::OutOfRange,
                        format!("{} is at most {max}", def.id),
                    );
                }
            }
            _ => {}
        }
    }

    // --- steps

    fn steps(&mut self, steps: &[Step], at: &str, scope: Scope, depth: u32) {
        if depth > MAX_STEP_DEPTH {
            self.prob(at, ProblemCode::Limit, "steps are nested more than 8 deep");
            return;
        }
        for (i, s) in steps.iter().enumerate() {
            self.step(s, &idx(at, i), scope, depth);
        }
    }

    /// A wait's reminder, which must come before its limit to ever run.
    fn reminder(&mut self, s: &Step, timeout: &Dur, at: &str) {
        if let Do::WaitUntil {
            reminder: Some(r), ..
        }
        | Do::WaitFor {
            reminder: Some(r), ..
        } = &s.what
        {
            let pa = ptr(&ptr(at, "reminder"), "after");
            self.duration_field(Some(&r.after), &pa, MAX_WAIT_MS);
            if let (Some(a), Some(l)) = (r.after.ms(), timeout.ms())
                && a >= l
            {
                self.prob(
                    pa,
                    ProblemCode::Limit,
                    "the reminder comes after the limit, so it would never run",
                );
            }
        }
    }

    fn step(&mut self, s: &Step, at: &str, scope: Scope, depth: u32) {
        for (place, e) in s.what.inner_lists() {
            self.steps(e, &under(at, place), scope, depth + 1);
        }
        match &s.what {
            Do::Command {
                target,
                capability,
                command,
                args,
                timeout,
                wait_for_outcome,
                retry,
                failed,
            } => {
                let parts = self.target(
                    target,
                    &ptr(at, "target"),
                    Some(capability),
                    scope,
                    ProblemCode::UnknownCommand,
                );
                self.command_args(capability, command, args.as_ref(), at, scope, &parts);
                if capability == calendar::CALENDAR {
                    self.calendar_command(target, command, args.as_ref(), &parts, at);
                }
                // Every text a command takes reaches others: a message to a
                // chat or a topic, a list's item, a printer, a speaker; an
                // event's title, place, notes and tags reach whoever sees
                // the calendar it is written to.
                let texts: Vec<TextPart> = args
                    .iter()
                    .flat_map(|a| a.iter())
                    .filter(|(name, _)| calendar::sends_text(capability, command, name))
                    .map(|(_, e)| TextPart::Expr { expr: e.clone() })
                    .collect();
                if !texts.is_empty() {
                    let refs: Vec<&TextPart> = texts.iter().collect();
                    if capability == calendar::CALENDAR {
                        let mut targets: Vec<String> = parts.iter().map(|(d, _)| d.clone()).collect();
                        if matches!(target, Target::Trigger { .. }) {
                            for t in self.triggers.iter().filter(|t| t.calendar) {
                                targets.extend(t.calendars.clone().unwrap_or_default());
                            }
                        }
                        targets.sort();
                        targets.dedup();
                        self.calendar_sink(&refs, calendar::SaveSink::Calendars(&targets), at);
                    } else {
                        self.calendar_sink(&refs, calendar::SaveSink::Everyone, at);
                    }
                }
                self.duration_field(timeout.as_ref(), &ptr(at, "timeout"), MAX_COMMAND_TIMEOUT_MS);
                if let Some(r) = retry {
                    self.duration_field(Some(&r.gap), &ptr(&ptr(at, "retry"), "gap"), MAX_RETRY_GAP_MS);
                }
                // Whether it succeeded is known only when the run waits for the outcome.
                if *wait_for_outcome == Some(false) && (retry.is_some() || failed.is_some()) {
                    let p = ptr(at, if retry.is_some() { "retry" } else { "failed" });
                    self.prob(
                        p,
                        ProblemCode::Shape,
                        "a command that does not wait for its outcome cannot know it failed",
                    );
                }
            }
            Do::Delay { dur } => {
                let p = ptr(at, "for");
                let t = self.root(dur, &p, scope);
                self.expect(&t, &Ty::Duration, &p);
                if let Expr::Duration { duration } = dur
                    && parse_duration(duration).is_some_and(|ms| ms > MAX_WAIT_MS)
                {
                    self.prob(
                        ptr(&p, "duration"),
                        ProblemCode::Limit,
                        "a delay is at most 7 days",
                    );
                }
            }
            Do::WaitUntil {
                expr,
                hold,
                timeout,
                timed_out,
                ..
            } => {
                let p = ptr(at, "expr");
                let t = self.root(expr, &p, scope);
                self.expect(&t, &Ty::Bool, &p);
                self.duration_field(hold.as_ref(), &ptr(at, "for"), MAX_WAIT_MS);
                self.duration_field(Some(timeout), &ptr(at, "timeout"), MAX_WAIT_MS);
                let _ = timed_out;
                self.reminder(s, timeout, at);
            }
            Do::WaitFor {
                trigger,
                timeout,
                timed_out,
                ..
            } => {
                self.trigger(trigger, &ptr(at, "trigger"), scope);
                self.duration_field(Some(timeout), &ptr(at, "timeout"), MAX_WAIT_MS);
                let _ = timed_out;
                self.reminder(s, timeout, at);
            }
            Do::If { branches, otherwise } => {
                for (b, br) in branches.iter().enumerate() {
                    let pb = idx(&ptr(at, "branches"), b);
                    let pw = ptr(&pb, "when");
                    let t = self.root(&br.when, &pw, scope);
                    self.expect(&t, &Ty::Bool, &pw);
                    self.steps(&br.then, &ptr(&pb, "then"), scope, depth + 1);
                }
                if let Some(e) = otherwise {
                    self.steps(e, &ptr(at, "else"), scope, depth + 1);
                }
            }
            Do::Repeat {
                count,
                while_,
                until,
                for_each,
                steps,
                ..
            } => {
                if let Some(c) = count {
                    let p = ptr(at, "count");
                    let t = self.root(c, &p, scope);
                    self.expect(&t, &Ty::Num(None), &p);
                }
                for (key, e) in [("while", while_), ("until", until)] {
                    if let Some(e) = e {
                        let p = ptr(at, key);
                        let t = self.root(e, &p, scope);
                        self.expect(&t, &Ty::Bool, &p);
                    }
                }
                if let Some(fe) = for_each {
                    let p = ptr(&ptr(at, "for_each"), "items");
                    match self.root(&fe.items, &p, scope) {
                        Ty::List(item) => {
                            self.vars.insert(fe.var.clone(), *item);
                        }
                        Ty::Any => {}
                        other => {
                            let msg = format!("for_each needs a list; this is {}", other.describe());
                            self.prob(p, ProblemCode::WrongType, msg);
                        }
                    }
                }
                self.steps(steps, &ptr(at, "steps"), scope, depth + 1);
            }
            Do::Parallel {
                branches,
                continue_after,
                others,
            } => {
                for (b, br) in branches.iter().enumerate() {
                    self.steps(br, &idx(&ptr(at, "branches"), b), scope, depth + 1);
                }
                let n = branches.len();
                if let Some(c) = continue_after
                    && *c as usize > n
                {
                    let msg = format!("it can go on after at most its {n} paths");
                    self.prob(ptr(at, "continue_after"), ProblemCode::OutOfRange, msg);
                }
                if others.is_some() && continue_after.is_none_or(|c| c as usize >= n) {
                    let msg = "others is only for a step that goes on before every path is done";
                    self.prob(ptr(at, "others"), ProblemCode::Shape, msg);
                }
            }
            Do::Set { variable, value } => {
                let p = ptr(at, "value");
                let t = self.root(value, &p, scope);
                match self.vars.get(variable).cloned() {
                    Some(vt) if self.declared.contains(variable) => {
                        self.expect(&t, &vt, &p);
                        self.opt_literal(value, &p, &vt);
                    }
                    _ => self.prob(
                        ptr(at, "variable"),
                        ProblemCode::UnknownId,
                        format!("declare the variable {variable} to set it"),
                    ),
                }
            }
            Do::RunRoutine { routine, args, .. } => self.run_routine(routine, args.as_ref(), at, scope),
            Do::ApplyScene { scene, transition } => {
                if !self.portable && (self.docs)(DocKind::Scene, scene).is_none() {
                    self.prob(
                        ptr(at, "scene"),
                        ProblemCode::UnknownId,
                        format!("there is no scene {scene}"),
                    );
                }
                if let Some(t) = transition {
                    self.duration_field(Some(&Dur::Iso(t.clone())), &ptr(at, "transition"), MAX_WAIT_MS);
                }
            }
            Do::Notify {
                to,
                title,
                message,
                actions,
                wait,
                answer_into,
                picture,
                ..
            } => {
                if let Some(t) = picture {
                    self.picture(t, &ptr(at, "picture"), scope);
                }
                if let Recipients::People(people) = to {
                    for (i, p) in people.iter().enumerate() {
                        self.person_or_group(p, &idx(&ptr(at, "to"), i));
                    }
                }
                // A group of people is judged as its people now, as a run
                // judges it (rules.md, "Levels").
                let people: Vec<String> = match to {
                    Recipients::People(list) => list
                        .iter()
                        .flat_map(|p| {
                            if doc::is_people_group(p) {
                                self.home.people_group(p).map(|g| g.people).unwrap_or_default()
                            } else {
                                vec![p.clone()]
                            }
                        })
                        .collect(),
                    Recipients::All(_) => Vec::new(),
                };
                let sink = match to {
                    Recipients::People(_) => calendar::SaveSink::People(&people),
                    Recipients::All(_) => calendar::SaveSink::Everyone,
                };
                let parts: Vec<&TextPart> = title.iter().flatten().chain(message.iter()).collect();
                self.calendar_sink(&parts, sink, at);
                for (key, parts) in [("title", title.as_deref()), ("message", Some(message.as_slice()))] {
                    for (i, tp) in parts.unwrap_or(&[]).iter().enumerate() {
                        if let TextPart::Expr { expr } = tp {
                            self.root(expr, &ptr(&idx(&ptr(at, key), i), "expr"), scope);
                        }
                    }
                }
                let mut answers = 0;
                for (i, a) in actions.iter().flatten().enumerate() {
                    match a {
                        ActionDef::Routine { routine, .. } => {
                            if !self.portable && (self.docs)(DocKind::Routine, routine).is_none() {
                                self.prob(
                                    ptr(&idx(&ptr(at, "actions"), i), "routine"),
                                    ProblemCode::UnknownId,
                                    format!("there is no routine {routine}"),
                                );
                            }
                        }
                        ActionDef::Answer { .. } => answers += 1,
                    }
                }
                if wait.is_some() && answers == 0 {
                    self.prob(
                        ptr(at, "wait"),
                        ProblemCode::MissingArgument,
                        "a wait for an answer needs a button that answers",
                    );
                }
                if answer_into.is_some() && wait.is_none() {
                    self.prob(
                        ptr(at, "answer_into"),
                        ProblemCode::MissingArgument,
                        "answer_into needs wait: how long to wait for the answer",
                    );
                }
                self.duration_field(wait.as_ref(), &ptr(at, "wait"), MAX_WAIT_MS);
            }
            Do::Say {
                text,
                voice,
                voice_name,
                on,
                retry,
                ..
            } => {
                self.say(text, voice, voice_name.as_deref(), on, retry.as_ref(), at, scope);
                let parts: Vec<&TextPart> = text.iter().collect();
                self.calendar_sink(&parts, calendar::SaveSink::Everyone, at);
            }
            Do::Stop { .. } => {}
            Do::Presence { person, .. } => {
                if person != doc::EVERYONE_HOME {
                    self.person(person, &ptr(at, "person"));
                }
            }
            Do::StopRuns { rule, routine } => {
                let named = match (rule, routine) {
                    (Some(r), _) => Some((DocKind::Rule, r, "rule")),
                    (_, Some(r)) => Some((DocKind::Routine, r, "routine")),
                    _ => None,
                };
                let itself = match (self.this, named) {
                    (Document::Rule(me), Some((DocKind::Rule, id, _))) => me.id == *id,
                    (Document::Routine(me), Some((DocKind::Routine, id, _))) => me.id == *id,
                    _ => false,
                };
                if let Some((kind, id, key)) = named
                    && !itself
                    && !self.portable
                    && (self.docs)(kind, id).is_none()
                {
                    self.prob(
                        ptr(at, key),
                        ProblemCode::UnknownId,
                        format!("there is no {} {id}", kind.as_str()),
                    );
                }
            }
            // The parser takes Home, Away and Night only: a holiday has its days.
            Do::SetHomeMode { .. } => {}
            Do::SwitchRule { rule, .. } => {
                let pr = ptr(at, "rule");
                if matches!(self.this, Document::Rule(me) if me.id == *rule) {
                    self.prob(
                        pr,
                        ProblemCode::Shape,
                        "a rule cannot turn itself on or off; give it a condition on a switch of the home's own",
                    );
                } else if !self.portable && (self.docs)(DocKind::Rule, rule).is_none() {
                    self.prob(pr, ProblemCode::UnknownId, format!("there is no rule {rule}"));
                }
            }
            Do::Snapshot {
                targets,
                capabilities,
                ..
            } => {
                for (i, t) in targets.iter().enumerate() {
                    self.target(
                        t,
                        &idx(&ptr(at, "targets"), i),
                        None,
                        scope,
                        ProblemCode::UnknownId,
                    );
                }
                for (i, c) in capabilities.iter().enumerate() {
                    let p = idx(&ptr(at, "capabilities"), i);
                    if NEVER_RESTORED.contains(&c.as_str()) {
                        self.prob(
                            p,
                            ProblemCode::WrongType,
                            format!(
                                "{c} is never put back by a rule: it could unlock a door or disarm the alarm with no person deciding"
                            ),
                        );
                    } else if self.capability(c, &p).is_some() && !RESTORABLE.iter().any(|r| r.0 == c) {
                        let mut names: Vec<&str> = RESTORABLE.iter().map(|r| r.0).collect();
                        names.dedup();
                        self.prob(
                            p,
                            ProblemCode::WrongType,
                            format!("{c} cannot be put back; these can: {}", names.join(", ")),
                        );
                    }
                }
            }
            Do::AskAi {
                ai,
                prompt,
                tools,
                timeout,
                ..
            } => {
                self.ask_ai(ai, prompt, tools, timeout.as_ref(), at, scope);
                let parts: Vec<&TextPart> = prompt.iter().collect();
                self.calendar_sink(&parts, calendar::SaveSink::Everyone, at);
            }
            Do::WebRequest {
                service,
                path,
                headers,
                body,
                timeout,
                ..
            } => {
                self.web_request(
                    service,
                    path.as_deref(),
                    headers,
                    body.as_deref(),
                    timeout.as_ref(),
                    at,
                    scope,
                );
                let parts: Vec<&TextPart> = path
                    .iter()
                    .flatten()
                    .chain(body.iter().flatten())
                    .chain(headers.iter().flat_map(|h| h.value.iter()))
                    .collect();
                self.calendar_sink(&parts, calendar::SaveSink::Everyone, at);
            }
            Do::SendMessage {
                to,
                text,
                mention,
                reply_to,
                picture,
                actions,
                wait,
                answer_into,
                answered_by_into,
                reply_into,
                answer_from,
                ..
            } => self.send_message(
                chat::SendMessage {
                    to,
                    text,
                    mention: mention.as_ref(),
                    reply_to: reply_to.as_ref(),
                    picture: picture.as_ref(),
                    actions: actions.as_deref(),
                    wait: wait.as_ref(),
                    answer_into: answer_into.as_deref(),
                    answered_by_into: answered_by_into.as_deref(),
                    reply_into: reply_into.as_deref(),
                    answer_from: answer_from.as_deref(),
                },
                at,
                scope,
            ),
            Do::Restore { from, transition } => {
                if !self.snapshots.contains(from) {
                    self.prob(
                        ptr(at, "from"),
                        ProblemCode::UnknownId,
                        format!("no snapshot step keeps anything in {from}"),
                    );
                }
                self.duration_field(transition.as_ref(), &ptr(at, "transition"), MAX_WAIT_MS);
            }
        }
    }

    fn run_routine(
        &mut self,
        routine: &str,
        args: Option<&std::collections::BTreeMap<String, Expr>>,
        at: &str,
        scope: Scope,
    ) {
        let pa = ptr(at, "args");
        let mut given: Vec<(String, Ty, &Expr)> = Vec::new();
        for (k, e) in args.into_iter().flatten() {
            let t = self.root(e, &ptr(&pa, k), scope);
            given.push((k.clone(), t, e));
        }
        if self.portable {
            return;
        }
        let pr = ptr(at, "routine");
        let found = self.routine_doc(routine);
        let Some(doc) = found else {
            self.prob(
                pr,
                ProblemCode::UnknownId,
                format!("there is no routine {routine}"),
            );
            return;
        };
        let Document::Routine(r) = doc.as_ref() else {
            return;
        };
        let params = r.parameters.as_deref().unwrap_or(&[]);
        for (k, t, e) in &given {
            let p = ptr(&pa, k);
            match params.iter().find(|x| x.name == *k) {
                None => self.prob(
                    p,
                    ProblemCode::UnknownId,
                    format!("{routine} has no parameter {k}"),
                ),
                Some(def) => {
                    let want = var_type(def.ty, def.unit.as_deref());
                    self.expect(t, &want, &p);
                    self.opt_literal(e, &p, &want);
                }
            }
        }
        for def in params {
            if def.initial.is_none() && !given.iter().any(|(k, _, _)| *k == def.name) {
                let where_ = if args.is_some() { pa.clone() } else { at.to_owned() };
                self.prob(
                    where_,
                    ProblemCode::MissingArgument,
                    format!("{routine} needs {}", def.name),
                );
            }
        }
        if let Document::Routine(me) = self.this
            && self.runs(routine, &me.id, &mut BTreeSet::new())
        {
            self.prob(
                pr,
                ProblemCode::Cycle,
                format!("{routine} runs {} again, which would never end", me.id),
            );
        }
    }

    /// A routine by id: the one being checked, or a stored one.
    fn routine_doc(&self, id: &str) -> Option<Arc<Document>> {
        if let Document::Routine(me) = self.this
            && me.id == id
        {
            return Some(Arc::new(self.this.clone()));
        }
        (self.docs)(DocKind::Routine, id)
    }

    /// Whether routine `from` runs `target`, directly or through others.
    fn runs(&self, from: &str, target: &str, seen: &mut BTreeSet<String>) -> bool {
        if from == target {
            return true;
        }
        if !seen.insert(from.to_owned()) {
            return false;
        }
        let Some(doc) = self.routine_doc(from) else {
            return false;
        };
        let mut next: Vec<String> = Vec::new();
        walk_steps(doc.steps(), &mut |s| {
            if let Do::RunRoutine { routine, .. } = &s.what {
                next.push(routine.clone());
            }
        });
        next.iter().any(|n| self.runs(n, target, seen))
    }

    // --- expressions

    fn root(&mut self, e: &Expr, at: &str, scope: Scope) -> Ty {
        let (nodes, depth) = size(e);
        if nodes > MAX_NODES {
            self.prob(
                at,
                ProblemCode::Limit,
                format!("the expression has {nodes} parts, at most {MAX_NODES}"),
            );
        }
        if depth > MAX_DEPTH {
            self.prob(
                at,
                ProblemCode::Limit,
                format!("the expression is {depth} deep, at most {MAX_DEPTH}"),
            );
        }
        self.expr(e, at, scope)
    }

    fn expect(&mut self, got: &Ty, want: &Ty, at: &str) {
        let ok = match (got, want) {
            (Ty::Any, _) | (_, Ty::Any) => true,
            (Ty::Num(a), Ty::Num(b)) => {
                if a != b {
                    let msg = format!("this is {}, here {} is needed", got.describe(), want.describe());
                    self.prob(at, ProblemCode::WrongUnit, msg);
                }
                true
            }
            (Ty::List(a), Ty::List(b)) => {
                let (a, b) = (a.as_ref().clone(), b.as_ref().clone());
                self.expect(&a, &b, at);
                true
            }
            (a, b) => a.same_kind(b),
        };
        if !ok {
            let msg = format!("this is {}, here {} is needed", got.describe(), want.describe());
            self.prob(at, ProblemCode::WrongType, msg);
        }
    }

    fn unify(&mut self, a: &Ty, b: &Ty, at: &str) -> Ty {
        match (a, b) {
            (Ty::Any, x) | (x, Ty::Any) => x.clone(),
            (Ty::Num(x), Ty::Num(y)) => {
                if x == y {
                    a.clone()
                } else {
                    let msg = format!("{} and {} do not measure the same", a.describe(), b.describe());
                    self.prob(at, ProblemCode::WrongUnit, msg);
                    Ty::Any
                }
            }
            (Ty::Opt(x), Ty::Opt(y)) => Ty::Opt(x.clone().or_else(|| y.clone())),
            (Ty::List(x), Ty::List(y)) => {
                let (x, y) = (x.as_ref().clone(), y.as_ref().clone());
                Ty::List(Box::new(self.unify(&x, &y, at)))
            }
            (x, y) if x.same_kind(y) => x.clone(),
            _ => {
                let msg = format!("{} cannot be combined with {}", a.describe(), b.describe());
                self.prob(at, ProblemCode::WrongType, msg);
                Ty::Any
            }
        }
    }

    fn orderable(&mut self, t: &Ty, at: &str) {
        if !matches!(
            t,
            Ty::Any | Ty::Num(_) | Ty::Duration | Ty::Instant | Ty::TimeOfDay
        ) {
            let msg = format!("{} cannot be compared by size", t.describe());
            self.prob(at, ProblemCode::WrongType, msg);
        }
    }

    /// An option written in the document must be one the value can have.
    fn opt_literal(&mut self, e: &Expr, at: &str, against: &Ty) {
        match (e, against) {
            (Expr::Opt { option }, Ty::Opt(Some(list))) if !list.contains(option) => {
                self.prob(
                    ptr(at, "option"),
                    ProblemCode::OutOfRange,
                    format!("{option} is not one of {}", list.join(", ")),
                );
            }
            (Expr::List { list }, Ty::Opt(Some(_))) => {
                for (i, item) in list.iter().enumerate() {
                    self.opt_literal(item, &idx(&ptr(at, "list"), i), against);
                }
            }
            _ => {}
        }
    }

    fn arity(&mut self, n: usize, min: usize, max: usize, at: &str, what: &str) -> bool {
        if n < min || n > max {
            let want = if min == max {
                format!("{min}")
            } else {
                format!("{min} to {max}")
            };
            self.prob(
                ptr(at, "args"),
                ProblemCode::Shape,
                format!("{what} takes {want} arguments, not {n}"),
            );
            return false;
        }
        true
    }

    fn expr(&mut self, e: &Expr, at: &str, scope: Scope) -> Ty {
        match e {
            Expr::Bool { .. } => Ty::Bool,
            Expr::Number { number, unit } => {
                if !number.is_finite() {
                    self.prob(ptr(at, "number"), ProblemCode::Shape, "must be a finite number");
                }
                match unit {
                    None => Ty::Num(None),
                    Some(u) => match quantity(u) {
                        Some(_) => Ty::Num(measure(u)),
                        None => {
                            self.prob(
                                ptr(at, "unit"),
                                ProblemCode::WrongUnit,
                                format!("there is no unit {u}"),
                            );
                            Ty::Any
                        }
                    },
                }
            }
            Expr::Text { .. } => Ty::Text,
            Expr::Opt { .. } => Ty::Opt(None),
            Expr::Duration { .. } => Ty::Duration,
            Expr::TimeOfDay { .. } => Ty::TimeOfDay,
            Expr::Color { .. } => Ty::Color,
            Expr::Person { person } => {
                self.person(person, &ptr(at, "person"));
                Ty::Person
            }
            Expr::Place { place } => {
                self.presence_place(place, &ptr(at, "place"));
                Ty::Place
            }
            Expr::List { list } => {
                let mut t = Ty::Any;
                for (i, x) in list.iter().enumerate() {
                    let p = idx(&ptr(at, "list"), i);
                    let tx = self.expr(x, &p, scope);
                    t = self.unify(&t, &tx, &p);
                }
                Ty::List(Box::new(t))
            }
            Expr::Value { value } => self.value_ref(value, &ptr(at, "value")),
            Expr::About { about, of } => {
                self.value_ref(of, &ptr(at, "of"));
                match about {
                    About::UnchangedFor => Ty::Duration,
                    About::Quality => Ty::Opt(Some(
                        ["fresh", "stale", "unknown", "unavailable"]
                            .iter()
                            .map(|s| (*s).to_owned())
                            .collect(),
                    )),
                    About::ObservedAt => Ty::Instant,
                }
            }
            Expr::History { of, over, .. } => {
                let t = self.value_ref(of, &ptr(at, "of"));
                if parse_duration(over).is_none_or(|ms| ms <= 0) {
                    self.prob(
                        ptr(at, "over"),
                        ProblemCode::Shape,
                        "over must be longer than nothing",
                    );
                }
                match t {
                    Ty::Num(_) | Ty::Any => t,
                    other => {
                        let msg = format!("history needs a number; this is {}", other.describe());
                        self.prob(ptr(at, "of"), ProblemCode::WrongType, msg);
                        Ty::Any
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
                let names = matches!(e, Expr::Names { .. });
                self.target(
                    count,
                    &ptr(at, if names { "names" } else { "count" }),
                    Some(capability),
                    scope,
                    ProblemCode::UnknownId,
                );
                let cap = self.capability(capability, &ptr(at, "capability"));
                self.not_live(capability, value, at);
                let vdef = cap.and_then(|c| c.value(value));
                if cap.is_some() && vdef.is_none() {
                    self.prob(
                        ptr(at, "value"),
                        ProblemCode::UnknownId,
                        format!("{capability} has no value {value}"),
                    );
                }
                let vty = vdef.map_or(Ty::Any, |v| ty_of(v.kind, v.unit.as_deref(), &v.options, None));
                match equals {
                    Some(eq) => {
                        let p = ptr(at, "equals");
                        let t = self.expr(eq, &p, scope);
                        self.expect(&t, &vty, &p);
                        self.opt_literal(eq, &p, &vty);
                    }
                    None => {
                        if !matches!(vty, Ty::Bool | Ty::Any) {
                            self.prob(
                                at,
                                ProblemCode::MissingArgument,
                                format!("say what the value must equal: it is {}", vty.describe()),
                            );
                        }
                    }
                }
                if names {
                    Ty::List(Box::new(Ty::Text))
                } else {
                    Ty::Num(None)
                }
            }
            Expr::Var { var } => {
                let p = ptr(at, "var");
                if !scope.vars() {
                    let msg = match scope {
                        Scope::Trigger => "a trigger cannot read variables: there is no run yet",
                        _ => "a scene has no variables",
                    };
                    self.prob(p, ProblemCode::UnknownId, msg);
                    return Ty::Any;
                }
                match self.vars.get(var) {
                    Some(t) => t.clone(),
                    None => {
                        self.prob(p, ProblemCode::UnknownId, format!("there is no variable {var}"));
                        Ty::Any
                    }
                }
            }
            Expr::Trigger { trigger } => self.fact(*trigger, &ptr(at, "trigger"), scope),
            Expr::Calendars { calendars } => self.calendars_node(calendars, at),
            Expr::Op { op, args } => self.op(*op, args, at, scope),
            Expr::Fn { func, args } => self.func(*func, args.as_deref().unwrap_or(&[]), at, scope),
            Expr::Blank { blank } => {
                let Some(def) = self.blank_use(
                    blank,
                    at,
                    &[
                        BlankType::Number,
                        BlankType::Duration,
                        BlankType::TimeOfDay,
                        BlankType::Person,
                        BlankType::Option,
                    ],
                ) else {
                    return Ty::Any;
                };
                match def.ty {
                    BlankType::Number => Ty::Num(def.unit.as_deref().and_then(measure)),
                    BlankType::Duration => Ty::Duration,
                    BlankType::TimeOfDay => Ty::TimeOfDay,
                    BlankType::Person => Ty::Person,
                    BlankType::Option => Ty::Opt(None),
                    _ => Ty::Any,
                }
            }
        }
    }

    fn fact(&mut self, f: Fact, at: &str, scope: Scope) -> Ty {
        if !scope.facts() {
            let msg = match scope {
                Scope::Trigger => "a trigger cannot use the facts of the trigger that started a run",
                Scope::Routine => "a routine has no trigger: pass what it needs as a parameter",
                _ => "a scene has no trigger",
            };
            self.prob(at, ProblemCode::UnknownId, msg);
            return Ty::Any;
        }
        let none = |ck: &mut Self, what: &str| {
            ck.prob(
                at,
                ProblemCode::UnknownId,
                format!("no trigger of this rule {what}"),
            );
        };
        if f.of_calendar() {
            return self.calendar_fact(f, at);
        }
        match f {
            Fact::Id => Ty::Text,
            Fact::At => Ty::Instant,
            Fact::Value | Fact::PreviousValue => {
                let tys: Vec<Ty> = self.triggers.iter().filter_map(|t| t.value_ty.clone()).collect();
                match tys.first() {
                    None => {
                        none(self, "is a value that changes");
                        Ty::Any
                    }
                    Some(first) if tys.iter().all(|t| t == first) => first.clone(),
                    Some(_) => Ty::Any,
                }
            }
            Fact::Event => {
                if !self.triggers.iter().any(|t| t.event) {
                    none(self, "is an event");
                }
                Ty::Text
            }
            Fact::Person => {
                if !self.triggers.iter().any(|t| t.person) {
                    none(self, "is about a person");
                }
                Ty::Person
            }
            Fact::Device => {
                if !self.triggers.iter().any(|t| t.device) {
                    none(self, "is a device");
                }
                Ty::Text
            }
            Fact::Item => {
                if !self.triggers.iter().any(|t| t.item) {
                    none(self, "is an event that carries a text");
                }
                Ty::Text
            }
            Fact::Text | Fact::Conversation => {
                if !self.triggers.iter().any(|t| t.message.is_some()) {
                    none(self, "is a message");
                }
                Ty::Text
            }
            _ => Ty::Any,
        }
    }

    fn op(&mut self, op: Op, args: &[Expr], at: &str, scope: Scope) -> Ty {
        let pa = ptr(at, "args");
        let tys: Vec<Ty> = args
            .iter()
            .enumerate()
            .map(|(i, a)| match (op, i, a) {
                // A text made of words and values (the editor's value pills):
                // join shows each item as text, so its own list may mix them.
                (Op::Join, 0, Expr::List { list }) => {
                    let pl = ptr(&idx(&pa, 0), "list");
                    for (j, x) in list.iter().enumerate() {
                        self.expr(x, &idx(&pl, j), scope);
                    }
                    Ty::List(Box::new(Ty::Any))
                }
                _ => self.expr(a, &idx(&pa, i), scope),
            })
            .collect();
        let n = tys.len();
        let name = format!("{op:?}").to_lowercase();
        let all_bool = |ck: &mut Self| {
            for (i, t) in tys.iter().enumerate() {
                ck.expect(t, &Ty::Bool, &idx(&pa, i));
            }
        };
        match op {
            Op::Eq | Op::Ne => {
                if self.arity(n, 2, 2, at, &name) {
                    self.unify(&tys[0], &tys[1], at);
                    self.opt_literal(&args[0], &idx(&pa, 0), &tys[1]);
                    self.opt_literal(&args[1], &idx(&pa, 1), &tys[0]);
                    self.trigger_id_literal(args, &pa);
                }
                Ty::Bool
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                if self.arity(n, 2, 2, at, &name) {
                    let t = self.unify(&tys[0], &tys[1], at);
                    self.orderable(&t, at);
                }
                Ty::Bool
            }
            Op::Between => {
                if self.arity(n, 3, 3, at, &name) {
                    let t = self.unify(&tys[0], &tys[1], at);
                    let t = self.unify(&t, &tys[2], at);
                    self.orderable(&t, at);
                }
                Ty::Bool
            }
            Op::In => {
                if self.arity(n, 2, 2, at, &name) {
                    match &tys[1] {
                        Ty::List(item) => {
                            let item = item.as_ref().clone();
                            self.unify(&tys[0], &item, at);
                            self.opt_literal(&args[1], &idx(&pa, 1), &tys[0]);
                        }
                        Ty::Any => {}
                        other => {
                            let msg = format!("in needs a list; this is {}", other.describe());
                            self.prob(idx(&pa, 1), ProblemCode::WrongType, msg);
                        }
                    }
                }
                Ty::Bool
            }
            Op::Contains => {
                if self.arity(n, 2, 2, at, &name) {
                    match &tys[0] {
                        Ty::Text => self.expect(&tys[1], &Ty::Text, &idx(&pa, 1)),
                        Ty::List(item) => {
                            let item = item.as_ref().clone();
                            self.unify(&tys[1], &item, at);
                        }
                        Ty::Any => {}
                        other => {
                            let msg =
                                format!("contains needs a text or a list; this is {}", other.describe());
                            self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                        }
                    }
                }
                Ty::Bool
            }
            Op::StartsWith | Op::EndsWith => {
                if self.arity(n, 2, 2, at, &name) {
                    self.expect(&tys[0], &Ty::Text, &idx(&pa, 0));
                    self.expect(&tys[1], &Ty::Text, &idx(&pa, 1));
                }
                Ty::Bool
            }
            Op::Lower | Op::Upper => {
                if self.arity(n, 1, 1, at, &name) {
                    self.expect(&tys[0], &Ty::Text, &idx(&pa, 0));
                }
                Ty::Text
            }
            Op::Length => {
                if self.arity(n, 1, 1, at, &name) && !matches!(tys[0], Ty::Text | Ty::List(_) | Ty::Any) {
                    let msg = format!("length needs a text or a list; this is {}", tys[0].describe());
                    self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                }
                Ty::Num(None)
            }
            Op::Join => {
                if self.arity(n, 1, 2, at, &name) {
                    if !matches!(tys[0], Ty::List(_) | Ty::Any) {
                        let msg = format!("join needs a list; this is {}", tys[0].describe());
                        self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                    }
                    if n == 2 {
                        self.expect(&tys[1], &Ty::Text, &idx(&pa, 1));
                    }
                }
                Ty::Text
            }
            Op::And | Op::Or => {
                self.arity(n, 2, 10, at, &name);
                all_bool(self);
                Ty::Bool
            }
            Op::Not => {
                self.arity(n, 1, 1, at, &name);
                all_bool(self);
                Ty::Bool
            }
            Op::Add => {
                if !self.arity(n, 2, 10, at, &name) {
                    return Ty::Any;
                }
                let mut acc = tys[0].clone();
                for t in &tys[1..] {
                    acc = self.add_ty(&acc, t, at, false);
                }
                acc
            }
            Op::Sub => {
                if !self.arity(n, 2, 2, at, &name) {
                    return Ty::Any;
                }
                self.add_ty(&tys[0], &tys[1], at, true)
            }
            Op::Mul | Op::Div => {
                if !self.arity(n, 2, 2, at, &name) {
                    return Ty::Any;
                }
                if !matches!(tys[0], Ty::Num(_) | Ty::Duration | Ty::Any) {
                    let msg = format!(
                        "{name} needs a number or a duration; this is {}",
                        tys[0].describe()
                    );
                    self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                }
                self.expect(&tys[1], &Ty::Num(None), &idx(&pa, 1));
                tys[0].clone()
            }
            Op::Min | Op::Max | Op::Clamp => {
                let ok = if op == Op::Clamp {
                    self.arity(n, 3, 3, at, &name)
                } else {
                    self.arity(n, 2, 10, at, &name)
                };
                if !ok {
                    return Ty::Any;
                }
                let mut t = tys[0].clone();
                for x in &tys[1..] {
                    t = self.unify(&t, x, at);
                }
                self.orderable(&t, at);
                t
            }
            Op::Abs => {
                if !self.arity(n, 1, 1, at, &name) {
                    return Ty::Any;
                }
                if !matches!(tys[0], Ty::Num(_) | Ty::Duration | Ty::Any) {
                    let msg = format!("abs needs a number or a duration; this is {}", tys[0].describe());
                    self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                }
                tys[0].clone()
            }
            Op::Round => {
                if !self.arity(n, 1, 2, at, &name) {
                    return Ty::Any;
                }
                if !matches!(tys[0], Ty::Num(_) | Ty::Any) {
                    let msg = format!("round needs a number; this is {}", tys[0].describe());
                    self.prob(idx(&pa, 0), ProblemCode::WrongType, msg);
                }
                if let Some(t) = tys.get(1) {
                    self.expect(t, &Ty::Num(None), &idx(&pa, 1));
                }
                tys[0].clone()
            }
        }
    }

    fn add_ty(&mut self, a: &Ty, b: &Ty, at: &str, minus: bool) -> Ty {
        match (a, b) {
            (Ty::Any, Ty::Any) => Ty::Any,
            (Ty::Any, x) | (x, Ty::Any) => {
                if minus && *x == Ty::Instant {
                    Ty::Any
                } else {
                    x.clone()
                }
            }
            (Ty::Num(x), Ty::Num(y)) => {
                if x != y {
                    let msg = format!("{} and {} do not measure the same", a.describe(), b.describe());
                    self.prob(at, ProblemCode::WrongUnit, msg);
                }
                a.clone()
            }
            (Ty::Duration, Ty::Duration) => Ty::Duration,
            (Ty::Instant, Ty::Duration) => Ty::Instant,
            (Ty::Duration, Ty::Instant) if !minus => Ty::Instant,
            (Ty::Instant, Ty::Instant) if minus => Ty::Duration,
            _ => {
                let what = if minus { "taken from" } else { "added to" };
                let msg = format!("{} cannot be {what} {}", b.describe(), a.describe());
                self.prob(at, ProblemCode::WrongType, msg);
                Ty::Any
            }
        }
    }

    /// `trigger.id == "press"`: the text must be one of the rule's trigger ids.
    fn trigger_id_literal(&mut self, args: &[Expr], pa: &str) {
        for (i, j) in [(0usize, 1usize), (1, 0)] {
            if let (Some(Expr::Trigger { trigger: Fact::Id }), Some(Expr::Text { text })) =
                (args.get(i), args.get(j))
                && !self.triggers.is_empty()
                && !self.triggers.iter().any(|t| t.id == *text)
            {
                self.prob(
                    ptr(&idx(pa, j), "text"),
                    ProblemCode::UnknownId,
                    format!("no trigger of this rule has the id {text}"),
                );
            }
        }
    }

    fn func(&mut self, func: Func, args: &[Expr], at: &str, scope: Scope) -> Ty {
        let pa = ptr(at, "args");
        let tys: Vec<Ty> = args
            .iter()
            .enumerate()
            .map(|(i, a)| self.expr(a, &idx(&pa, i), scope))
            .collect();
        if func.of_calendar() {
            return self.calendar_func(func, args, &tys, at);
        }
        let n = tys.len();
        let name = format!("{func:?}");
        let want = |ck: &mut Self, list: &[Ty]| -> bool {
            if !ck.arity(n, list.len(), list.len(), at, &name) {
                return false;
            }
            for (i, w) in list.iter().enumerate() {
                ck.expect(&tys[i], w, &idx(&pa, i));
            }
            true
        };
        match func {
            Func::Now => {
                want(self, &[]);
                Ty::Instant
            }
            Func::TodayAt => {
                want(self, &[Ty::TimeOfDay]);
                Ty::Instant
            }
            Func::IsWeekday
            | Func::AnyoneHome
            | Func::EveryoneAway
            | Func::EveryoneHome
            | Func::EveryoneAsleep
            | Func::VisitorsHome
            | Func::OnHoliday
            | Func::QuietHours => {
                want(self, &[]);
                Ty::Bool
            }
            Func::PeopleHome => {
                want(self, &[]);
                Ty::Num(None)
            }
            Func::HomeMode => {
                want(self, &[]);
                home_mode_ty()
            }
            Func::SunIsUp => {
                want(self, &[]);
                if !self.portable && !self.has_location {
                    self.prob(
                        at,
                        ProblemCode::UnknownId,
                        "the home's location is not set, so whether the sun is up is not known: set it in the settings",
                    );
                }
                Ty::Bool
            }
            Func::PersonHome | Func::PersonAsleep => {
                want(self, &[Ty::Person]);
                Ty::Bool
            }
            Func::PersonAt => {
                want(self, &[Ty::Person, Ty::Place]);
                Ty::Bool
            }
            Func::InTimeRange => {
                want(self, &[Ty::TimeOfDay, Ty::TimeOfDay]);
                Ty::Bool
            }
            Func::ListItems => {
                if self.arity(n, 1, 1, at, &name) && !matches!(tys[0], Ty::Text | Ty::Any) {
                    self.expect(&tys[0], &Ty::List(Box::new(Ty::Text)), &idx(&pa, 0));
                }
                Ty::Text
            }
            Func::Random => {
                if !self.arity(n, 2, 2, at, &name) {
                    return Ty::Any;
                }
                let t = self.unify(&tys[0], &tys[1], at);
                match t {
                    Ty::Num(_) | Ty::Duration | Ty::Any => t,
                    other => {
                        let msg = format!(
                            "random needs numbers or durations; these are {}",
                            other.describe()
                        );
                        self.prob(at, ProblemCode::WrongType, msg);
                        Ty::Any
                    }
                }
            }
            _ => Ty::Any,
        }
    }
}
