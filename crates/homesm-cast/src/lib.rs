//! homesm-cast: the Google Cast module (id `cast`): Chromecasts, Google
//! and Nest speakers and displays, TVs with Cast built in, and the speaker
//! groups Cast offers (`docs/modules/cast.md`).
//!
//! Devices are found with an mDNS question for `_googlecast._tcp.local`,
//! or by asking one address the same question, and kept in `devices.json`
//! under ids made from their Cast ids (`store.rs`). Each device gets a task
//! (`device.rs`) that keeps one TLS connection to it open (`tls.rs`), with
//! the Cast channel's messages (`proto.rs`) and the status the device
//! pushes (`status.rs`). What a model is comes from `model.rs`.

#[cfg(test)]
mod broken_tests;
mod device;
mod found;
mod model;
mod proto;
mod status;
mod store;
mod tls;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Reply, Request, mdns};
use homesm_protocol::{
    Availability, Choice, CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow,
    SetupStartParams, SetupStep, SetupStepParams, Step, code, connects, purpose,
};
use rustls::ClientConfig;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::device::{FromDevice, Task, Timing, ToDevice};
use crate::found::{Found, SERVICE};
use crate::store::{Store, Stored};

/// Devices and speaker groups at most.
const MAX_DEVICES: usize = 32;
/// Commands queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks and searches, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for devices that cannot be reached, at most this often
/// (`--search-every-ms`).
const SEARCH_EVERY: Duration = Duration::from_secs(300);
/// Devices offered from one search, at most.
const MAX_FOUND: usize = 64;
/// The longest address `play_url` takes.
const MAX_PLAY_URL: usize = 1024;
/// The longest address a person enters.
const MAX_ADDRESS: usize = 253;
/// Where an entered address is asked (`--mdns-port`).
const MDNS_PORT: u16 = 5353;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("cast", "Google Cast", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Chromecast, a Google speaker or a speaker group")
                .purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["Google Nest", "Google Home", "Chromecast"])
}

/// The module's own options, after the kit's.
#[derive(Debug, Clone)]
struct Options {
    discovery: Duration,
    /// Where searches go: mDNS's group, or one address in tests.
    mdns_to: SocketAddr,
    /// The port an entered address is asked on.
    mdns_port: u16,
    heartbeat: Duration,
    search_every: Duration,
}

impl Options {
    fn parse(rest: &[String]) -> Options {
        let val = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        let ms = |name: &str, min: u64| {
            val(name)
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v >= min)
                .map(Duration::from_millis)
        };
        Options {
            discovery: ms("--discovery-ms", 50).unwrap_or(DISCOVERY),
            mdns_to: val("--mdns-to")
                .and_then(|v| v.parse().ok())
                .unwrap_or(mdns::GROUP),
            mdns_port: val("--mdns-port")
                .and_then(|v| v.parse().ok())
                .filter(|p| *p != 0)
                .unwrap_or(MDNS_PORT),
            heartbeat: ms("--heartbeat-ms", 100).unwrap_or(device::HEARTBEAT),
            search_every: ms("--search-every-ms", 100).unwrap_or(SEARCH_EVERY),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("cast");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::parse(&args.rest);
    let config = tls::client_config().map_err(std::io::Error::other)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, opts, config);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// Asks `to` (the group, or one device) for Cast devices.
async fn search(to: SocketAddr, wait: Duration) -> Vec<Found> {
    let answers = match mdns::discover_at(to, &[SERVICE], wait, found::pick).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    };
    let mut seen = HashSet::new();
    answers
        .into_iter()
        .flatten()
        .filter(|f| seen.insert(f.uuid.clone()))
        .take(MAX_FOUND)
        .collect()
}

/// The IPv4 address of an address a person entered.
async fn resolve(address: &str, port: u16) -> Option<Ipv4Addr> {
    if let Ok(ip) = address.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    let mut addrs = tokio::net::lookup_host((address, port)).await.ok()?;
    addrs.find_map(|a| match a.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    })
}

enum Event {
    /// What a search found; `flow` is the set-up conversation that asked,
    /// or none for a search for devices that cannot be reached.
    Found { flow: Option<String>, found: Vec<Found> },
}

#[derive(Debug, Clone)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Probing,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToDevice>,
    stop: Arc<Notify>,
    task: JoinHandle<()>,
    online: Arc<AtomicBool>,
    stored: Stored,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    config: Arc<ClientConfig>,
    store: Store,
    broken: Option<String>,
    devices: HashMap<String, Handle>,
    up_tx: mpsc::Sender<FromDevice>,
    up_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    last_search: Option<Instant>,
}

/// The id a person picked: `{"choice": id}`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

