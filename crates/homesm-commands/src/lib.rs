//! homesm-commands: the commands module (id `commands`), programs on this
//! machine as devices (docs/modules/commands.md): a command a rule or a
//! person runs, with a value from the rule put into an argument; a sensor
//! whose value a program prints, read on an exact timer; a switch whose
//! on and off are programs, and whose state one may print.
//!
//! The administrator defines each in a set-up conversation; who may use
//! each is a right for its device, given in the core as rights elsewhere
//! (the core gives commands' devices to no one by the home's or a place's
//! right). A program runs as HomeSM's own user (docs/modules/commands.md),
//! never through a shell, within a time and an output limit; at most four
//! run at once. Every run a command makes is an operation, in the activity
//! log with its cause.

mod run;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, CommandParams, Device, Health, HealthState, Identifier, ModuleInfo, OpState, Operation,
    Part, PartCapability, RpcError, SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step, code,
    connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, Semaphore, mpsc};
use tokio::task::JoinHandle;

pub use run::{Line, line_text, parse_line};
use store::{Kind, Measures, Store, Stored};

/// The capability of a command's part (and a sensor's, to read it now).
pub const CAPABILITY: &str = "command_line";
/// Commands, sensors and switches at most.
pub const MAX_DEVICES: usize = 50;
/// Programs running at once, for the whole module.
pub const AT_ONCE: usize = 4;
/// What a command's value `output` keeps, and its result.
const OUTPUT_VALUE: usize = 255;
const OUTPUT_RESULT: usize = 1000;
/// A sensor's and a switch's state are read every so often: at least, by
/// default, at most (seconds).
pub const EVERY: (u64, u64, u64) = (10, 60, 86_400);
/// A run's time limit: by default (seconds); its output limit by default.
pub const TIME_S: u64 = 10;
pub const OUTPUT: usize = 4096;
/// Open set-up conversations.
const MAX_FLOWS: usize = 8;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("commands", "Commands", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("command", "Add a command").purpose(purpose::ADD),
            SetupFlow::new("sensor", "Add a sensor read from a command").purpose(purpose::ADD),
            SetupFlow::new("switch", "Add a switch made of commands").purpose(purpose::ADD),
        ])
        .connects(&[connects::HOME])
        .brands(&["Shell command", "Command line"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("commands");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let work = args.data_dir.join("work");
    std::fs::create_dir_all(&work)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, work, notifier);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// One device's runs, one at a time; a sensor's and a switch's reader.
struct Handle {
    /// Taken while one of its programs runs.
    busy: Arc<Mutex<()>>,
    reader: Option<JoinHandle<()>>,
}

struct Module {
    dir: PathBuf,
    work: PathBuf,
    notifier: Notifier,
    store: Store,
    broken: Option<String>,
    devices: HashMap<String, Handle>,
    at_once: Arc<Semaphore>,
    flows: HashMap<String, Kind>,
    /// Names given at set-up, sent as suggested names until a restart.
    names: HashMap<String, String>,
    /// Problems of devices' last runs, for the health.
    problems: mpsc::Sender<(String, Option<String>)>,
    problems_rx: mpsc::Receiver<(String, Option<String>)>,
    failing: BTreeMap<String, String>,
}

fn shortened(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// What a run says of itself, for an operation's evidence or error.
fn said(l: &Line, r: &run::Ran, time_s: u64) -> String {
    let name = std::path::Path::new(&l.program)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| l.program.clone());
    let secs = r.millis as f64 / 1000.0;
    if r.timed_out {
        return format!("{name} ran past its {time_s} s and was stopped");
    }
    match r.code {
        Some(0) => format!(
            "{name} exited 0 in {secs:.1} s with {} bytes of output{}",
            r.output.len(),
            if r.cut { ", the rest dropped" } else { "" }
        ),
        Some(c) => {
            let first = r.errors.lines().next().unwrap_or("");
            if first.is_empty() {
                format!("{name} exited {c} in {secs:.1} s")
            } else {
                format!("{name} exited {c} in {secs:.1} s: {}", shortened(first, 200))
            }
        }
        None => format!("{name} was ended by a signal"),
    }
}

/// A value read from a program's output: the field of its JSON when one
/// is named, else the output trimmed.
pub fn read_value(m: Measures, field: Option<&str>, output: &str) -> Data {
    let text: String = match field {
        Some(f) => {
            let mut v: Value = match serde_json::from_str(output.trim()) {
                Ok(v) => v,
                Err(_) => return Data::Null,
            };
            for k in f.split('.') {
                v = match v {
                    Value::Object(mut o) => o.remove(k).unwrap_or(Value::Null),
                    Value::Array(mut a) => match k.parse::<usize>() {
                        Ok(i) if i < a.len() => a.swap_remove(i),
                        _ => Value::Null,
                    },
                    _ => Value::Null,
                };
            }
            match v {
                Value::String(s) => s,
                Value::Null => return Data::Null,
                other => other.to_string(),
            }
        }
        None => output.trim().to_owned(),
    };
    let first = text.lines().next().unwrap_or("").trim();
    match m {
        Measures::OnOff => match first.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "yes" => Data::Bool(true),
            "off" | "false" | "0" | "no" => Data::Bool(false),
            _ => Data::Null,
        },
        Measures::Text => Data::Text(shortened(first, OUTPUT_VALUE)),
        _ => {
            let num = first
                .split_whitespace()
                .next()
                .and_then(|w| {
                    w.trim_end_matches(['%', ','])
                        .replace(',', ".")
                        .parse::<f64>()
                        .ok()
                })
                .filter(|x| x.is_finite());
            match num {
                Some(x) => Data::Number(x * m.factor()),
                None => Data::Null,
            }
        }
    }
}

