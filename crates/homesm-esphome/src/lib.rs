//! homesm-esphome: the ESPHome module (id `esphome`).
//!
//! Each device gets a task that keeps a session of ESPHome's native API open
//! on TCP port 6053, plain or encrypted (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`
//! with the device's key): the device pushes every state change, commands go
//! out on the same connection and are confirmed by the state that comes
//! back. The protobuf messages and the Noise handshake are written here from
//! their definitions. Devices are found with an mDNS question or added by
//! address, and kept in `devices.json` under ids made from their MAC
//! addresses (`docs/modules/esphome.md`).

// `checks`, `conn` and `proto` are also the hub module's way to the hub's
// own ESPHome firmware (`docs/modules/hub.md`); `fake` is its tests' device.
// The Bluetooth module reaches ESPHome's Bluetooth proxies with `conn`,
// `proto`, `bluetooth` and `mdns` (`docs/modules/bluetooth.md`).
pub mod bluetooth;
#[cfg(test)]
mod broken_tests;
pub mod checks;
pub mod conn;
mod controls;
mod device;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
mod map;
pub mod mdns;
mod noise;
pub mod proto;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Choice, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::device::{Dev, FromDevice, Secrets, ToDevice};
use crate::map::{Layout, Profile};
use crate::mdns::Found;
use crate::proto::{DeviceInfo, Entity};
use crate::store::{Store, Stored};

/// Devices at most.
const MAX_DEVICES: usize = 64;
/// Commands queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks and searches to the module, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for devices that went missing, at most this often.
const SEARCH_EVERY: Duration = Duration::from_secs(300);
/// Trying a device in the set-up flow, at most: the answer to a step must
/// come within the protocol's 5 s.
const PROBE: Duration = Duration::from_millis(4500);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("esphome", "ESPHome", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add an ESPHome device").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["ESPHome", "Athom", "Apollo Automation", "M5Stack"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("esphome");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = args
        .rest
        .iter()
        .position(|a| a == "--discovery-ms")
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// The key as a person pastes it: 32 bytes in base64.
fn parse_key(text: &str) -> Result<[u8; 32], String> {
    let bytes = BASE64_STANDARD
        .decode(text.trim())
        .map_err(|_| "The key is not base64.".to_owned())?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| "The key is 44 characters, ending in =, as in the device's YAML file.".to_owned())
}

fn secrets_of(s: &Stored) -> Secrets {
    let key = s.key.as_deref().and_then(|k| match parse_key(k) {
        Ok(k) => Some(k),
        Err(why) => {
            tracing::warn!("{}: its stored key is unusable: {why}", s.id);
            None
        }
    });
    Secrets {
        key,
        password: s.password.clone().unwrap_or_default(),
        code: s.alarm_code.clone(),
    }
}

enum Event {
    Found {
        flow: Option<String>,
        devices: Vec<Found>,
    },
    Probed {
        flow: String,
        attempt: Attempt,
        result: Box<Result<(DeviceInfo, Vec<Entity>), conn::Error>>,
        reply: Reply<SetupStep>,
    },
}

/// What a person entered in the form.
#[derive(Debug, Clone)]
struct Attempt {
    host: String,
    key: Option<String>,
    password: Option<String>,
    /// An alarm panel's code.
    code: Option<String>,
}

#[derive(Debug, Clone)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    /// The form, with the address and what the search said about it.
    Form {
        host: Option<String>,
        encrypted: Option<bool>,
    },
    Probing,
    /// The device answered and has an alarm panel that wants a code.
    Code(Box<(Attempt, DeviceInfo, Vec<Entity>)>),
    /// After an error step: any answer goes back to the form.
    Failed {
        host: Option<String>,
        encrypted: Option<bool>,
    },
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToDevice>,
    task: JoinHandle<()>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    store: Store,
    broken: Option<String>,
    /// At most [`MAX_DEVICES`].
    devices: HashMap<String, Handle>,
    dev_tx: mpsc::Sender<FromDevice>,
    dev_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Devices that went missing since the last search; at most the devices.
    lost: HashSet<String>,
    last_search: Option<Instant>,
}

async fn search(wait: Duration) -> Vec<Found> {
    match mdns::discover(wait).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    }
}

