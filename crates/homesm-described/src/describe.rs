//! The `describe` conversation: a person's own descriptions, written in the
//! UI's description editor or answered step by step.
//!
//! 1. A choice of every description (the person's own, those the
//!    marketplace installed, the built-in ones,
//!    own files that were not loaded) and "A new description".
//! 2. A form with the whole document as text. The answer is checked as a
//!    file is (every problem listed); or the file is removed.
//! 3. A choice: try it on a device, save it, change it.
//! 4. Trying: the description's settings, then a report: the requests and
//!    answers as text, and a table of every value read once (as parsed,
//!    beside what the device sent, where it came from and the time it took)
//!    and a choice: read again, send one of its commands (with a form of its
//!    arguments), change the settings or the description, save it.
//! 5. Saving writes `descriptions/<id>.device.yaml` (or the file it came
//!    from) and runs the devices that use it with the new version at once;
//!    when some of them could not run with it, a choice says why first.
//!    Removing deletes the file: its devices fall back to the built-in
//!    description with the same id, or wait for one.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use homesm_base::catalogue::ValueType;
use homesm_base::{Color, Data};
use homesm_modkit::Reply;
use homesm_protocol::{Availability, Cell, Choice, Column, SetupStep, Step, Table};
use serde_json::{Map, Value, json};

use crate::desc::{self, Model, Protocol, SettingFormat, SettingType};
use crate::device::{Instance, Settings};
use crate::setup::{self, Stage as Outer};
use crate::store::Configured;
use crate::tester::{self, Report};
use crate::{Internal, Module, convert, guard, http, limits, modbus, mqtt};

/// The document being written, and the person's own file it was opened
/// from, if any.
#[derive(Debug, Clone)]
pub struct Draft {
    pub text: String,
    pub file: Option<String>,
    /// The marketplace is installing it (the answer to the document's form
    /// carried `marketplace: true`): it is held to the marketplace's rules
    /// ([`crate::guard`]) and kept with that mark. A description a person
    /// saves from the editor is their own and loses the mark.
    pub marketplace: bool,
    /// What the draft's match found on the network when it was last tried,
    /// for the try's report.
    pub found: Option<String>,
}

#[derive(Debug)]
pub enum Stage {
    List,
    Document(Draft),
    Checked(Draft, Arc<Model>),
    /// "Try on a device": the network asked for what the draft's match
    /// finds; what was heard follows as `setup.updated`.
    Searching(Draft, Arc<Model>),
    /// What the draft's match found, and "Enter an address".
    Found(Draft, Arc<Model>, Vec<crate::find::Found>),
    Settings(Draft, Arc<Model>, Settings),
    /// The last report is shown again on the way back.
    Report(Draft, Arc<Model>, Settings, Shown),
    Args(Draft, Arc<Model>, Settings, usize),
    ConfirmSave(Draft, Arc<Model>),
    ConfirmRemove(Draft),
}

/// A report as it was shown: its title, text and table.
#[derive(Debug)]
pub struct Shown {
    title: String,
    text: String,
    table: Option<Table>,
}

/// A finished try, back from its task.
pub struct Tested {
    pub flow: String,
    pub draft: Draft,
    pub model: Arc<Model>,
    pub settings: Settings,
    pub report: Report,
    pub reply: Reply<SetupStep>,
}

/// Where a new description starts: an HTTP plug with one value, which the
/// person changes.
const NEW: &str = r#"format: 1
id: maker.model
maker: Maker
model: Model
protocol: http
kind: plug
settings:
  host: {type: string, format: hostname, title: Address}
connection:
  http: {base: "http://{host}"}
polls:
  - id: state
    every: PT30S
    http: {method: GET, path: /status}
parts:
  - id: main
    capabilities:
      - capability: onoff
        values:
          "on": {http: {poll: state, pointer: /on}}
"#;

type Next = (Option<Outer>, Step);

fn wrap(s: Stage) -> Option<Outer> {
    Some(Outer::Describe(Box::new(s)))
}

fn fail(back: Stage, title: &str, text: String) -> Next {
    crate::fail(Outer::Describe(Box::new(back)), title, text)
}

fn bullets(problems: &[String]) -> String {
    let lines: Vec<String> = problems.iter().map(|p| format!("• {p}")).collect();
    lines.join("\n")
}

/// "1 device", "2 devices".
fn devices(n: usize) -> String {
    if n == 1 {
        "1 device".into()
    } else {
        format!("{n} devices")
    }
}

fn own_file(m: &Model) -> Option<&str> {
    m.source.strip_prefix("descriptions/")
}

fn valid_file(name: &str) -> bool {
    name.ends_with(".device.yaml")
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && name.len() <= 200
}

fn choice(id: &str, title: &str, text: Option<String>) -> Choice {
    Choice::new(id, title).text(text)
}

// ---------------------------------------------------------------- steps

fn document_step(draft: &Draft, intro: String) -> Step {
    let mut props = Map::new();
    props.insert(
        "document".into(),
        json!({
            "type": "string",
            "title": "Description",
            "description": "The whole description, in the device description format (YAML).",
            "maxLength": limits::DESCRIPTION_BYTES,
            "default": draft.text,
        }),
    );
    if let Some(f) = &draft.file {
        props.insert(
            "remove".into(),
            json!({
                "type": "boolean",
                "title": "Remove this description",
                "description": format!("Deletes {f} instead of checking the text."),
                "default": false,
            }),
        );
    }
    let form = json!({"type": "object", "required": ["document"], "properties": props});
    Step::form("The description", Some(intro), form)
}

/// "Try on a device" while the network is asked for what the draft finds.
fn try_searching_step() -> Step {
    Step::waiting(
        "Looking on your network",
        Some(format!(
            "HomeSM asks your network for {} seconds for the devices the draft's match finds.",
            convert::num(limits::SEARCH_WAIT.as_secs_f64())
        )),
    )
}

/// What the draft's match found, to try it on, and "Enter an address".
fn try_found_step(found: &[crate::find::Found]) -> Step {
    let mut choices: Vec<Choice> = found
        .iter()
        .map(|f| choice(&f.id, &f.model.label(), Some(format!("{} · {}", f.ip, f.name))))
        .collect();
    choices.push(choice(
        "address",
        "Enter an address",
        Some("Try it on a device the match did not find".into()),
    ));
    let title = if found.is_empty() {
        "Nothing found on your network"
    } else {
        "Found on your network"
    };
    Step::choice(title, Some(found_summary(found)), choices)
}

