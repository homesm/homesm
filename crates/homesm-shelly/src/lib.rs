//! homesm-shelly: the Shelly module (id `shelly`), for devices of the second
//! generation and later (Plus, Pro, Gen3, Gen4) over their local RPC, and
//! for the first generation over its HTTP API and CoIoT.
//!
//! Each device of the second generation and later gets a task that keeps
//! its RPC WebSocket open: the device pushes changes of its status and its
//! input events on it, and commands go out on the same connection and are
//! confirmed by the status that comes back. A first-generation device
//! pushes its changes by CoIoT to a socket the module listens on, and takes
//! commands as HTTP requests. Devices are found with an mDNS question or
//! added by address, and kept in `devices.json` under ids made from their
//! MAC addresses; what a protected device needs to log in is kept in
//! `secrets.json` (`docs/modules/shelly.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod checks;
mod coiot;
mod device;
mod device1;
mod gen1;
mod http;
mod mdns;
mod probe;
mod rpc;
mod setup;
mod store;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::device::{FromDevice, Shelly, ToDevice};
use crate::device1::Shelly1;
use crate::setup::{Event, Flow};
use crate::store::{Secrets, Store, Stored};

/// Devices at most.
const MAX_DEVICES: usize = 128;
/// Commands queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks and from searches to the module, at most.
const EVENTS: usize = 64;
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for devices that went missing, at most this often.
const SEARCH_EVERY: Duration = Duration::from_secs(300);
/// CoIoT reports waiting for the module, at most; more are dropped, and
/// the devices report again within their periods.
const REPORTS: usize = 64;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("shelly", "Shelly", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Shelly device").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["Shelly"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("shelly");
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
    let coiot_port = args
        .rest
        .iter()
        .position(|a| a == "--coiot-port")
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(coiot::PORT);
    let floor = args
        .rest
        .iter()
        .position(|a| a == "--silence-ms")
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(device1::MIN_SILENCE);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, coiot_port);
        m.floor = floor;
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
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    devices: HashMap<String, Handle>,
    device_tx: mpsc::Sender<FromDevice>,
    device_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Devices not reached several times in a row (at most one per device).
    lost: HashSet<String>,
    last_search: Option<Instant>,
    /// Devices that ask for a password this module does not have or that
    /// they refuse (at most one per device).
    locked: BTreeSet<String>,
    /// The CoIoT port, and whether the module listens on it: from the
    /// first first-generation device on.
    coiot_port: u16,
    /// The shortest silence that makes a first-generation device offline.
    floor: Duration,
    listening: Option<JoinHandle<()>>,
    coiot_failed: Option<String>,
    coiot_tx: mpsc::Sender<(IpAddr, coiot::Message)>,
    coiot_rx: mpsc::Receiver<(IpAddr, coiot::Message)>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration, coiot_port: u16) -> Module {
        let (store, secrets, broken) = match (store::load(&dir), store::load_secrets(&dir)) {
            (Ok(s), Ok(k)) => (s, k, None),
            (Err(e), _) | (_, Err(e)) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (device_tx, device_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        let (coiot_tx, coiot_rx) = mpsc::channel(REPORTS);
        Module {
            notifier,
            dir,
            discovery,
            store,
            secrets,
            broken,
            devices: HashMap::new(),
            device_tx,
            device_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            lost: HashSet::new(),
            last_search: None,
            locked: BTreeSet::new(),
            coiot_port,
            floor: device1::MIN_SILENCE,
            listening: None,
            coiot_failed: None,
            coiot_tx,
            coiot_rx,
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.spawn(&s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} Shelly devices", self.devices.len());
        self.report_health();
    }

    fn report_health(&self) {
        let health = if let Some(why) = &self.broken {
            Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module"))
        } else if let Some(why) = &self.coiot_failed {
            Health::new(HealthState::Degraded).detail(format!(
                "first-generation devices cannot be heard: listening on UDP port {} failed ({why})",
                self.coiot_port
            ))
        } else if !self.locked.is_empty() {
            let n = self.locked.len();
            let which = if n == 1 {
                "A device asks".to_owned()
            } else {
                format!("{n} devices ask")
            };
            Health::new(HealthState::Degraded).detail(format!(
                "{which} for a password this module does not have or that was refused; \
                     add it again with its password"
            ))
        } else {
            Health::ok()
        };
        self.notifier.health(health);
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        if let Some(g) = &s.gen1 {
            self.listen();
            let shelly = Shelly1::new(
                s.id.clone(),
                s.mac.clone(),
                s.host.clone(),
                self.secrets.basic.get(&s.id).cloned(),
                s.profile.clone(),
                g.clone(),
                self.notifier.clone(),
                self.device_tx.clone(),
            )
            .with_floor(self.floor);
            let task = tokio::spawn(shelly.run(rx));
            self.devices.insert(s.id.clone(), Handle { tx, task });
            return;
        }
        let shelly = Shelly::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            self.secrets.devices.get(&s.id).cloned(),
            s.profile.clone(),
            self.notifier.clone(),
            self.device_tx.clone(),
        );
        let task = tokio::spawn(shelly.run(rx));
        self.devices.insert(s.id.clone(), Handle { tx, task });
    }

    /// Listens for CoIoT reports, once.
    fn listen(&mut self) {
        if self.listening.is_some() || self.coiot_failed.is_some() {
            return;
        }
        match coiot::bind(self.coiot_port) {
            Ok(socket) => {
                tracing::info!("listening for CoIoT on UDP port {}", self.coiot_port);
                self.listening = Some(tokio::spawn(coiot::listen(socket, self.coiot_tx.clone())));
            }
            Err(e) => {
                tracing::warn!("CoIoT: UDP port {}: {e}", self.coiot_port);
                self.coiot_failed = Some(e.to_string());
                self.report_health();
            }
        }
    }

    /// A CoIoT report: to the device it names, which may have moved to
    /// another address.
    fn heard(&mut self, from: IpAddr, m: coiot::Message) {
        let Some(s) = self
            .store
            .devices
            .iter_mut()
            .find(|d| d.gen1.is_some() && m.is_from(&d.mac))
        else {
            return;
        };
        let Some(h) = self.devices.get(&s.id) else {
            return;
        };
        let (ip, port) = match s.host.rsplit_once(':') {
            Some((ip, port)) if port.parse::<u16>().is_ok() => (ip, Some(port)),
            _ => (s.host.as_str(), None),
        };
        let moved = ip.parse::<IpAddr>().is_ok_and(|ip| ip != from);
        if moved {
            let host = match port {
                Some(p) => format!("{from}:{p}"),
                None => from.to_string(),
            };
            s.host = host.clone();
            let _ = h.tx.try_send(ToDevice::Host(host));
        }
        let _ = h.tx.try_send(ToDevice::Push(Box::new(m)));
        if moved {
            self.save();
        }
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn save_secrets(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save_secrets(&self.dir, &self.secrets) {
            tracing::warn!("writing {} failed: {e}", store::SECRETS);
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
                Some(e) = self.device_rx.recv() => self.on_device(e),
                Some(e) = self.events_rx.recv() => self.event(e),
                Some((from, m)) = self.coiot_rx.recv() => self.heard(from, m),
            }
        }
        for h in self.devices.values() {
            let _ = h.tx.try_send(ToDevice::Stop);
        }
        for (_, h) in self.devices.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        if let Some(t) = self.listening.take() {
            t.abort();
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
                    "the Shelly module has no long operations",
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
        // Stopped at once, so that nothing it says follows its removal.
        h.task.abort();
        self.store.devices.retain(|d| d.id != id);
        self.save();
        let had = self.secrets.devices.remove(id).is_some();
        if self.secrets.basic.remove(id).is_some() || had {
            self.save_secrets();
        }
        self.lost.remove(id);
        if self.locked.remove(id) {
            self.report_health();
        }
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, e: FromDevice) {
        match e {
            FromDevice::Profile {
                id,
                host,
                profile,
                gen1,
            } => {
                let gen1 = gen1.map(|g| *g);
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && (s.profile != profile || s.host != host || (gen1.is_some() && s.gen1 != gen1))
                {
                    s.profile = profile;
                    s.host = host;
                    if gen1.is_some() {
                        s.gen1 = gen1;
                    }
                    self.save();
                }
            }
            FromDevice::Lost { id } => {
                if !self.devices.contains_key(&id) {
                    return;
                }
                self.lost.insert(id);
                let due = self.last_search.is_none_or(|t| t.elapsed() >= SEARCH_EVERY);
                if due {
                    self.last_search = Some(Instant::now());
                    let tx = self.events_tx.clone();
                    let wait = self.discovery;
                    tokio::spawn(async move {
                        let devices = setup::search(wait).await;
                        let _ = tx.send(Event::Found { flow: None, devices }).await;
                    });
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

    /// A search for a device that cannot be reached runs every few minutes
    /// as long as it is away: it writes only the address of one that moved.
    #[tokio::test]
    async fn a_search_writes_the_store_only_for_a_device_that_moved() {
        let dir = std::env::temp_dir().join(format!("homesm-shelly-moved-{}", homesm_base::ids::random(8)));
        let (notifier, _requests, _runner) = homesm_modkit::start(info());
        let mut m = Module::new(dir.clone(), notifier, Duration::from_secs(1), 0);
        let id = "shelly_aabbccddeeff".to_owned();
        m.store.devices.push(Stored {
            id: id.clone(),
            mac: "aabbccddeeff".into(),
            host: "192.0.2.1".into(),
            profile: Default::default(),
            gen1: None,
        });
        let found = |host: &str| Event::Found {
            flow: None,
            devices: vec![setup::Found {
                host: host.into(),
                ident: probe::Ident::Gen1(gen1::Info1 {
                    kind: "SHSW-PM".into(),
                    mac: "aabbccddeeff".into(),
                    auth: false,
                    fw: String::new(),
                    sleeps: false,
                }),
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
        assert_eq!(i.id, "shelly");
        assert_eq!(i.name, "Shelly");
        assert_eq!(i.setup[0].id, "add");
        assert!(i.offers.contains(&"setup".to_owned()));
    }
}