/// Connects, reads what the device is, and says goodbye.
async fn probe(a: &Attempt) -> Result<(DeviceInfo, Vec<Entity>), conn::Error> {
    let key = match &a.key {
        Some(k) => Some(parse_key(k).map_err(|_| conn::Error::WrongKey)?),
        None => None,
    };
    let s = conn::establish(a.host.clone(), key, a.password.clone().unwrap_or_default(), PROBE).await?;
    s.conn.close().await;
    Ok((s.info, s.entities))
}

fn progress(text: &str) -> Step {
    Step::progress("Looking for ESPHome devices", Some(text.into()), 0.0)
}

fn form_step(host: Option<&str>, encrypted: Option<bool>, text: Option<String>) -> Step {
    let text = text.unwrap_or_else(|| {
        match encrypted {
            Some(true) => {
                "This device uses encryption: enter the key from its YAML file, under api: encryption: key."
            }
            Some(false) => "This device says it uses no encryption: leave the key empty.",
            None => "The device's address, and its encryption key if it uses one.",
        }
        .into()
    });
    let mut address = json!({
        "type": "string", "title": "Address", "minLength": 1, "maxLength": 259,
        "description": "Such as 192.168.1.50 or kitchen-plug.local; with :port when it is not 6053"
    });
    if let Some(h) = host {
        address["default"] = json!(h.strip_suffix(":6053").unwrap_or(h));
    }
    Step::form(
        "The device's address and key",
        Some(text),
        json!({
            "type": "object",
            "required": ["address"],
            "order": ["address", "key", "password"],
            "properties": {
                "address": address,
                "key": {
                    "type": "string", "title": "Encryption key", "format": "password", "maxLength": 64,
                    "description": "From the device's YAML file, under api: encryption: key; empty for a device without encryption"
                },
                "password": {
                    "type": "string", "title": "API password", "format": "password", "maxLength": 128,
                    "description": "Only for an older device set up with an API password"
                }
            }
        }),
    )
}

/// The step that asks for an alarm panel's code.
fn code_step() -> Step {
    Step::form(
        "The alarm's code",
        Some(
            "The device has an alarm panel that asks for a code to arm or disarm. Enter it so that HomeSM can; leave it empty to arm and disarm at the panel only."
                .into(),
        ),
        json!({
            "type": "object",
            "order": ["code"],
            "properties": {
                "code": {
                    "type": "string", "title": "Alarm code", "format": "password", "maxLength": 32,
                    "description": "The code the alarm panel asks for"
                }
            }
        }),
    )
}