impl Module {
    fn new(dir: PathBuf, work: PathBuf, notifier: Notifier) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (problems, problems_rx) = mpsc::channel(64);
        Module {
            dir,
            work,
            notifier,
            store,
            broken,
            devices: HashMap::new(),
            at_once: Arc::new(Semaphore::new(AT_ONCE)),
            flows: HashMap::new(),
            names: HashMap::new(),
            problems,
            problems_rx,
            failing: BTreeMap::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.spawn(&s);
            self.notifier.device(self.device(&s));
        }
        tracing::info!("{} commands, sensors and switches", self.devices.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        for (id, why) in &self.failing {
            problems.push(format!("{id}: {why}"));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn device(&self, s: &Stored) -> Device {
        let (caps, kind, model, text): (Vec<PartCapability>, &str, &str, String) = match s.kind {
            Kind::Command => (
                vec![PartCapability::new(CAPABILITY).with_features(&["run"])],
                "command",
                "Command",
                format!(
                    "Runs {}{}",
                    s.line.as_ref().map(line_text).unwrap_or_default(),
                    if s.line.as_ref().is_some_and(run::takes_input) {
                        "; a rule's input goes where {input} is"
                    } else {
                        ""
                    }
                ),
            ),
            Kind::Sensor => {
                let m = s.measures.unwrap_or(Measures::Number);
                let mut caps = Vec::new();
                if let Some((cap, value)) = m.value() {
                    caps.push(PartCapability::new(cap).with_values(&[value]));
                }
                caps.push(PartCapability::new(CAPABILITY).with_features(&["run"]));
                (
                    caps,
                    m.kind(),
                    "Sensor from a command",
                    format!(
                        "Reads {} every {} s",
                        s.line.as_ref().map(line_text).unwrap_or_default(),
                        s.every_s.unwrap_or(EVERY.1)
                    ),
                )
            }
            Kind::Switch => (
                vec![PartCapability::new("onoff")],
                "switch",
                "Switch made of commands",
                format!(
                    "On: {}; off: {}{}",
                    s.on.as_ref().map(line_text).unwrap_or_default(),
                    s.off.as_ref().map(line_text).unwrap_or_default(),
                    match &s.state {
                        Some(l) => format!(
                            "; its state from {}, every {} s",
                            line_text(l),
                            s.every_s.unwrap_or(EVERY.1)
                        ),
                        None => "; its state is what it was last told".into(),
                    }
                ),
            ),
        };
        Device::new(
            s.id.clone(),
            vec![Identifier::new("vendor", format!("commands:{}", s.id))],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .maker("This machine")
        .model(model)
        .kind(kind)
        .suggested_name(self.names.get(&s.id).cloned())
        .description(text)
    }

    /// The device's runs, and for a sensor or a switch with a state, its
    /// reader on an exact timer.
    fn spawn(&mut self, s: &Stored) {
        if let Some(h) = self.devices.remove(&s.id)
            && let Some(r) = h.reader
        {
            r.abort();
        }
        let busy = Arc::new(Mutex::new(()));
        let read_line = match s.kind {
            Kind::Sensor => s.line.clone(),
            Kind::Switch => s.state.clone(),
            Kind::Command => None,
        };
        let reader = read_line.map(|l| {
            let (s, busy, at_once, work, notifier, problems) = (
                s.clone(),
                busy.clone(),
                self.at_once.clone(),
                self.work.clone(),
                self.notifier.clone(),
                self.problems.clone(),
            );
            tokio::spawn(async move {
                let every = Duration::from_secs(s.every_s.unwrap_or(EVERY.1).clamp(EVERY.0, EVERY.2));
                let mut tick = tokio::time::interval(every);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tick.tick().await;
                    read_once(&s, &l, &busy, &at_once, &work, &notifier, &problems).await;
                }
            })
        });
        self.devices.insert(s.id.clone(), Handle { busy, reader });
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some((id, why)) = self.problems_rx.recv() => {
                    let changed = match why {
                        Some(w) => self.failing.insert(id, w.clone()).as_ref() != Some(&w),
                        None => self.failing.remove(&id).is_some(),
                    };
                    if changed {
                        self.report_health();
                    }
                }
            }
        }
        for (_, h) in self.devices.drain() {
            if let Some(r) = h.reader {
                r.abort();
            }
        }
        tracing::info!("stopped");
    }

    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the commands module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(params)));
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.store.devices.len();
        self.store.devices.retain(|d| d.id != id);
        if self.store.devices.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        if let Some(h) = self.devices.remove(id)
            && let Some(r) = h.reader
        {
            r.abort();
        }
        self.failing.remove(id);
        self.save();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let s = self
            .store
            .devices
            .iter()
            .find(|d| d.id == p.device)
            .cloned()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if p.part != "main" {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, "its part is main"));
        }
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let input = match p.args.get("input") {
            Some(Data::Text(t)) if t.chars().count() <= run::MAX_INPUT && !t.contains('\0') => t.clone(),
            Some(Data::Number(n)) => n.to_string(),
            Some(_) => {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    "input: a text of at most 1,000 characters",
                ));
            }
            None => String::new(),
        };
        let (line, on) = match (s.kind, p.capability.as_str(), p.command.as_str()) {
            (Kind::Command | Kind::Sensor, CAPABILITY, "run") => (s.line.clone(), None),
            (Kind::Switch, "onoff", "turn_on") => (s.on.clone(), Some(true)),
            (Kind::Switch, "onoff", "turn_off") => (s.off.clone(), Some(false)),
            _ => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!(
                        "{} {} takes no {}.{}",
                        s.kind.word(),
                        s.id,
                        p.capability,
                        p.command
                    ),
                ));
            }
        };
        let line = line.ok_or_else(|| RpcError::new(code::UNSUPPORTED_COMMAND, "nothing to run"))?;
        if !input.is_empty() && (s.kind != Kind::Command || !run::takes_input(&line)) {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "this command takes no input",
            ));
        }
        let h = self
            .devices
            .get(&s.id)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the device is not ready"))?;
        let (busy, at_once, work, notifier, problems) = (
            h.busy.clone(),
            self.at_once.clone(),
            self.work.clone(),
            self.notifier.clone(),
            self.problems.clone(),
        );
        let deadline = Duration::from_millis(p.deadline_ms);
        tokio::spawn(async move {
            let wait = async {
                let g = busy.lock().await;
                let permit = at_once.acquire_owned().await;
                (g, permit)
            };
            let Ok((_g, _permit)) = tokio::time::timeout(deadline, wait).await else {
                notifier.operation(
                    Operation::new(&p.op, OpState::Failed).error("other programs ran until its deadline"),
                );
                return;
            };
            let time = Duration::from_secs(s.time_s.clamp(1, run::MAX_TIME_S));
            let args = run::with_input(&line, &input);
            let op = match run::run(&line, &args, &work, time, s.output_max).await {
                Err(why) => {
                    let _ = problems.send((s.id.clone(), Some(why.clone()))).await;
                    Operation::new(&p.op, OpState::Failed).error(why)
                }
                Ok(r) => {
                    let text = said(&line, &r, s.time_s);
                    if s.kind != Kind::Switch {
                        notifier.value(
                            &s.id,
                            "main",
                            CAPABILITY,
                            "exit_code",
                            r.code.map_or(Data::Null, |c| Data::Number(f64::from(c))),
                        );
                        notifier.value(
                            &s.id,
                            "main",
                            CAPABILITY,
                            "output",
                            Data::Text(shortened(r.output.trim(), OUTPUT_VALUE)),
                        );
                    }
                    if r.ok() {
                        let _ = problems.send((s.id.clone(), None)).await;
                        if let Some(on) = on {
                            notifier.value(&s.id, "main", "onoff", "on", Data::Bool(on));
                        }
                        if s.kind == Kind::Sensor {
                            publish(&s, &r.output, &notifier);
                        }
                        Operation::new(&p.op, OpState::Confirmed)
                            .evidence(text)
                            .result("exit_code", Data::Number(0.0))
                            .result("output", Data::Text(shortened(&r.output, OUTPUT_RESULT)))
                    } else {
                        Operation::new(&p.op, OpState::Failed).error(text)
                    }
                }
            };
            notifier.operation(op);
        });
        Ok(())
    }

    // ------------------------------------------------------------ set-up

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let kind = match p.flow.as_str() {
            "command" => Kind::Command,
            "sensor" => Kind::Sensor,
            "switch" => Kind::Switch,
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up flow {other}: command, sensor, switch"),
                ));
            }
        };
        let id = format!("f_{}", homesm_base::ids::random(10));
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                id,
                Step::error("The commands cannot be read", Some(why.clone())),
            ));
        }
        if self.store.devices.len() >= MAX_DEVICES {
            return Ok(SetupStep::new(
                id,
                Step::error(
                    "No more commands",
                    Some(format!("At most {MAX_DEVICES}. Remove one first.")),
                ),
            ));
        }
        if self.flows.len() >= MAX_FLOWS {
            self.flows.clear();
        }
        self.flows.insert(id.clone(), kind);
        Ok(SetupStep::new(id, form(kind, &Map::new(), None)))
    }

    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let Some(kind) = self.flows.get(&p.flow_id).copied() else {
            return SetupStep::new(
                p.flow_id,
                Step::error("This conversation has ended", Some("Start it again.".into())),
            );
        };
        match read(kind, &p.input) {
            Err(why) => SetupStep::new(p.flow_id, form(kind, &p.input, Some(why))),
            Ok((name, mut s)) => {
                self.flows.remove(&p.flow_id);
                s.id = format!("cmd_{}", homesm_base::ids::random(6));
                self.names.insert(s.id.clone(), name.clone());
                self.store.devices.push(s.clone());
                self.save();
                self.spawn(&s);
                self.notifier.device(self.device(&s));
                SetupStep::new(
                    p.flow_id,
                    Step::done(
                        format!("Added {name}"),
                        Some("Who may use it is set on its page, by an administrator: people and groups, as rights elsewhere.".into()),
                    ),
                )
            }
        }
    }
}