fn progress(text: &str) -> Step {
    Step::progress("Looking for Cast devices", Some(text.into()), 0.0)
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address, which the Google Home app shows in the device's information.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.40"
                }
            }
        }),
    )
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options, config: Arc<ClientConfig>) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            opts,
            config,
            store,
            broken,
            devices: HashMap::new(),
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            last_search: None,
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone().into_iter().take(MAX_DEVICES) {
            self.spawn(s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} devices", self.devices.len());
        self.notifier.health(self.health());
    }

    fn health(&self) -> Health {
        let (state, detail) = match &self.broken {
            Some(why) => (
                HealthState::Degraded,
                Some(format!("{why}; fix or remove the file, then restart the module")),
            ),
            None => (HealthState::Ok, None),
        };
        Health::new(state).detail(detail)
    }

    fn spawn(&mut self, s: Stored) {
        self.notifier.device(s.describe(Availability::Unknown));
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let online = Arc::new(AtomicBool::new(false));
        let task = Task::new(
            s.clone(),
            online.clone(),
            self.notifier.clone(),
            self.up_tx.clone(),
            self.config.clone(),
            Timing {
                heartbeat: self.opts.heartbeat,
            },
        );
        let stop = Arc::new(Notify::new());
        let task = tokio::spawn(task.run(rx, stop.clone()));
        self.devices.insert(
            s.id(),
            Handle {
                tx,
                stop,
                task,
                online,
                stored: s,
            },
        );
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
                Some(u) = self.up_rx.recv() => self.on_device(u),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.devices.values() {
            let _ = h.tx.try_send(ToDevice::Stop);
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        for (_, h) in self.devices.drain() {
            if tokio::time::timeout_at(deadline, h.task).await.is_err() {
                tracing::debug!("a device's task did not end in time");
            }
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the Cast module has no long operations",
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

    /// Checks a command at once and hands it to the device's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let h = self
            .devices
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        check(&h.stored, &p)?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        if !h.online.load(Ordering::Relaxed) {
            return Err(RpcError::new(code::NOT_READY, "the device cannot be reached"));
        }
        h.tx.try_send(ToDevice::Command {
            params: p,
            at: Instant::now(),
        })
        .map_err(|_| RpcError::new(code::BUSY, "the device is busy; try again"))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let h = self
            .devices
            .remove(id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))?;
        // Stopped at once, leaving what it has queued, so that nothing it
        // says follows its removal; it closes its connection on the way.
        h.stop.notify_one();
        let mut task = h.task;
        tokio::spawn(async move {
            if tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        });
        self.store.devices.retain(|d| d.id() != id);
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, u: FromDevice) {
        match u {
            FromDevice::Lost { id } => {
                if !self.devices.contains_key(&id) {
                    return;
                }
                let due = self
                    .last_search
                    .is_none_or(|t| t.elapsed() >= self.opts.search_every);
                if due {
                    self.last_search = Some(Instant::now());
                    tracing::info!("asking the network where {id} went");
                    let (tx, to, wait) = (self.events_tx.clone(), self.opts.mdns_to, self.opts.discovery);
                    tokio::spawn(async move {
                        let found = search(to, wait).await;
                        let _ = tx.send(Event::Found { flow: None, found }).await;
                    });
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow, found } => {
                self.follow(&found);
                let Some(flow) = flow else { return };
                let Some(f) = self.flows.get(&flow) else { return };
                if !matches!(f.state, FlowState::Searching | FlowState::Probing) {
                    return;
                }
                let probing = matches!(f.state, FlowState::Probing);
                let step = if probing && found.len() == 1 {
                    self.flows.remove(&flow);
                    self.add(found)
                } else if probing && found.is_empty() {
                    self.set_state(&flow, FlowState::Address);
                    address_step(Some("No Cast device answered at that address.".into()))
                } else {
                    let step = self.pick_step(&found, None);
                    self.set_state(&flow, FlowState::Pick(found));
                    step
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// Gives the devices that answered a search their new address, name or
    /// model; one that cannot be reached is tried again at once.
    fn follow(&mut self, found: &[Found]) {
        let mut changed = false;
        for f in found {
            let Some(h) = self.devices.get_mut(&f.device_id()) else {
                continue;
            };
            let new = Stored::from(f);
            if new == h.stored && h.online.load(Ordering::Relaxed) {
                continue;
            }
            let _ = h.tx.try_send(ToDevice::Seen(new.clone()));
            if new == h.stored {
                continue;
            }
            h.stored = new.clone();
            if let Some(s) = self.store.devices.iter_mut().find(|s| s.uuid == new.uuid) {
                *s = new;
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    /// Adds devices; one already here has been given what was found.
    fn add(&mut self, found: Vec<Found>) -> Step {
        let mut added = Vec::new();
        let mut here = Vec::new();
        let mut full = false;
        for f in found {
            if self.devices.contains_key(&f.device_id()) {
                here.push(f.name.clone());
                continue;
            }
            if self.devices.len() >= MAX_DEVICES {
                full = true;
                continue;
            }
            let s = Stored::from(&f);
            self.store.devices.push(s.clone());
            tracing::info!("added {} at {}:{}", s.id(), s.host, s.port);
            self.spawn(s);
            added.push(f.name);
        }
        self.save();
        if full && added.is_empty() {
            return Step::error(
                "No more devices",
                Some(format!("This module serves at most {MAX_DEVICES} devices.")),
            );
        }
        match (added.as_slice(), here.as_slice()) {
            ([], [one]) => Step::done(format!("{one} is already here"), None),
            ([], _) => Step::done("They are already here", None),
            ([one], _) => Step::done(format!("Added {one}"), None),
            (many, _) => Step::done(format!("Added {} devices", many.len()), Some(many.join(", "))),
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let here = if self.devices.contains_key(&f.device_id()) {
                    ", already added"
                } else {
                    ""
                };
                let what = if Stored::from(f).group() {
                    "Speaker group".to_owned()
                } else if f.model.is_empty() {
                    "Cast device".to_owned()
                } else {
                    f.model.clone()
                };
                Choice::new(f.device_id(), f.name.clone()).text(format!("{what}, {}{here}", f.host))
            })
            .collect();
        let new = found
            .iter()
            .filter(|f| !self.devices.contains_key(&f.device_id()))
            .count();
        if new > 1 {
            choices.push(Choice::new("all", format!("All {new} new ones")));
        }
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No Cast device answered on this network.".to_owned(),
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

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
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
        let (tx, to, wait) = (self.events_tx.clone(), self.opts.mdns_to, self.opts.discovery);
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let found = search(to, wait).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(flow),
                    found,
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
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) if c == "all" => {
                    self.flows.remove(&flow_id);
                    let new: Vec<Found> = found
                        .into_iter()
                        .filter(|f| !self.devices.contains_key(&f.device_id()))
                        .collect();
                    self.add(new)
                }
                Some(c) => match found.iter().find(|f| f.device_id() == c) {
                    Some(f) => {
                        let f = f.clone();
                        self.flows.remove(&flow_id);
                        self.add(vec![f])
                    }
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => {
                let address = p
                    .input
                    .get("address")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|a| !a.is_empty() && a.len() <= MAX_ADDRESS && !a.contains(char::is_whitespace))
                    .map(str::to_owned);
                match address {
                    None => address_step(Some("An address such as 192.168.1.40 is needed.".into())),
                    Some(a) => {
                        self.set_state(&flow_id, FlowState::Probing);
                        let (tx, port, wait) = (
                            self.events_tx.clone(),
                            self.opts.mdns_port,
                            self.opts.discovery.min(Duration::from_secs(2)),
                        );
                        let flow = flow_id.clone();
                        tokio::spawn(async move {
                            let found = match resolve(&a, port).await {
                                Some(ip) => search(SocketAddr::new(IpAddr::V4(ip), port), wait).await,
                                None => Vec::new(),
                            };
                            let _ = tx
                                .send(Event::Found {
                                    flow: Some(flow),
                                    found,
                                })
                                .await;
                        });
                        progress("Asking the device.")
                    }
                }
            }
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }
}

impl Drop for Module {
    /// The devices' tasks end with the module.
    fn drop(&mut self) {
        for h in self.devices.values() {
            h.task.abort();
        }
    }
}

/// Checks a command against what the device can do: 1002 for a command it
/// does not have, 1003 for arguments that are missing, unknown, of the
/// wrong type or out of range.
fn check(s: &Stored, c: &CommandParams) -> Result<(), RpcError> {
    let unsupported = |m: String| Err(RpcError::new(code::UNSUPPORTED_COMMAND, m));
    let invalid = |arg: &str, m: String| {
        Err(RpcError::new(code::INVALID_ARGUMENTS, m).with_data(json!({ "argument": arg })))
    };
    if c.part != "main" {
        return unsupported(format!("the device has no part {}", c.part));
    }
    if !s.parts()[0]
        .capabilities
        .iter()
        .any(|x| x.capability == c.capability)
    {
        return unsupported(format!("the device has no capability {}", c.capability));
    }
    let needs: &[&str] = match (c.capability.as_str(), c.command.as_str()) {
        ("media_playback", "play" | "pause" | "stop" | "next" | "previous") => &[],
        ("media_playback", "play_url") => &["url"],
        ("volume", "set_volume") => &["volume"],
        ("volume", "mute") => &["muted"],
        ("onoff", "turn_on" | "turn_off" | "toggle") => &[],
        (cap, cmd) => return unsupported(format!("{cap} has no command {cmd} here")),
    };
    for name in c.args.keys() {
        if !needs.contains(&name.as_str()) {
            return invalid(name, format!("{} has no argument {name}", c.command));
        }
    }
    for name in needs {
        let v = c.args.get(*name).filter(|v| !v.is_null());
        match (*name, v) {
            (n, None) => return invalid(n, format!("{} needs the argument {n}", c.command)),
            ("url", Some(Data::Text(u))) => {
                let ok = (u.starts_with("http://") || u.starts_with("https://"))
                    && u.len() <= MAX_PLAY_URL
                    && !u.contains(char::is_whitespace);
                if !ok {
                    return invalid(
                        "url",
                        format!("url is an http or https address of at most {MAX_PLAY_URL} characters"),
                    );
                }
            }
            ("volume", Some(Data::Number(n))) if n.is_finite() && (0.0..=100.0).contains(n) => {}
            ("volume", Some(_)) => return invalid("volume", "volume is a number from 0 to 100".into()),
            ("muted", Some(Data::Bool(_))) => {}
            (n, Some(_)) => return invalid(n, format!("{n} has the wrong type")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "cast");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn options_are_read() {
        let o = Options::parse(&[
            "--discovery-ms".into(),
            "300".into(),
            "--mdns-to".into(),
            "127.0.0.1:45353".into(),
            "--heartbeat-ms".into(),
            "20".into(),
            "--search-every-ms".into(),
            "500".into(),
        ]);
        assert_eq!(o.discovery, Duration::from_millis(300));
        assert_eq!(o.mdns_to.port(), 45353);
        assert_eq!(
            o.heartbeat,
            device::HEARTBEAT,
            "too short a heartbeat is not taken"
        );
        assert_eq!(o.search_every, Duration::from_millis(500));
        let d = Options::parse(&[]);
        assert_eq!(d.mdns_to, mdns::GROUP);
        assert_eq!(d.mdns_port, 5353);
        assert_eq!(d.heartbeat, Duration::from_secs(10));
        assert_eq!(d.search_every, Duration::from_secs(300));
    }

    fn stored(model: &str, ca: u32) -> Stored {
        Stored {
            uuid: "8d4d1e1b6b7a4f1d8b7d1a0bcd123456".into(),
            name: "Living Room TV".into(),
            model: model.into(),
            host: "192.168.1.40".into(),
            port: 8009,
            ca: Some(ca),
        }
    }

    fn cmd(cap: &str, command: &str, args: &[(&str, Data)]) -> CommandParams {
        CommandParams::new(
            "op",
            "cast_8d4d1e1b6b7a4f1d8b7d1a0bcd123456",
            "main",
            cap,
            command,
        )
        .args(
            args.iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect::<BTreeMap<_, _>>(),
        )
        .cause(homesm_base::Cause::new(homesm_base::CauseBy::Person, "p"))
    }

    #[test]
    fn commands_are_checked() {
        let tv = stored("Chromecast", 4101);
        assert!(check(&tv, &cmd("media_playback", "pause", &[])).is_ok());
        assert!(check(&tv, &cmd("onoff", "toggle", &[])).is_ok());
        assert!(
            check(
                &tv,
                &cmd("volume", "set_volume", &[("volume", Data::Number(30.0))])
            )
            .is_ok()
        );
        assert!(check(&tv, &cmd("volume", "mute", &[("muted", Data::Bool(true))])).is_ok());
        let url = Data::Text("https://radio.example.org/live".into());
        assert!(check(&tv, &cmd("media_playback", "play_url", &[("url", url)])).is_ok());
        let code_of = |s: &Stored, c: CommandParams| check(s, &c).unwrap_err().code;
        let mini = stored("Google Nest Mini", 2052);
        assert_eq!(
            code_of(&mini, cmd("onoff", "turn_on", &[])),
            1002,
            "a speaker has no onoff"
        );
        assert_eq!(code_of(&tv, cmd("media_playback", "seek", &[])), 1002);
        let mut other = cmd("media_playback", "play", &[]);
        other.part = "second".into();
        assert_eq!(code_of(&tv, other), 1002);
        assert_eq!(
            code_of(
                &tv,
                cmd("volume", "set_volume", &[("volume", Data::Number(150.0))])
            ),
            1003
        );
        assert_eq!(code_of(&tv, cmd("volume", "set_volume", &[])), 1003);
        assert_eq!(
            code_of(&tv, cmd("volume", "mute", &[("muted", Data::Number(1.0))])),
            1003
        );
        assert_eq!(
            code_of(&tv, cmd("media_playback", "play", &[("x", Data::Bool(true))])),
            1003
        );
        let ftp = Data::Text("ftp://x/y".into());
        assert_eq!(
            code_of(&tv, cmd("media_playback", "play_url", &[("url", ftp)])),
            1003
        );
        let long = Data::Text(format!("http://x/{}", "a".repeat(MAX_PLAY_URL)));
        assert_eq!(
            code_of(&tv, cmd("media_playback", "play_url", &[("url", long)])),
            1003
        );
    }
}
