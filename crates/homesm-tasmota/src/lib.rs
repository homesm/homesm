//! homesm-tasmota: the Tasmota module (id `tasmota`), for ESP8266 and ESP32
//! devices running Tasmota: plugs, switches, lights, energy meters and
//! sensors.
//!
//! Each device gets a task. Commands go over Tasmota's HTTP API
//! (`/cm?cmnd=…`) and are confirmed by the state the device answers with.
//! Its state comes over MQTT when it uses the broker set in this module,
//! and is otherwise read over HTTP every 30 seconds. Devices are added by
//! address, or found with an mDNS question where their mDNS is on, and kept
//! in `devices.json` under ids made from their MAC addresses
//! (`docs/modules/tasmota.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod broker;
mod checks;
mod device;
mod http;
mod setup;
mod store;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Health, HealthState, ModuleInfo, Network, NetworkState, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::api::Profile;
use crate::broker::{FromBroker, ToBroker};
use crate::device::{FromDevice, Tasmota, ToDevice};
use crate::setup::{Event, Flow};
use crate::store::{Broker, Store, Stored};

/// Devices at most.
const MAX_DEVICES: usize = 100;
/// Commands and messages queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks, searches and the broker, at most.
const EVENTS: usize = 64;
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("tasmota", "Tasmota", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Tasmota device").purpose(purpose::ADD),
            SetupFlow::new("broker", "Set the MQTT broker"),
        ])
        .connects(&[connects::LAN])
        .brands(&["Tasmota", "Sonoff", "Athom", "Nous"])
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("tasmota");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = arg(&args, "--discovery-ms")
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let interval = arg(&args, "--poll-ms")
        .map(Duration::from_millis)
        .unwrap_or(device::POLL);
    // HomeSM's own broker's socket, which the core names with `--mqtt`.
    let socket = args
        .rest
        .iter()
        .position(|a| a == "--mqtt")
        .and_then(|i| args.rest.get(i + 1))
        .map(PathBuf::from);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, interval);
        m.mqtt_socket = socket;
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle {
    tx: mpsc::Sender<ToDevice>,
    task: JoinHandle<()>,
}