/// A sensor's value from a run's output.
fn publish(s: &Stored, output: &str, notifier: &Notifier) {
    let m = s.measures.unwrap_or(Measures::Number);
    if let Some((cap, value)) = m.value() {
        notifier.value(
            &s.id,
            "main",
            cap,
            value,
            read_value(m, s.field.as_deref(), output),
        );
    }
}

/// Reads a sensor or a switch's state once.
async fn read_once(
    s: &Stored,
    l: &Line,
    busy: &Mutex<()>,
    at_once: &Semaphore,
    work: &std::path::Path,
    notifier: &Notifier,
    problems: &mpsc::Sender<(String, Option<String>)>,
) {
    let Ok(_g) = busy.try_lock() else { return };
    let Ok(_p) = at_once.acquire().await else { return };
    let time = Duration::from_secs(s.time_s.clamp(1, run::MAX_TIME_S));
    match run::run(l, &l.args, work, time, s.output_max).await {
        Ok(r) if r.ok() => {
            let _ = problems.send((s.id.clone(), None)).await;
            match s.kind {
                Kind::Switch => {
                    notifier.value(
                        &s.id,
                        "main",
                        "onoff",
                        "on",
                        read_value(Measures::OnOff, s.field.as_deref(), &r.output),
                    );
                }
                _ => {
                    notifier.value(&s.id, "main", CAPABILITY, "exit_code", Data::Number(0.0));
                    notifier.value(
                        &s.id,
                        "main",
                        CAPABILITY,
                        "output",
                        Data::Text(shortened(r.output.trim(), OUTPUT_VALUE)),
                    );
                    publish(s, &r.output, notifier);
                }
            }
        }
        Ok(r) => {
            let _ = problems.send((s.id.clone(), Some(said(l, &r, s.time_s)))).await;
        }
        Err(why) => {
            let _ = problems.send((s.id.clone(), Some(why))).await;
        }
    }
}