/// What a try's search found, in one sentence, for its step and its report.
fn found_summary(found: &[crate::find::Found]) -> String {
    const SHOWN: usize = 5;
    if found.is_empty() {
        return format!(
            "The draft's match found nothing on your network within {} seconds.",
            convert::num(limits::SEARCH_WAIT.as_secs_f64())
        );
    }
    let mut each: Vec<String> = found
        .iter()
        .take(SHOWN)
        .map(|f| format!("{} ({})", f.ip, f.name))
        .collect();
    if found.len() > SHOWN {
        each.push(format!("{} more", found.len() - SHOWN));
    }
    format!("The draft's match found on your network: {}.", each.join(", "))
}

fn settings_step(model: &Model, entered: &Settings) -> Step {
    let mut step = setup::form_step(model, entered);
    step.title = "Try it on a device".into();
    step.text = Some(format!(
        "Enter the device's settings, as when it is added. Every value is read once and shown; \
         nothing is added. {}",
        step.text.unwrap_or_default()
    ));
    step
}

fn report_step(model: &Model, shown: &Shown) -> Step {
    let mut choices = vec![choice(
        "read",
        "Read again",
        Some("Read every value once more.".into()),
    )];
    for c in &model.commands {
        let mut what = c.def.title.clone();
        if !c.def.args.is_empty() {
            what.push_str(", with its arguments");
        }
        choices.push(choice(
            &format!("cmd:{}/{}/{}", c.part, c.capability, c.command),
            &format!("Send {}", tester::command_name(c)),
            Some(what),
        ));
    }
    choices.push(choice("settings", "Change the settings", None));
    choices.push(choice("edit", "Change the description", None));
    choices.push(choice("save", "Save it", None));
    let step = Step::choice(&shown.title, Some(shown.text.clone()), choices);
    match &shown.table {
        Some(t) => step.with_table(t.clone()),
        None => step,
    }
}

fn args_step(model: &Model, idx: usize) -> Step {
    let Some(c) = model.commands.get(idx) else {
        return Step::error("There is no such command", None);
    };
    let mut props = Map::new();
    let mut required = Vec::new();
    for a in &c.def.args {
        let limit = model.limits(&c.part, &c.capability, &a.id);
        let mut p = Map::new();
        let (ty, hint) = match a.kind {
            ValueType::Boolean => ("boolean", None),
            ValueType::Integer => ("integer", None),
            ValueType::Number => ("number", None),
            ValueType::Instant => ("integer", Some("Milliseconds since 1970.")),
            ValueType::Duration => ("string", Some("A duration such as PT2S.")),
            ValueType::TimeOfDay => ("string", Some("A time of day such as 07:30.")),
            ValueType::Color => ("string", Some("A colour such as #ff8800.")),
            ValueType::Enum | ValueType::Text => ("string", None),
        };
        p.insert("type".into(), ty.into());
        let unit = a
            .unit
            .as_deref()
            .and_then(|u| homesm_base::catalogue::Catalogue::get().units.unit(u))
            .map(|u| format!(" ({})", u.symbol))
            .unwrap_or_default();
        p.insert("title".into(), format!("{}{unit}", a.id).into());
        if let Some(h) = hint {
            p.insert("description".into(), h.into());
        }
        let lo = [a.min, limit.and_then(|l| l.min)]
            .into_iter()
            .flatten()
            .reduce(f64::max);
        let hi = [
            match &a.max {
                Some(homesm_base::catalogue::ArgMax::Number(m)) => Some(*m),
                _ => None,
            },
            limit.and_then(|l| l.max),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min);
        if matches!(a.kind, ValueType::Integer | ValueType::Number) {
            if let Some(lo) = lo {
                p.insert("minimum".into(), convert::num(lo));
            }
            if let Some(hi) = hi {
                p.insert("maximum".into(), convert::num(hi));
            }
        }
        let options = if a.options.is_empty() {
            limit.and_then(|l| l.options.clone()).unwrap_or_default()
        } else {
            a.options.clone()
        };
        if a.kind == ValueType::Enum && !options.is_empty() {
            p.insert("enum".into(), options.into());
        }
        if a.kind == ValueType::Text {
            p.insert("maxLength".into(), convert::MAX_TEXT.into());
        }
        if a.required {
            required.push(Value::from(a.id.clone()));
        }
        props.insert(a.id.clone(), Value::Object(p));
    }
    Step::form(
        format!("Send {}", tester::command_name(c)),
        Some(format!("{}: enter its arguments.", c.def.title)),
        json!({"type": "object", "required": required, "properties": props}),
    )
}

/// A command's arguments from a form's answer, checked as a command is.
fn args_from(
    model: &Model,
    idx: usize,
    input: &Map<String, Value>,
) -> Result<BTreeMap<String, Data>, Vec<String>> {
    let Some(c) = model.commands.get(idx) else {
        return Err(vec!["There is no such command".into()]);
    };
    let mut out = BTreeMap::new();
    let mut problems = Vec::new();
    for a in &c.def.args {
        let given = input
            .get(&a.id)
            .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()));
        let Some(v) = given else {
            if a.required {
                problems.push(format!("{} is needed", a.id));
            }
            continue;
        };
        let number = |v: &Value| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        let data = match a.kind {
            ValueType::Boolean => v.as_bool().map(Data::Bool),
            ValueType::Integer | ValueType::Number | ValueType::Instant => number(v).map(Data::Number),
            ValueType::Enum | ValueType::Text | ValueType::Duration | ValueType::TimeOfDay => {
                v.as_str().map(|s| Data::Text(s.trim().to_owned()))
            }
            ValueType::Color => v
                .as_str()
                .and_then(|s| serde_json::from_value::<Color>(json!({"rgb": s.trim()})).ok())
                .map(Data::Color),
        };
        let Some(data) = data else {
            problems.push(format!("{} is not what the command takes", a.id));
            continue;
        };
        if let Err(e) = crate::check_arg(a, &data, model.limits(&c.part, &c.capability, &a.id)) {
            problems.push(e);
            continue;
        }
        out.insert(a.id.clone(), data);
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