/// An error step for a failed attempt, in words a person can act on.
fn failure(e: &conn::Error, a: &Attempt) -> Step {
    let host = &a.host;
    let (title, text) = match e {
        conn::Error::Unreachable(why) => (
            "The device cannot be reached",
            format!(
                "Nothing answered at {host} ({why}). Check the address, and that the device is on and on this network."
            ),
        ),
        conn::Error::NeedsKey => (
            "An encryption key is needed",
            "This device uses encryption. Enter the key from its YAML file, under api: encryption: key.".into(),
        ),
        conn::Error::NotEncrypted => (
            "This device has no encryption",
            "The device does not use encryption. Leave the key empty.".into(),
        ),
        conn::Error::WrongKey => (
            "Wrong encryption key",
            "The device refused the key. Copy it again from the device's YAML file, under api: encryption: key."
                .into(),
        ),
        conn::Error::WrongPassword => (
            "Wrong API password",
            "The device refused the API password, or needs one. Enter the password from its YAML file, under api: password."
                .into(),
        ),
        conn::Error::PasswordsGone => (
            "API passwords are gone",
            "This device no longer uses API passwords; use its encryption key. Leave the password empty and enter the key from its YAML file, under api: encryption: key."
                .into(),
        ),
        conn::Error::Closed if a.key.is_some() => (
            "The device closed the connection",
            "It ended the connection during the encrypted handshake. If it does not use encryption, leave the key empty."
                .into(),
        ),
        conn::Error::Closed => (
            "The device closed the connection",
            "It ended the connection before it answered. If it uses encryption, enter its key.".into(),
        ),
        conn::Error::TimedOut => (
            "The device did not answer",
            format!("{host} took too long to answer. Check that it is on, and try again."),
        ),
        conn::Error::Handshake(why) => (
            "The encrypted connection failed",
            format!("The device ended the handshake: {why}."),
        ),
        conn::Error::Protocol(why) => (
            "Not an ESPHome device",
            format!("{host} answered, but not with ESPHome's native API ({why})."),
        ),
    };
    Step::error(title, Some(text))
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`, or a single
/// text field.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    for k in ["choice", "id", "value"] {
        if let Some(s) = input.get(k).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    let mut texts = input.values().filter_map(Value::as_str);
    match (texts.next(), texts.next()) {
        (Some(s), None) => Some(s.to_owned()),
        _ => None,
    }
}

/// A field of a form, trimmed; `None` when empty.
fn field(input: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    input
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The choice id of a found device.
fn found_id(f: &Found, i: usize) -> String {
    match &f.mac {
        Some(mac) => map::device_id(mac),
        None => format!("found_{i}"),
    }
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (dev_tx, dev_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            store,
            broken,
            devices: HashMap::new(),
            dev_tx,
            dev_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            lost: HashSet::new(),
            last_search: None,
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone().iter().take(MAX_DEVICES) {
            self.spawn(s);
        }
        let health = match &self.broken {
            Some(why) => Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module")),
            None => Health::ok(),
        };
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} ESPHome devices", self.devices.len());
        self.notifier.health(health);
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let dev = Dev::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            secrets_of(s),
            s.profile.clone(),
            self.notifier.clone(),
            self.dev_tx.clone(),
        );
        let task = tokio::spawn(dev.run(rx));
        self.devices.insert(s.id.clone(), Handle { tx, task });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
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
                Some(e) = self.dev_rx.recv() => self.on_device(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.devices.values() {
            let _ = h.tx.try_send(ToDevice::Stop);
        }
        for (_, h) in self.devices.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => match self.devices.get(&params.device) {
                None => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        format!("no device {}", params.device),
                    )));
                }
                Some(h) => {
                    if let Err(e) = h.tx.try_send(ToDevice::Command {
                        params: Box::new(params),
                        reply,
                    }) && let ToDevice::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the device is busy")));
                    }
                }
            },
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the ESPHome module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => self.setup_step(params, reply),
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .and_then(|b| {
                        // The copy holds keys too: readable by this user only.
                        for f in &b.files {
                            store::restrict(&folder.join(&f.path))?;
                        }
                        Ok(b)
                    })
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
        let h = self
            .devices
            .remove(id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))?;
        // Stopped at once, so that nothing it says follows its removal.
        h.task.abort();
        self.store.devices.retain(|d| d.id != id);
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, e: FromDevice) {
        match e {
            FromDevice::Profile { id, host, profile } => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && (s.profile != *profile || s.host != host)
                {
                    s.profile = *profile;
                    s.host = host;
                    self.save();
                }
            }
            FromDevice::Lost { id } => {
                self.lost.insert(id);
                let due = self.last_search.is_none_or(|t| t.elapsed() >= SEARCH_EVERY);
                if due {
                    self.last_search = Some(Instant::now());
                    let tx = self.events_tx.clone();
                    let wait = self.discovery;
                    tokio::spawn(async move {
                        let devices = search(wait).await;
                        let _ = tx.send(Event::Found { flow: None, devices }).await;
                    });
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow: None, devices } => {
                let mut moved = false;
                for f in devices {
                    let Some(mac) = &f.mac else {
                        continue;
                    };
                    let id = map::device_id(mac);
                    if !self.lost.contains(&id) {
                        continue;
                    }
                    if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                        && s.host != f.host
                    {
                        s.host = f.host.clone();
                        moved = true;
                        let secrets = secrets_of(s);
                        if let Some(h) = self.devices.get(&id) {
                            let _ = h.tx.try_send(ToDevice::Settings {
                                host: f.host.clone(),
                                secrets,
                            });
                        }
                    }
                }
                self.lost.clear();
                if moved {
                    self.save();
                }
            }
            Event::Found {
                flow: Some(flow_id),
                devices,
            } => {
                let Some(flow) = self.flows.get(&flow_id) else {
                    return;
                };
                if !matches!(flow.state, FlowState::Searching) {
                    return;
                }
                let step = self.pick_step(&devices, None);
                self.set_state(&flow_id, FlowState::Pick(devices));
                self.notifier.setup_updated(SetupStep::new(flow_id, step));
            }
            Event::Probed {
                flow,
                attempt,
                result,
                reply,
            } => {
                let step = match *result {
                    Ok((info, entities)) if controls::wants_code(&entities) => {
                        self.set_state(&flow, FlowState::Code(Box::new((attempt, info, entities))));
                        code_step()
                    }
                    Ok((info, entities)) => self.finish(&flow, &attempt, &info, entities),
                    Err(e) => {
                        self.set_state(
                            &flow,
                            FlowState::Failed {
                                host: Some(attempt.host.clone()),
                                encrypted: None,
                            },
                        );
                        failure(&e, &attempt)
                    }
                };
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
        }
    }

    /// Adds the device and ends the conversation, or goes back to the form
    /// after an error.
    fn finish(&mut self, flow: &str, a: &Attempt, info: &DeviceInfo, entities: Vec<Entity>) -> Step {
        let step = self.add(a, info, entities);
        if step.kind == homesm_protocol::StepKind::Done {
            self.flows.remove(flow);
        } else {
            self.set_state(
                flow,
                FlowState::Failed {
                    host: Some(a.host.clone()),
                    encrypted: None,
                },
            );
        }
        step
    }

    /// Adds a device, or gives a device already here its new address and
    /// secrets.
    fn add(&mut self, a: &Attempt, info: &DeviceInfo, entities: Vec<Entity>) -> Step {
        let Some(mac) = map::normalize_mac(&info.mac_address) else {
            return Step::error(
                "The device did not say who it is",
                Some("It gave no MAC address, which this module needs to know it again.".into()),
            );
        };
        let id = map::device_id(&mac);
        let profile = Profile::from_session(info, entities);
        let name = profile.display_name().to_owned();
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            s.host = a.host.clone();
            s.key = a.key.clone();
            s.password = a.password.clone();
            s.alarm_code = a.code.clone();
            let secrets = secrets_of(s);
            if let Some(h) = self.devices.get(&id) {
                let _ = h.tx.try_send(ToDevice::Settings {
                    host: a.host.clone(),
                    secrets,
                });
            }
            self.save();
            return Step::done(
                format!("{name} is already here"),
                Some(format!("Its address is {} now.", a.host)),
            );
        }
        if self.devices.len() >= MAX_DEVICES {
            return Step::error(
                "No more devices",
                Some(format!("This module serves at most {MAX_DEVICES} devices.")),
            );
        }
        let (profile, layout) = map::relayout(profile, &Layout::default());
        let parts = layout.parts.len();
        if parts == 0 {
            return Step::error(
                "Nothing to show",
                Some(format!(
                    "{name} has nothing that this module can show or control."
                )),
            );
        }
        let s = Stored {
            id: id.clone(),
            mac,
            host: a.host.clone(),
            key: a.key.clone(),
            password: a.password.clone(),
            alarm_code: a.code.clone(),
            profile,
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn(&s);
        tracing::info!("added {id} at {}", a.host);
        let what = if parts == 1 {
            "One part".to_owned()
        } else {
            format!("{parts} parts")
        };
        Step::done(format!("Added {name}"), Some(format!("{what} at {}.", a.host)))
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let id = found_id(f, i);
                let mut notes = vec![f.host.trim_end_matches(":6053").to_owned()];
                if f.encrypted {
                    notes.push("encrypted".into());
                }
                if self.devices.contains_key(&id) {
                    notes.push("already added".into());
                }
                Choice::new(id, f.friendly_name.clone().unwrap_or_else(|| f.name.clone()))
                    .text(notes.join(", "))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No ESPHome device answered on this network.".to_owned(),
                1 => "One device answered.".to_owned(),
                n => format!("{n} devices answered."),
            })
        });
        Step::choice("Which device?", text, choices)
    }

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of devices cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let id = flow_id.clone();
        tokio::spawn(async move {
            let devices = search(wait).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(id),
                    devices,
                })
                .await;
        });
        Ok(SetupStep::new(
            flow_id,
            progress("Asking the network for a few seconds."),
        ))
    }

    fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            let _ = reply.send(Ok(SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            )));
            return;
        };
        let step = match flow.state.clone() {
            FlowState::Searching => progress("Still looking."),
            FlowState::Probing => progress("Asking the device."),
            FlowState::Code(b) => {
                let (mut attempt, info, entities) = *b;
                attempt.code = field(&p.input, "code");
                self.finish(&flow_id, &attempt, &info, entities)
            }
            FlowState::Failed { host, encrypted } => {
                self.set_state(
                    &flow_id,
                    FlowState::Form {
                        host: host.clone(),
                        encrypted,
                    },
                );
                form_step(host.as_deref(), encrypted, None)
            }
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(
                        &flow_id,
                        FlowState::Form {
                            host: None,
                            encrypted: None,
                        },
                    );
                    form_step(None, None, None)
                }
                Some(c) => match found.iter().enumerate().find(|(i, f)| found_id(f, *i) == c) {
                    Some((_, f)) => {
                        self.set_state(
                            &flow_id,
                            FlowState::Form {
                                host: Some(f.host.clone()),
                                encrypted: Some(f.encrypted),
                            },
                        );
                        form_step(Some(&f.host), Some(f.encrypted), None)
                    }
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Form { host, encrypted } => {
                let address = field(&p.input, "address").or(host.clone());
                let key = field(&p.input, "key");
                let password = field(&p.input, "password");
                let again = |text: &str| form_step(host.as_deref(), encrypted, Some(text.into()));
                match address {
                    None => again("An address such as 192.168.1.50 is needed."),
                    Some(a) if !conn::valid_host(&a) => again(
                        "That is not an address: a name or an IP address, with :port when it is not 6053.",
                    ),
                    Some(a) => match key.as_deref().map(parse_key) {
                        Some(Err(why)) => again(&why),
                        _ => {
                            let attempt = Attempt {
                                host: a,
                                key,
                                password,
                                code: None,
                            };
                            self.set_state(&flow_id, FlowState::Probing);
                            let tx = self.events_tx.clone();
                            tokio::spawn(async move {
                                let result = Box::new(probe(&attempt).await);
                                let _ = tx
                                    .send(Event::Probed {
                                        flow: flow_id,
                                        attempt,
                                        result,
                                        reply,
                                    })
                                    .await;
                            });
                            return;
                        }
                    },
                }
            }
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// A search for a device that cannot be reached runs every few minutes
    /// as long as it is away: it writes only the address of one that moved.
    #[tokio::test]
    async fn a_search_writes_the_store_only_for_a_device_that_moved() {
        let dir = std::env::temp_dir().join(format!("homesm-esphome-moved-{}", homesm_base::ids::random(8)));
        let (notifier, _requests, _runner) = homesm_modkit::start(info());
        let mut m = Module::new(dir.clone(), notifier, Duration::from_secs(1));
        let id = "esphome_aabbccddeeff".to_owned();
        m.store.devices.push(Stored {
            id: id.clone(),
            mac: "aabbccddeeff".into(),
            host: "192.0.2.1".into(),
            key: None,
            password: None,
            alarm_code: None,
            profile: Default::default(),
        });
        let found = |host: &str| Event::Found {
            flow: None,
            devices: vec![Found {
                host: host.into(),
                name: "plug".into(),
                friendly_name: None,
                mac: Some("aabbccddeeff".into()),
                encrypted: false,
            }],
        };
        m.lost.insert(id.clone());
        m.event(found("192.0.2.1"));
        assert!(!dir.join(store::FILE).exists(), "nothing changed");
        m.lost.insert(id);
        m.event(found("192.0.2.2"));
        assert_eq!(store::load(&dir).unwrap().devices[0].host, "192.0.2.2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "esphome");
        assert_eq!(i.name, "ESPHome");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn keys_are_read() {
        let k = parse_key(fake::KEY_BASE64).unwrap();
        assert_eq!(Some(k), fake::Setup::encrypted().key);
        assert!(parse_key("not base64!").is_err());
        assert!(parse_key("AQID").unwrap_err().contains("44 characters"));
    }

    #[test]
    fn choices_are_read() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(
            picked(&m(json!({"choice": "address"}))).as_deref(),
            Some("address")
        );
        assert_eq!(picked(&m(json!({}))), None);
        assert_eq!(field(&m(json!({"key": "  "})), "key"), None);
    }

    #[test]
    fn errors_are_plain_words() {
        let a = Attempt {
            host: "192.168.1.50".into(),
            key: Some("k".into()),
            password: None,
            code: None,
        };
        let s = failure(&conn::Error::WrongKey, &a);
        assert_eq!(s.kind, homesm_protocol::StepKind::Error);
        assert_eq!(s.title, "Wrong encryption key");
        let s = failure(&conn::Error::Unreachable("refused".into()), &a);
        assert!(s.text.unwrap().contains("192.168.1.50"));
    }
}