fn text(input: &Map<String, Value>, k: &str) -> String {
    input
        .get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn number(input: &Map<String, Value>, k: &str) -> Option<u64> {
    input
        .get(k)
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()))
}

/// What a form gave: the name, and the device to keep (its id is made
/// after).
fn read(kind: Kind, input: &Map<String, Value>) -> Result<(String, Stored), String> {
    let name = text(input, "name");
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Give it a name of 1 to 60 characters.".into());
    }
    let line = |k: &str, what: &str| -> Result<Option<Line>, String> {
        let t = text(input, k);
        if t.is_empty() {
            return Ok(None);
        }
        parse_line(&t)
            .map(Some)
            .map_err(|e| format!("The {what} cannot be read: {e}."))
    };
    let time_s = number(input, "time_limit").unwrap_or(TIME_S);
    if !(1..=run::MAX_TIME_S).contains(&time_s) {
        return Err("The time limit is 1 to 300 seconds.".into());
    }
    let output_max = number(input, "output_limit").map_or(OUTPUT, |n| n as usize);
    if !(64..=run::MAX_OUTPUT).contains(&output_max) {
        return Err("The output limit is 64 to 65,536 bytes.".into());
    }
    let every = number(input, "every").unwrap_or(EVERY.1);
    if !(EVERY.0..=EVERY.2).contains(&every) {
        return Err("Read it every 10 seconds to a day.".into());
    }
    let field = Some(text(input, "field")).filter(|f| !f.is_empty());
    if field
        .as_ref()
        .is_some_and(|f| f.len() > 100 || f.split('.').any(str::is_empty))
    {
        return Err("A JSON field as name or name.inner, such as data.temperature.".into());
    }
    let mut s = Stored {
        id: String::new(),
        kind,
        line: None,
        on: None,
        off: None,
        state: None,
        measures: None,
        field,
        every_s: None,
        time_s,
        output_max,
    };
    match kind {
        Kind::Command => {
            s.line = Some(
                line("line", "command")?
                    .ok_or("Give the command: the program by its full path, then its arguments.")?,
            );
        }
        Kind::Sensor => {
            s.line = Some(line("line", "command")?.ok_or("Give the command that prints the value.")?);
            s.measures = Some(Measures::from_id(&text(input, "measures")).ok_or("Choose what it measures.")?);
            s.every_s = Some(every);
        }
        Kind::Switch => {
            s.on = Some(line("on", "command for on")?.ok_or("Give the command that turns it on.")?);
            s.off = Some(line("off", "command for off")?.ok_or("Give the command that turns it off.")?);
            s.state = line("state", "command for its state")?;
            if s.state.is_some() {
                s.every_s = Some(every);
            }
        }
    }
    Ok((name, s))
}