struct Module {
    /// HomeSM's own broker's socket on this machine, when the core named one.
    mqtt_socket: Option<PathBuf>,
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    interval: Duration,
    store: Store,
    broken: Option<String>,
    devices: HashMap<String, Handle>,
    device_tx: mpsc::Sender<FromDevice>,
    device_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    broker_tx: mpsc::Sender<FromBroker>,
    broker_rx: mpsc::Receiver<FromBroker>,
    /// The broker task and where to send it the devices' topics and control
    /// requests.
    broker: Option<(mpsc::Sender<ToBroker>, JoinHandle<()>)>,
    /// Whether the broker is connected, or why not; none while it starts.
    broker_state: Option<Result<(), String>>,
    flows: HashMap<String, Flow>,
    /// Devices that refuse their web password (one per device at most).
    locked: BTreeSet<String>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration, interval: Duration) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (device_tx, device_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        let (broker_tx, broker_rx) = mpsc::channel(EVENTS);
        Module {
            mqtt_socket: None,
            notifier,
            dir,
            discovery,
            interval,
            store,
            broken,
            devices: HashMap::new(),
            device_tx,
            device_rx,
            events_tx,
            events_rx,
            broker_tx,
            broker_rx,
            broker: None,
            broker_state: None,
            flows: HashMap::new(),
            locked: BTreeSet::new(),
        }
    }

    fn start(&mut self) {
        if let Some(b) = self.store.broker.clone() {
            self.start_broker(b);
        }
        for s in self.store.devices.clone() {
            self.spawn(&s);
        }
        self.watch();
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} Tasmota devices", self.devices.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if !self.locked.is_empty() {
            problems.push(format!(
                "{} refuse their web password; add them again with it",
                self.locked.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let mut networks = Vec::new();
        if self.store.broker.is_some() {
            let (state, detail) = match &self.broker_state {
                None => (NetworkState::Starting, None),
                Some(Ok(())) => (NetworkState::Running, None),
                Some(Err(e)) => (NetworkState::Failed, Some(e.clone())),
            };
            networks.push(Network::new("mqtt", state).detail(detail));
        }
        let degraded = !problems.is_empty() || matches!(self.broker_state, Some(Err(_)));
        self.notifier.health(
            Health::new(if degraded {
                HealthState::Degraded
            } else {
                HealthState::Ok
            })
            .detail((!problems.is_empty()).then(|| problems.join("; ")))
            .networks(networks),
        );
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let t = Tasmota::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            s.password.clone(),
            s.profile.clone(),
            self.notifier.clone(),
            self.device_tx.clone(),
        )
        .with_interval(self.interval);
        let task = tokio::spawn(t.run(rx));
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

    /// A device reports through the broker: the broker set here is the one
    /// it uses, and its topics are Tasmota's default ones.
    fn uses_broker(&self, p: &Profile) -> bool {
        self.store.broker.as_ref().is_some_and(|b| {
            let host = if b.home {
                // HomeSM's own broker: the device names this machine.
                homesm_modkit::lan::default_route_ipv4()
                    .map(|a| a.to_string())
                    .unwrap_or_default()
            } else {
                b.host.clone()
            };
            p.default_topics
                && !p.topic.is_empty()
                && !host.is_empty()
                && p.mqtt_host.eq_ignore_ascii_case(&host)
        })
    }

    fn start_broker(&mut self, b: Broker) {
        if let Some((_, task)) = self.broker.take() {
            task.abort();
        }
        self.broker_state = None;
        // A new broker's state replaces the old one's; what the old one said
        // after it was stopped is passed over.
        let (tx, rx) = mpsc::channel(EVENTS);
        self.broker_tx = tx;
        self.broker_rx = rx;
        self.broker = Some(broker::start(b, self.mqtt_socket.clone(), self.broker_tx.clone()));
    }

    /// Sets or removes the broker, and saves it.
    fn set_broker(&mut self, b: Option<Broker>) {
        self.store.broker = b.clone();
        self.save();
        match b {
            Some(b) => self.start_broker(b),
            None => {
                if let Some((_, task)) = self.broker.take() {
                    task.abort();
                }
                self.broker_state = None;
            }
        }
        self.watch();
        self.report_health();
    }

    /// Tells the broker which topics to follow, and each device where its
    /// state comes from.
    fn watch(&self) {
        let up = matches!(self.broker_state, Some(Ok(())));
        let mut topics = BTreeSet::new();
        for s in &self.store.devices {
            let uses = self.uses_broker(&s.profile);
            if uses {
                topics.insert(s.profile.topic.clone());
            }
            if let Some(h) = self.devices.get(&s.id) {
                let _ = h.tx.try_send(ToDevice::Pushed(uses && up));
            }
        }
        if let Some((tx, _)) = &self.broker {
            let _ = tx.try_send(ToBroker::Topics(topics));
        }
    }

    /// Where to send control requests: when HomeSM's own broker is the one
    /// set.
    fn home_broker(&self) -> Option<mpsc::Sender<ToBroker>> {
        self.store.broker.as_ref().filter(|b| b.home)?;
        self.broker.as_ref().map(|(tx, _)| tx.clone())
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
                Some(e) = self.device_rx.recv() => self.on_device(e),
                Some(e) = self.events_rx.recv() => self.event(e),
                Some(b) = self.broker_rx.recv() => self.on_broker(b),
            }
        }
        for h in self.devices.values() {
            let _ = h.tx.try_send(ToDevice::Stop);
        }
        for (_, h) in self.devices.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        if let Some((_, task)) = self.broker.take() {
            task.abort();
        }
        tracing::info!("stopped");
    }

    fn on_broker(&mut self, b: FromBroker) {
        match b {
            FromBroker::Up(state) => {
                let changed = self.broker_state.as_ref() != Some(&state);
                self.broker_state = Some(state);
                if changed {
                    self.watch();
                    self.report_health();
                }
            }
            FromBroker::Message { topic, payload } => {
                let Some((prefix, device, last)) = broker::split(&topic) else {
                    return;
                };
                for s in &self.store.devices {
                    if s.profile.topic == device
                        && self.uses_broker(&s.profile)
                        && let Some(h) = self.devices.get(&s.id)
                    {
                        let _ = h.tx.try_send(ToDevice::Mqtt {
                            prefix: prefix.to_owned(),
                            last: last.to_owned(),
                            payload: payload.clone(),
                        });
                    }
                }
            }
        }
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
                    if let Err(e) = h.tx.try_send(ToDevice::Command { params, reply })
                        && let ToDevice::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the device is busy")));
                    }
                }
            },
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the Tasmota module has no long operations",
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
        let h = self
            .devices
            .remove(id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))?;
        h.task.abort();
        // The account the module made it on HomeSM's own broker goes with it.
        if let Some(s) = self.store.devices.iter().find(|d| d.id == id)
            && let Some(tx) = self.home_broker()
        {
            let _ = tx.try_send(ToBroker::Control {
                body: broker::remove_account(&setup::account_name(&s.mac)),
                reply: None,
            });
        }
        self.store.devices.retain(|d| d.id != id);
        self.save();
        self.watch();
        if self.locked.remove(id) {
            self.report_health();
        }
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, e: FromDevice) {
        match e {
            FromDevice::Profile { id, profile } => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && s.profile != *profile
                {
                    s.profile = *profile;
                    self.save();
                    self.watch();
                }
            }
            FromDevice::Locked { id, locked } => {
                let changed = if locked && self.devices.contains_key(&id) {
                    self.locked.insert(id)
                } else {
                    self.locked.remove(&id)
                };
                if changed {
                    self.report_health();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_two_flows() {
        let i = info();
        assert_eq!(i.id, "tasmota");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, vec!["add", "broker"]);
    }
}