// ---------------------------------------------------------------- the module's side

impl Module {
    /// Reads the descriptions again, and starts the devices that waited
    /// for theirs.
    pub(crate) fn reload_library(&mut self) {
        self.lib = desc::Library::load(Some(&self.data.join("descriptions")));
        for c in std::mem::take(&mut self.missing) {
            self.start_configured(c);
        }
        self.health();
    }

    fn users(&self, id: &str) -> usize {
        self.store.devices.iter().filter(|d| d.description == id).count()
    }

    /// The first file, by name, of those that were not loaded whose `id` is
    /// `id`, and whether it is held to the marketplace's rules. Only the id
    /// is read from it, so a file refused for anything else still names
    /// itself; one larger than a description may be is not read.
    fn unloaded_with_id(&self, id: &str) -> Option<(String, bool)> {
        #[derive(serde::Deserialize)]
        struct Head {
            id: String,
        }
        let dir = self.data.join("descriptions");
        let file = self.lib.broken.iter().map(|(file, _)| file).find(|file| {
            let path = dir.join(file.as_str());
            let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= limits::DESCRIPTION_BYTES);
            small
                && std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_saphyr::from_str::<Head>(&text).ok())
                    .is_some_and(|head| head.id == id)
        })?;
        let marked = guard::marks(&dir).contains(file);
        Some((file.clone(), marked))
    }

    pub(crate) fn describe_start(&mut self) -> SetupStep {
        self.reload_library();
        let id = self.flows.open(Outer::Describe(Box::new(Stage::List)));
        SetupStep::new(id, self.list_step())
    }

    fn list_step(&self) -> Step {
        let mut choices = vec![choice(
            "new",
            "A new description",
            Some("Start from a small one for an HTTP device, and change it.".into()),
        )];
        for m in &self.lib.models {
            let mut text = match &m.desc.title {
                Some(t) => format!("{t}. {}.", m.desc.way()),
                None => format!("{}.", m.desc.way()),
            };
            let own = own_file(m);
            // One the marketplace installed, and nobody changed since, is
            // not the person's own: it is listed apart.
            let kind = match own {
                Some(f) if m.guarded => {
                    text.push_str(&format!(" From the marketplace, in {f}."));
                    "market"
                }
                Some(f) => {
                    text.push_str(&format!(" Your own, in {f}."));
                    "own"
                }
                None => {
                    text.push_str(" Built in.");
                    "built-in"
                }
            };
            let n = self.users(&m.desc.id);
            if n > 0 {
                text.push_str(&format!(" Used by {}.", devices(n)));
            }
            choices.push(choice(&format!("{kind}:{}", m.desc.id), &m.label(), Some(text)));
            // The built-in one that an own description replaces, to start
            // from again.
            if own.is_some() && desc::built_in_text(&m.desc.id).is_some() {
                choices.push(choice(
                    &format!("built-in:{}", m.desc.id),
                    &m.label(),
                    Some("Built in; your own description replaces it.".into()),
                ));
            }
        }
        for (file, why) in &self.lib.broken {
            // Each reason without its own full stop: the line ends with one.
            let shown: Vec<&str> = why.iter().take(3).map(|w| w.trim_end_matches('.')).collect();
            let more = if why.len() > 3 {
                format!(" and {} more", why.len() - 3)
            } else {
                String::new()
            };
            choices.push(choice(
                &format!("file:{file}"),
                file,
                Some(format!("Not loaded: {}{more}.", shown.join("; "))),
            ));
        }
        Step::choice(
            "Describe a device",
            Some(
                "Choose a description to change or to start from. A built-in description stays as it is: \
                 saving a changed one keeps your own copy, which is used instead."
                    .into(),
            ),
            choices,
        )
    }

    fn checked_step(&self, model: &Model) -> Step {
        let d = &model.desc;
        let n = self.users(&d.id);
        let used = if n > 0 {
            format!(" {} use it.", devices(n))
        } else {
            String::new()
        };
        let text = format!(
            "{}, over {}: {} parts, {} values, {} commands, {} events.{used} Try it on the device before it is saved.",
            model.label(),
            d.way(),
            d.parts.len(),
            model.values.len(),
            model.commands.len(),
            model.events.len()
        );
        let save = match self.lib.get(&d.id).and_then(|m| own_file(m)) {
            Some(f) => format!("Replaces your own {f}."),
            None if desc::built_in_text(&d.id).is_some() => {
                "As your own description, used instead of the built-in one.".into()
            }
            None => "As your own description; it is then offered when a device is added.".into(),
        };
        let step = Step::choice(
            "The description is correct",
            Some(text),
            vec![
                choice(
                    "try",
                    "Try it on a device",
                    Some("Read every value once and send its commands, before it is saved.".into()),
                ),
                choice("save", "Save it", Some(save)),
                choice("edit", "Change it", None),
            ],
        );
        // What a description from the marketplace reaches, for the install
        // and update screens: one row a line, `what` a word of
        // [`guard::What`], `name` the setting, host, topic or service type it
        // names, `header` the header's name of a key sent in one, and
        // `detail` what else an mDNS entry asks of an instance.
        // A last row, `devices`, says how many devices use a description
        // with this id now: saving this one runs them with it at once.
        match model.guarded.then(|| guard::reach(d)) {
            Some(Ok(reach)) => {
                let mut table = Table::new(vec![
                    Column::new("what", "What"),
                    Column::new("name", "Name"),
                    Column::new("header", "Header"),
                    Column::new("detail", "Detail"),
                ]);
                for line in reach {
                    table.push([
                        ("what", Cell::text(line.what.as_str())),
                        ("name", Cell::text(line.name)),
                        ("header", Cell::text(line.header.unwrap_or_default())),
                        ("detail", Cell::text(line.detail.unwrap_or_default())),
                    ]);
                }
                if n > 0 {
                    table.push([
                        ("what", Cell::text(guard::DEVICES_ROW)),
                        ("name", Cell::text(n.to_string())),
                    ]);
                }
                if desc::built_in_text(&d.id).is_some() {
                    table.push([
                        ("what", Cell::text(guard::BUILT_IN_ROW)),
                        ("name", Cell::text(d.id.clone())),
                    ]);
                }
                step.with_table(table)
            }
            _ => step,
        }
    }

    /// The step a stage shows, when a conversation goes back to it.
    pub(crate) fn describe_step_for(&self, s: &Stage) -> Step {
        match s {
            Stage::List => self.list_step(),
            Stage::Document(d) => document_step(d, "Change the description, then answer to check it.".into()),
            Stage::Checked(_, m) => self.checked_step(m),
            Stage::Searching(..) => try_searching_step(),
            Stage::Found(_, _, found) => try_found_step(found),
            Stage::Settings(_, m, entered) => settings_step(m, entered),
            Stage::Report(_, m, _, shown) => report_step(m, shown),
            Stage::Args(_, m, _, idx) => args_step(m, *idx),
            Stage::ConfirmSave(d, m) => self.confirm_save_step(d, m),
            Stage::ConfirmRemove(d) => self.confirm_remove_step(d),
        }
    }

    /// A description of the person's own checked for sharing
    /// ([`crate::share::check`]): its stored text as the document's form,
    /// with a table of what the marketplace's check would refuse, a row for
    /// each with its code and place. The conversation stays at its list. Only
    /// the core asks for it (`POST /marketplace/share`); one that is built in
    /// or from the marketplace is not the person's to share.
    fn share_step(&self, id: &str) -> Next {
        let title = "Share a description";
        // Why there is nothing to check, as a code the core reads, the
        // conversation still at its list.
        let refused = |code: &str, text: String| {
            let mut table = Table::new(vec![Column::new("code", "Code")]);
            table.push([("code", Cell::text(code))]);
            (
                wrap(Stage::List),
                setup::error_step(title, text).with_table(table),
            )
        };
        let file = match self.lib.get(id) {
            Some(m) if !m.guarded => own_file(m).map(str::to_owned),
            Some(_) => {
                return refused(
                    "not_yours",
                    "That description is built in or from the marketplace.".into(),
                );
            }
            // A file of the person's own that was not loaded still gets the
            // verdict, the one the editor and the module's check give it.
            None => match self.unloaded_with_id(id) {
                Some((file, false)) => Some(file),
                Some((_, true)) => {
                    return refused("not_yours", "That description is from the marketplace.".into());
                }
                None => return refused("not_found", "That description is not in the list.".into()),
            },
        };
        let Some(file) = file else {
            return refused("not_yours", "That description is built in.".into());
        };
        let text = match std::fs::read_to_string(self.data.join("descriptions").join(&file)) {
            Ok(text) => text,
            Err(e) => return refused("unreadable", format!("{file} could not be read: {e}.")),
        };
        let mut table = Table::new(vec![
            Column::new("code", "Code"),
            Column::new("line", "Line"),
            Column::new("column", "Column"),
            Column::new("length", "Length"),
            Column::new("at", "At"),
            Column::new("sentence", "Sentence"),
        ]);
        for place in crate::share::check(&text)
            .into_iter()
            .take(homesm_lists::share::FOUND_MAX)
        {
            table.push([
                ("code", Cell::text(place.code)),
                ("line", Cell::text(place.line.to_string())),
                ("column", Cell::text(place.column.to_string())),
                ("length", Cell::text(place.length.to_string())),
                ("at", Cell::text(place.at.unwrap_or_default())),
                ("sentence", Cell::text(place.sentence.unwrap_or_default())),
            ]);
        }
        let draft = Draft {
            text,
            file: Some(file.clone()),
            marketplace: false,
            found: None,
        };
        let step = document_step(
            &draft,
            format!("Your own description, in {file}, as it is shared."),
        )
        .with_table(table);
        (wrap(Stage::List), step)
    }

    /// Opens a description for the document form.
    fn open(&self, id: &str) -> Result<(Draft, String), String> {
        if let Some(file) = id.strip_prefix("file:") {
            let (_, why) = self
                .lib
                .broken
                .iter()
                .find(|(f, _)| f == file)
                .ok_or("That file is not in the list.")?;
            let text = std::fs::read_to_string(self.data.join("descriptions").join(file))
                .map_err(|e| format!("{file} could not be read: {e}."))?;
            let intro = format!(
                "{file} was not loaded:\n{}\nCorrect it, then answer to check it again.",
                bullets(why)
            );
            let draft = Draft {
                text,
                file: Some(file.to_owned()),
                marketplace: false,
                found: None,
            };
            return Ok((draft, intro));
        }
        if id == "new" {
            let draft = Draft {
                text: NEW.into(),
                file: None,
                marketplace: false,
                found: None,
            };
            return Ok((
                draft,
                "A new description. Change it, then answer to check it.".into(),
            ));
        }
        if let Some(id) = id.strip_prefix("built-in:") {
            let text = desc::built_in_text(id).ok_or("That description is not in the list.")?;
            let draft = Draft {
                text: text.to_owned(),
                file: None,
                marketplace: false,
                found: None,
            };
            let intro = "A built-in description. Change it, then answer to check it; saving it keeps your own copy, \
                         which is used instead.";
            return Ok((draft, intro.into()));
        }
        let id = id
            .strip_prefix("own:")
            .or_else(|| id.strip_prefix("market:"))
            .unwrap_or(id);
        let m = self.lib.get(id).ok_or("That description is not in the list.")?;
        match own_file(m) {
            Some(f) => {
                let text = std::fs::read_to_string(self.data.join("descriptions").join(f))
                    .map_err(|e| format!("{f} could not be read: {e}."))?;
                let draft = Draft {
                    text,
                    file: Some(f.to_owned()),
                    marketplace: false,
                    found: None,
                };
                let intro = if m.guarded {
                    format!(
                        "A description from the marketplace, in {f}. Change it, then answer to check it; \
                         saving it keeps it as your own."
                    )
                } else {
                    format!("Your own description, in {f}. Change it, then answer to check it.")
                };
                Ok((draft, intro))
            }
            None => {
                let text = desc::built_in_text(id).ok_or("The built-in description is missing.")?;
                let draft = Draft {
                    text: text.to_owned(),
                    file: None,
                    marketplace: false,
                    found: None,
                };
                let intro = "A built-in description. Change it, then answer to check it; saving it keeps your own copy, \
                             which is used instead.";
                Ok((draft, intro.into()))
            }
        }
    }

    /// The devices that use `model`'s id, and what changes for them if it
    /// is saved: those that could not run with it and why, and the parts
    /// and capabilities they would lose.
    fn impact(&self, model: &Arc<Model>) -> (usize, Vec<String>, Vec<String>) {
        let id = &model.desc.id;
        let users: Vec<&Configured> = self
            .store
            .devices
            .iter()
            .filter(|d| d.description == *id)
            .collect();
        let mut stop = Vec::new();
        for c in &users {
            let mut why = Vec::new();
            for (name, s) in &model.desc.settings {
                let needed = s.default.is_none()
                    && s.format != Some(SettingFormat::Password)
                    && s.kind != SettingType::Boolean;
                if needed && !c.settings.contains_key(name) {
                    why.push(format!(
                        "it was added without {}, which this version needs",
                        s.title
                    ));
                }
            }
            if why.is_empty() {
                let inst = Instance {
                    id: c.id.clone(),
                    model: model.clone(),
                    settings: c.settings.clone(),
                    pin: c.tls_sha256.clone(),
                };
                let ok = match model.desc.protocol {
                    Protocol::Http => http::Target::new(&inst).map(drop),
                    Protocol::Modbus => modbus::place(&inst).map(drop),
                    Protocol::Mqtt => mqtt::topics(&inst).map(drop),
                    p => Err(format!("{} devices are not run by this module", p.as_str())),
                };
                if let Err(e) = ok {
                    why.push(e);
                }
            }
            if !why.is_empty() {
                stop.push(format!("{}: {}", c.id, why.join("; ")));
            }
        }
        let mut lost = Vec::new();
        if !users.is_empty()
            && let Some(old) = self.lib.get(id)
        {
            for p in &old.desc.parts {
                match model.desc.parts.iter().find(|n| n.id == p.id) {
                    None => lost.push(format!("the part {}", p.id)),
                    Some(n) => {
                        for c in &p.capabilities {
                            if !n.capabilities.iter().any(|x| x.capability == c.capability) {
                                lost.push(format!("{} of the part {}", c.capability, p.id));
                            }
                        }
                    }
                }
            }
        }
        (users.len(), stop, lost)
    }

    fn confirm_save_step(&self, _draft: &Draft, model: &Arc<Model>) -> Step {
        let (_, stop, _) = self.impact(model);
        Step::choice(
            "Some devices would stop working",
            Some(format!(
                "These devices use this description and could not run with this version:\n{}\nThey stop until they \
                 are added again or the description is changed back.",
                bullets(&stop.iter().map(|s| format!("{s}.")).collect::<Vec<_>>())
            )),
            vec![
                choice("save", "Save it anyway", None),
                choice("edit", "Change the description", None),
            ],
        )
    }

    fn removed_id(&self, file: &str) -> Option<String> {
        let source = format!("descriptions/{file}");
        self.lib
            .models
            .iter()
            .find(|m| m.source == source)
            .map(|m| m.desc.id.clone())
    }

    fn confirm_remove_step(&self, draft: &Draft) -> Step {
        let file = draft.file.clone().unwrap_or_default();
        let n = self.removed_id(&file).map_or(0, |id| self.users(&id));
        Step::choice(
            "Devices use this description",
            Some(format!(
                "{} {file}, and there is no built-in description for {}. {} until a description with the same id is \
                 saved again.",
                if n == 1 {
                    "1 device uses".to_string()
                } else {
                    format!("{n} devices use")
                },
                if n == 1 { "it" } else { "them" },
                if n == 1 { "It stops" } else { "They stop" },
            )),
            vec![
                choice("remove", "Remove it anyway", None),
                choice("edit", "Keep it", None),
            ],
        )
    }

    /// The file a description is saved in: the person's own file with its
    /// id, else the file that was not loaded it was opened from, else a new
    /// one named after the id.
    fn target_file(&self, id: &str, opened: Option<&str>, dir: &Path) -> String {
        if let Some(f) = self.lib.get(id).and_then(|m| own_file(m)) {
            return f.to_owned();
        }
        if let Some(f) = opened
            && self.lib.broken.iter().any(|(b, _)| b == f)
        {
            return f.to_owned();
        }
        for n in 1..=99 {
            let name = if n == 1 {
                format!("{id}.device.yaml")
            } else {
                format!("{id}-{n}.device.yaml")
            };
            if !dir.join(&name).exists() {
                return name;
            }
        }
        format!("{id}-{}.device.yaml", homesm_base::ids::random(6))
    }

    fn write_description(&self, draft: &Draft, model: &Model) -> Result<String, String> {
        let dir = self.data.join("descriptions");
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("The folder for descriptions could not be made: {e}."))?;
        let file = self.target_file(&model.desc.id, draft.file.as_deref(), &dir);
        let path = dir.join(&file);
        if !path.exists() {
            let count = std::fs::read_dir(&dir)
                .map(|it| {
                    it.flatten()
                        .filter(|e| e.file_name().to_string_lossy().ends_with(".device.yaml"))
                        .count()
                })
                .unwrap_or(0);
            if count >= limits::DESCRIPTION_FILES {
                return Err(format!(
                    "The module keeps at most {} descriptions of your own; remove one first.",
                    limits::DESCRIPTION_FILES
                ));
            }
        }
        let mut text = draft.text.clone();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        // The mark and the file in the order that never leaves a file of the
        // marketplace's unmarked.
        guard::write_marked(&dir, &file, text.as_bytes(), draft.marketplace)
            .map_err(|e| format!("{file} could not be written: {e}."))?;
        tracing::info!("saved the description {} as descriptions/{file}", model.desc.id);
        Ok(file)
    }

    /// Reads the descriptions again, and runs every device that uses `id`
    /// with its new version, or stops it when there is none.
    fn reload_for(&mut self, id: &str) {
        self.lib = desc::Library::load(Some(&self.data.join("descriptions")));
        let users: Vec<Configured> = self
            .store
            .devices
            .iter()
            .filter(|d| d.description == id)
            .cloned()
            .collect();
        for c in users {
            if let Some(h) = self.devices.remove(&c.id)
                && let Some(t) = h.task
            {
                t.abort();
            }
            if let Some((b, _)) = &self.broker {
                b.unregister(&c.id);
            }
            self.missing.retain(|m| m.id != c.id);
            match self.lib.get(id).cloned() {
                Some(model) => self.spawn(Arc::new(Instance {
                    id: c.id,
                    model,
                    settings: c.settings,
                    pin: c.tls_sha256,
                })),
                None => {
                    self.notifier.availability(&c.id, Availability::Offline);
                    self.missing.push(c);
                }
            }
        }
        for c in std::mem::take(&mut self.missing) {
            self.start_configured(c);
        }
        self.health();
    }

    fn save_asked(&mut self, draft: Draft, model: Arc<Model>) -> Next {
        let (_, stop, _) = self.impact(&model);
        if stop.is_empty() {
            return self.save(draft, model);
        }
        let step = self.confirm_save_step(&draft, &model);
        (wrap(Stage::ConfirmSave(draft, model)), step)
    }

    fn save(&mut self, draft: Draft, model: Arc<Model>) -> Next {
        let (users, stop, lost) = self.impact(&model);
        let file = match self.write_description(&draft, &model) {
            Ok(f) => f,
            Err(e) => {
                return fail(
                    Stage::Checked(draft, model),
                    "The description could not be saved",
                    e,
                );
            }
        };
        self.reload_for(&model.desc.id);
        let mut text = format!("Saved as descriptions/{file}. It is offered when a device is added.");
        let running = users - stop.len();
        if running > 0 {
            let (uses, verb) = if running == 1 {
                ("uses", "runs")
            } else {
                ("use", "run")
            };
            text.push_str(&format!(
                " {} that {uses} it {verb} with this version now.",
                devices(running)
            ));
        }
        if !lost.is_empty() {
            text.push_str(&format!(
                " For them, {} no longer described; rules that use it stop working.",
                if lost.len() == 1 {
                    format!("{} is", lost[0])
                } else {
                    format!("{} are", lost.join(", "))
                }
            ));
        }
        if !stop.is_empty() {
            text.push_str(&format!(
                " These cannot run with it until they are added again: {}.",
                stop.join("; ")
            ));
        }
        if self.lib.get(&model.desc.id).and_then(|m| own_file(m)) != Some(file.as_str()) {
            text.push_str(" It was not loaded; the module's health says why.");
        }
        (None, Step::done("Saved", Some(text)))
    }

    fn remove_asked(&mut self, draft: Draft) -> Next {
        let Some(file) = draft.file.clone().filter(|f| valid_file(f)) else {
            return fail(
                Stage::Document(draft),
                "Nothing to remove",
                "Only your own descriptions, saved in the module, can be removed.".into(),
            );
        };
        let id = self.removed_id(&file);
        let users = id.as_deref().map_or(0, |id| self.users(id));
        let fallback = id.as_deref().and_then(desc::built_in_text).is_some();
        if users > 0 && !fallback {
            let step = self.confirm_remove_step(&draft);
            return (wrap(Stage::ConfirmRemove(draft)), step);
        }
        self.remove_description(draft)
    }

    fn remove_description(&mut self, draft: Draft) -> Next {
        let file = draft.file.clone().unwrap_or_default();
        let id = self.removed_id(&file);
        let users = id.as_deref().map_or(0, |id| self.users(id));
        if let Err(e) = std::fs::remove_file(self.data.join("descriptions").join(&file)) {
            return fail(
                Stage::Document(draft),
                "The description could not be removed",
                format!("{file} could not be deleted: {e}."),
            );
        }
        if let Err(e) = guard::mark(&self.data.join("descriptions"), &file, false) {
            tracing::warn!("the marketplace's mark of {file} could not be taken off: {e}");
        }
        tracing::info!("removed the description descriptions/{file}");
        match &id {
            Some(id) => self.reload_for(id),
            None => self.reload_library(),
        }
        let mut text = format!("{file} is deleted.");
        if users > 0 {
            let back = id.as_deref().is_some_and(|id| self.lib.get(id).is_some());
            if back {
                text.push_str(if users == 1 {
                    " The device that used it uses the built-in description again."
                } else {
                    " The devices that used it use the built-in description again."
                });
            } else {
                text.push_str(&format!(
                    " The {} until a description with the same id is saved again.",
                    if users == 1 {
                        "device that used it stops".to_string()
                    } else {
                        format!("{users} devices that used it stop")
                    }
                ));
            }
        }
        (None, Step::done("Removed", Some(text)))
    }

    /// Reads the device once in a task of its own; the answer to the step
    /// follows from [`Module::tested`].
    fn try_read(
        &mut self,
        flow: String,
        draft: Draft,
        model: Arc<Model>,
        settings: Settings,
        reply: Reply<SetupStep>,
    ) {
        self.try_with(flow, draft, model, settings, None, reply);
    }

    fn try_with(
        &mut self,
        flow: String,
        draft: Draft,
        model: Arc<Model>,
        settings: Settings,
        command: Option<(usize, BTreeMap<String, Data>)>,
        reply: Reply<SetupStep>,
    ) {
        let tx = self.internal.clone();
        let broker = self.broker_handle();
        let inst = Instance {
            id: "try".into(),
            model: model.clone(),
            settings: settings.clone(),
            pin: None,
        };
        let pace = self.address_pace(&inst);
        tokio::spawn(async move {
            let work = async {
                match &command {
                    None => tester::read(&inst, broker, &pace).await,
                    Some((idx, args)) => tester::send(&inst, *idx, args, broker).await,
                }
            };
            let report = tokio::time::timeout(limits::TRY + std::time::Duration::from_millis(300), work)
                .await
                .unwrap_or_else(|_| Report {
                    title: "The try took too long".into(),
                    lines: vec!["The device did not finish answering within 4.5 s.".into()],
                    ..Report::default()
                });
            let t = Tested {
                flow,
                draft,
                model,
                settings,
                report,
                reply,
            };
            let _ = tx.send(Internal::Tested(Box::new(t))).await;
        });
    }

    /// The search of "Try on a device" ended: what the draft's match found,
    /// to try it on. `None` for a conversation that is not searching.
    pub(crate) fn describe_found(&mut self, stage: Stage, seen: &[crate::find::Seen]) -> Next {
        match stage {
            Stage::Searching(mut draft, model) => {
                let found = crate::find::entries(seen, |_, _| None);
                draft.found = Some(found_summary(&found));
                let step = try_found_step(&found);
                (wrap(Stage::Found(draft, model, found)), step)
            }
            other => {
                let step = self.describe_step_for(&other);
                (wrap(other), step)
            }
        }
    }

    pub(crate) fn tested(&mut self, t: Tested) {
        let Tested {
            flow,
            draft,
            model,
            settings,
            report,
            reply,
        } = t;
        let text = match &draft.found {
            Some(found) => format!("{found}\n{}", report.text()),
            None => report.text(),
        };
        let shown = Shown {
            text,
            table: (!report.table.rows.is_empty()).then_some(report.table),
            title: report.title,
        };
        let step = report_step(&model, &shown);
        let stage = Stage::Report(draft, model, settings, shown);
        self.finish_step(&flow, wrap(stage), step, Some(reply));
    }

    /// Answers a step of the conversation.
    pub(crate) fn describe_answer(
        &mut self,
        flow_id: String,
        stage: Stage,
        input: Map<String, Value>,
        reply: Reply<SetupStep>,
    ) {
        let chosen = setup::choice(&input).map(str::to_owned);
        let (next, step) = match stage {
            // The core asks for the check for sharing, the folder read anew:
            // the core keeps this conversation for the next check, and a file
            // may have been put in place or changed since. The conversation
            // stays at its list.
            Stage::List if input.contains_key("share") => {
                self.reload_library();
                self.share_step(input.get("share").and_then(Value::as_str).unwrap_or_default())
            }
            // The list again, the folder read anew: the core reads the
            // home's own descriptions from it ("Add a device" finds them by
            // their makers). The conversation stays at its list.
            Stage::List if input.get("list").and_then(Value::as_bool) == Some(true) => {
                self.reload_library();
                (wrap(Stage::List), self.list_step())
            }
            Stage::List => match chosen.as_deref().map(|c| self.open(c)) {
                Some(Ok((draft, intro))) => {
                    let step = document_step(&draft, intro);
                    (wrap(Stage::Document(draft)), step)
                }
                Some(Err(e)) => fail(Stage::List, "Choose a description", e),
                None => fail(Stage::List, "Choose a description", "Nothing was chosen.".into()),
            },
            Stage::Document(draft) => {
                if input.get("remove").and_then(Value::as_bool) == Some(true) {
                    self.remove_asked(draft)
                } else {
                    let text = input.get("document").and_then(Value::as_str).unwrap_or_default();
                    let draft = Draft {
                        text: text.to_owned(),
                        file: draft.file,
                        marketplace: input.get("marketplace").and_then(Value::as_bool) == Some(true),
                        found: None,
                    };
                    if text.trim().is_empty() {
                        fail(Stage::Document(draft), "Write the description", "The description is empty.".into())
                    } else if text.len() as u64 > limits::DESCRIPTION_BYTES {
                        fail(
                            Stage::Document(draft),
                            "The description is too long",
                            "A description is at most 256 KiB.".into(),
                        )
                    } else {
                        let parsed = if draft.marketplace {
                            desc::parse_guarded(text, "the marketplace").map(|m| m.map(|(model, _)| model))
                        } else {
                            desc::parse(text, "the editor")
                        };
                        // One from the marketplace that takes the place of a
                        // description kept or built in keeps its passwords
                        // as passwords: devices added with the one in place
                        // have theirs stored under those names.
                        let parsed = match parsed {
                            Ok(Some(m)) if draft.marketplace => {
                                let kept = self
                                    .lib
                                    .get(&m.desc.id)
                                    .map(|in_place| guard::keeps_secrets(&in_place.desc, &m.desc))
                                    .unwrap_or_default();
                                if kept.is_empty() { Ok(Some(m)) } else { Err(kept) }
                            }
                            other => other,
                        };
                        match parsed {
                            Ok(Some(m)) => {
                                let model = Arc::new(m);
                                let step = self.checked_step(&model);
                                (wrap(Stage::Checked(draft, model)), step)
                            }
                            Ok(None) => fail(
                                Stage::Document(draft),
                                "Not a description for this module",
                                "Zigbee and Matter descriptions are read by their own modules; this one tries and \
                                 keeps descriptions of HTTP or HTTPS, MQTT or Modbus devices."
                                    .into(),
                            ),
                            Err(p) => {
                                // For the core, which answers a refused
                                // item's install with it: the code of the
                                // first problem, as the marketplace's check
                                // names the same problem.
                                let code = p
                                    .first()
                                    .filter(|_| draft.marketplace)
                                    .map(|first| guard::refusal_code(first));
                                // A value the rule of how a value is written
                                // refuses is the first problem: its line,
                                // field and sentence too, as Share names them.
                                let rule = code
                                    .is_some()
                                    .then(|| crate::written::refused(text).into_iter().next())
                                    .flatten()
                                    .filter(|r| p.first() == Some(&r.problem()));
                                let (next, step) = fail(
                                    Stage::Document(draft),
                                    "The description has mistakes",
                                    format!("{}\n", bullets(&p)),
                                );
                                match (code, rule) {
                                    (Some(_), Some(r)) => {
                                        let mut table = Table::new(vec![
                                            Column::new("code", "Code"),
                                            Column::new("line", "Line"),
                                            Column::new("at", "At"),
                                            Column::new("sentence", "Sentence"),
                                        ]);
                                        table.push([
                                            ("code", Cell::text(r.place.code)),
                                            ("line", Cell::text(r.place.line.to_string())),
                                            ("at", Cell::text(r.place.at.unwrap_or_default())),
                                            ("sentence", Cell::text(r.sentence.name())),
                                        ]);
                                        (next, step.with_table(table))
                                    }
                                    (Some(code), None) => {
                                        let mut table = Table::new(vec![Column::new("code", "Code")]);
                                        table.push([("code", Cell::text(code))]);
                                        (next, step.with_table(table))
                                    }
                                    (None, _) => (next, step),
                                }
                            }
                        }
                    }
                }
            }
            Stage::Checked(draft, model) => match chosen.as_deref() {
                Some("try") if model.desc.protocol == Protocol::Mqtt && self.store.broker.is_none() => fail(
                    Stage::Checked(draft, model),
                    "Set the MQTT broker first",
                    "MQTT devices are reached through a broker. Set it with \"Set the MQTT broker\", then try the \
                     device."
                        .into(),
                ),
                Some("try") if !model.finds.is_empty() => {
                    self.search(&flow_id, vec![model.clone()]);
                    (wrap(Stage::Searching(draft, model)), try_searching_step())
                }
                Some("try") => {
                    let step = settings_step(&model, &Settings::new());
                    (wrap(Stage::Settings(draft, model, Settings::new())), step)
                }
                Some("save") => self.save_asked(draft, model),
                _ => {
                    let step = document_step(&draft, "Change the description, then answer to check it.".into());
                    (wrap(Stage::Document(draft)), step)
                }
            },
            Stage::Searching(draft, model) => (wrap(Stage::Searching(draft, model)), try_searching_step()),
            Stage::Found(draft, model, found) => match chosen.as_deref() {
                Some("address") => {
                    let step = settings_step(&model, &Settings::new());
                    (wrap(Stage::Settings(draft, model, Settings::new())), step)
                }
                Some(c) if found.iter().any(|f| f.id == c) => {
                    let entered = found
                        .iter()
                        .find(|f| f.id == c)
                        .map(|f| crate::find::settings_for(&model.desc, f.ip, f.port))
                        .unwrap_or_default();
                    let step = settings_step(&model, &entered);
                    (wrap(Stage::Settings(draft, model, entered)), step)
                }
                _ => {
                    let step = try_found_step(&found);
                    (wrap(Stage::Found(draft, model, found)), step)
                }
            },
            Stage::Settings(draft, model, entered) => match setup::settings_from(&model, &input) {
                Err(problems) => fail(
                    Stage::Settings(draft, model, entered),
                    "Check what was entered",
                    format!("{}.", problems.join(". ")),
                ),
                Ok(settings) => {
                    self.try_read(flow_id, draft, model, settings, reply);
                    return;
                }
            },
            Stage::Report(draft, model, settings, last) => {
                let command = chosen
                    .as_deref()
                    .and_then(|c| c.strip_prefix("cmd:"))
                    .and_then(|c| {
                        model
                            .commands
                            .iter()
                            .position(|b| format!("{}/{}/{}", b.part, b.capability, b.command) == c)
                    });
                match (chosen.as_deref(), command) {
                    (_, Some(i)) if model.commands[i].def.args.is_empty() => {
                        self.try_with(flow_id, draft, model, settings, Some((i, BTreeMap::new())), reply);
                        return;
                    }
                    (_, Some(i)) => {
                        let step = args_step(&model, i);
                        (wrap(Stage::Args(draft, model, settings, i)), step)
                    }
                    (Some("read"), _) => {
                        self.try_read(flow_id, draft, model, settings, reply);
                        return;
                    }
                    (Some("settings"), _) => {
                        let step = settings_step(&model, &settings);
                        (wrap(Stage::Settings(draft, model, settings)), step)
                    }
                    (Some("edit"), _) => {
                        let step = document_step(&draft, "Change the description, then answer to check it.".into());
                        (wrap(Stage::Document(draft)), step)
                    }
                    (Some("save"), _) => self.save_asked(draft, model),
                    _ => {
                        let step = report_step(&model, &last);
                        (wrap(Stage::Report(draft, model, settings, last)), step)
                    }
                }
            }
            Stage::Args(draft, model, settings, idx) => match args_from(&model, idx, &input) {
                Err(problems) => fail(
                    Stage::Args(draft, model, settings, idx),
                    "Check the arguments",
                    format!("{}.", problems.join(". ")),
                ),
                Ok(args) => {
                    self.try_with(flow_id, draft, model, settings, Some((idx, args)), reply);
                    return;
                }
            },
            Stage::ConfirmSave(draft, model) => match chosen.as_deref() {
                Some("save") => self.save(draft, model),
                _ => {
                    let step = document_step(&draft, "Change the description, then answer to check it.".into());
                    (wrap(Stage::Document(draft)), step)
                }
            },
            Stage::ConfirmRemove(draft) => match chosen.as_deref() {
                Some("remove") => self.remove_description(draft),
                _ => {
                    let step = document_step(&draft, "Change the description, then answer to check it.".into());
                    (wrap(Stage::Document(draft)), step)
                }
            },
        };
        self.finish_step(&flow_id, next, step, Some(reply));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_description_is_correct() {
        let m = desc::parse(NEW, "test").unwrap().unwrap();
        assert_eq!(m.desc.id, "maker.model");
        assert_eq!(m.values.len(), 1);
    }

    #[test]
    fn arguments_are_read_from_a_form() {
        let lib = desc::Library::load(None);
        let plug = lib.get("tasmota.plug_with_energy_http").unwrap();
        let step = args_step(plug, 0);
        assert_eq!(step.kind, homesm_protocol::StepKind::Form);
        let text = r#"
format: 1
id: test.dimmer
maker: Test
model: Dimmer
protocol: http
kind: light
settings:
  host: {type: string, title: Address}
connection:
  http: {base: "http://{host}"}
parts:
  - id: main
    capabilities:
      - capability: level
        limits:
          level: {min: 10, max: 90}
        commands:
          set_level: {http: {method: GET, path: "/level?to={level}"}}
"#;
        let m = desc::parse(text, "test").unwrap().unwrap();
        let form = args_step(&m, 0).form.unwrap();
        assert_eq!(form["properties"]["level"]["minimum"], json!(10));
        assert_eq!(form["required"], json!(["level"]));
        let mut input = Map::new();
        input.insert("level".into(), json!("95"));
        assert!(args_from(&m, 0, &input).unwrap_err()[0].contains("from 10 to 90"));
        input.insert("level".into(), json!(40));
        assert_eq!(args_from(&m, 0, &input).unwrap()["level"], Data::Number(40.0));
        assert!(args_from(&m, 0, &Map::new()).unwrap_err()[0].contains("needed"));
    }
}