fn form(kind: Kind, values: &Map<String, Value>, error: Option<String>) -> Step {
    let given = |k: &str, d: Value| values.get(k).cloned().unwrap_or(d);
    let line_field = |title: &str, description: &str| json!({ "type": "string", "title": title, "maxLength": 2000, "description": description });
    let limits = |p: &mut Map<String, Value>| {
        p.insert("time_limit".into(), json!({ "type": "integer", "title": "Time limit (seconds)", "minimum": 1, "maximum": 300, "default": given("time_limit", json!(TIME_S)),
            "description": "A program still running then is stopped, and the run fails." }));
        p.insert("output_limit".into(), json!({ "type": "integer", "title": "Output limit (bytes)", "minimum": 64, "maximum": 65536, "default": given("output_limit", json!(OUTPUT)),
            "description": "What it prints past this is dropped." }));
    };
    let note = "The program by its full path, then its arguments separated by spaces; an argument with spaces in double quotes. Nothing goes through a shell: $, |, ; and > are plain text.";
    let mut p = Map::new();
    p.insert("name".into(), json!({ "type": "string", "title": "Name", "minLength": 1, "maxLength": 60, "default": given("name", json!(kind.default_name())) }));
    let (title, text, order): (&str, &str, Vec<&str>) = match kind {
        Kind::Command => {
            p.insert("line".into(), line_field("Command", &format!("{note} Write {{input}} in an argument where a rule's input goes: /usr/bin/wakeonlan {{input}}.")));
            limits(&mut p);
            (
                "A command",
                "A program on this machine that rules and people with the right run, such as waking a computer or backing up a folder.",
                vec!["name", "line", "time_limit", "output_limit"],
            )
        }
        Kind::Sensor => {
            p.insert("line".into(), line_field("Command", note));
            p.insert("measures".into(), json!({ "type": "string", "title": "It prints", "enum": Measures::ids(), "default": given("measures", json!("number")),
                "description": "number: a plain number; temperature in °C; humidity in %; power in W; energy in kWh, counting up; illuminance in lx; on_off: on, off, true, false, 1 or 0; text: its first line." }));
            p.insert("field".into(), json!({ "type": "string", "title": "JSON field", "maxLength": 100, "default": given("field", json!("")),
                "description": "When it prints JSON: the field that holds the value, such as data.temperature. Left empty, its output is the value." }));
            p.insert("every".into(), json!({ "type": "integer", "title": "Read every (seconds)", "minimum": EVERY.0, "maximum": EVERY.2, "default": given("every", json!(EVERY.1)) }));
            limits(&mut p);
            (
                "A sensor read from a command",
                "A value a program prints, read on a timer: a disk's temperature, a count from a script.",
                vec![
                    "name",
                    "line",
                    "measures",
                    "field",
                    "every",
                    "time_limit",
                    "output_limit",
                ],
            )
        }
        Kind::Switch => {
            p.insert("on".into(), line_field("Command for on", note));
            p.insert("off".into(), line_field("Command for off", note));
            p.insert("state".into(), line_field("Command for its state (if any)", "Prints on or off (true, false, 1, 0). Left empty, the switch shows what it was last told."));
            p.insert("field".into(), json!({ "type": "string", "title": "JSON field of its state", "maxLength": 100, "default": given("field", json!("")) }));
            p.insert("every".into(), json!({ "type": "integer", "title": "Read its state every (seconds)", "minimum": EVERY.0, "maximum": EVERY.2, "default": given("every", json!(EVERY.1)) }));
            limits(&mut p);
            (
                "A switch made of commands",
                "On and off are programs on this machine; one more may say whether it is on.",
                vec![
                    "name",
                    "on",
                    "off",
                    "state",
                    "field",
                    "every",
                    "time_limit",
                    "output_limit",
                ],
            )
        }
    };
    for (k, v) in values {
        if let Some(f) = p.get_mut(k).and_then(Value::as_object_mut)
            && !k.contains("limit")
            && k != "every"
        {
            f.insert("default".into(), v.clone());
        }
    }
    let shown = match &error {
        Some(e) => format!("{e} {text}"),
        None => text.to_owned(),
    };
    Step::form(
        title,
        Some(shown),
        json!({ "type": "object", "order": order, "required": ["name"], "properties": p }),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn values_from_output() {
        assert_eq!(
            read_value(Measures::Temperature, None, "41.5\n"),
            Data::Number(41.5)
        );
        assert_eq!(
            read_value(Measures::Number, None, "17 files\n"),
            Data::Number(17.0)
        );
        assert_eq!(read_value(Measures::Humidity, None, "55%"), Data::Number(55.0));
        assert_eq!(read_value(Measures::Energy, None, "1.25"), Data::Number(1250.0));
        assert_eq!(read_value(Measures::OnOff, None, "ON"), Data::Bool(true));
        assert_eq!(read_value(Measures::OnOff, None, "maybe"), Data::Null);
        assert_eq!(
            read_value(Measures::Text, None, "  all good\nmore"),
            Data::Text("all good".into())
        );
        let j = r#"{"data": {"temperature": 21.5, "list": [1, 2]}}"#;
        assert_eq!(
            read_value(Measures::Temperature, Some("data.temperature"), j),
            Data::Number(21.5)
        );
        assert_eq!(
            read_value(Measures::Number, Some("data.list.1"), j),
            Data::Number(2.0)
        );
        assert_eq!(read_value(Measures::Number, Some("data.none"), j), Data::Null);
        assert_eq!(read_value(Measures::Number, None, "nan"), Data::Null);
    }

    #[test]
    fn forms_read_what_they_ask() {
        let input = |v: Value| v.as_object().unwrap().clone();
        let (name, s) = read(
            Kind::Command,
            &input(json!({"name": "Wake the PC", "line": "/usr/bin/wakeonlan {input}"})),
        )
        .unwrap();
        assert_eq!(name, "Wake the PC");
        assert_eq!(s.time_s, TIME_S);
        assert!(read(Kind::Command, &input(json!({"name": "X", "line": "wakeonlan"}))).is_err());
        assert!(
            read(
                Kind::Command,
                &input(json!({"name": "X", "line": "/bin/x", "time_limit": 900}))
            )
            .is_err()
        );
        let (_, s) = read(Kind::Sensor, &input(json!({"name": "Disk", "line": "/usr/sbin/hddtemp /dev/sda", "measures": "temperature", "every": 300}))).unwrap();
        assert_eq!((s.measures, s.every_s), (Some(Measures::Temperature), Some(300)));
        let (_, s) = read(
            Kind::Switch,
            &input(json!({"name": "Fan", "on": "/usr/bin/fan on", "off": "/usr/bin/fan off"})),
        )
        .unwrap();
        assert!(s.state.is_none() && s.every_s.is_none());
        for k in [Kind::Command, Kind::Sensor, Kind::Switch] {
            let _ = form(k, &Map::new(), None);
        }
    }
}
