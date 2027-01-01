//! homesm-tplink: the TP-Link module (id `tplink`), for Kasa and Tapo
//! plugs, switches, lights and power strips on the home network.
//!
//! Each device gets a task that reads it every 30 seconds on an exact
//! timer, as these devices push nothing on the home network, and right
//! after each command. It speaks the device's own protocol: Kasa's legacy
//! one (TCP 9999, the XOR cipher), KLAP (HTTP, AES with keys from a
//! handshake proved with the TP-Link account's hash) or Tapo's secure
//! passthrough (HTTP, an RSA handshake and a login), and Kasa's JSON or
//! Tapo's inside. Devices are found by Kasa's legacy discovery and
//! TP-Link's discovery on port 20002, or added by address, and kept in
//! `devices.json` under ids made from their MAC addresses; the TP-Link
//! account, entered once, in `account.json` (`docs/modules/tplink.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod checks;
mod crypto;
mod device;
mod discovery;
mod http;
mod kasa;
mod klap;
mod legacy;
mod link;
mod passthrough;
mod probe;
mod setup;
mod store;
mod tapo;

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::device::{FromDevice, Place, ToDevice, Tplink, Trouble};
use crate::discovery::Targets;
use crate::link::Account;
use crate::setup::{Event, Flow};
use crate::store::{Store, Stored};

/// Devices at most.
const MAX_DEVICES: usize = 64;
/// Commands and messages queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks and from searches, at most.
const EVENTS: usize = 64;
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("tplink", "TP-Link Kasa and Tapo", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a TP-Link device").purpose(purpose::ADD),
            SetupFlow::new("account", "Change the TP-Link account"),
        ])
        .connects(&[connects::LAN])
        .brands(&["TP-Link", "Kasa", "Tapo"])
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
    homesm_modkit::init_logging("tplink");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = arg(&args, "--discovery-ms")
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let interval = arg(&args, "--interval-ms")
        .map(Duration::from_millis)
        .unwrap_or(device::INTERVAL);
    // Where the searches go: TP-Link's ports on the whole network, or
    // elsewhere in tests.
    let d = Targets::default();
    let targets = Targets {
        to: arg::<Ipv4Addr>(&args, "--search-to").unwrap_or(d.to),
        legacy: arg(&args, "--search-legacy-port").unwrap_or(d.legacy),
        tdp: arg(&args, "--search-port").unwrap_or(d.tdp),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, interval, targets);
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
    interval: Duration,
    targets: Targets,
    store: Store,
    broken: Option<String>,
    account: Option<Account>,
    /// Why `account.json` cannot be read, when it cannot.
    account_broken: Option<String>,
    devices: HashMap<String, Handle>,
    device_tx: mpsc::Sender<FromDevice>,
    device_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Devices that need the account or refuse it (one each at most).
    trouble: BTreeMap<String, Trouble>,
}

impl Module {
    fn new(
        dir: PathBuf,
        notifier: Notifier,
        discovery: Duration,
        interval: Duration,
        targets: Targets,
    ) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (account, account_broken) = match store::load_account(&dir) {
            Ok(a) => (a, None),
            Err(e) => (None, Some(e)),
        };
        let (device_tx, device_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            interval,
            targets,
            store,
            broken,
            account,
            account_broken,
            devices: HashMap::new(),
            device_tx,
            device_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            trouble: BTreeMap::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.spawn(&s);
        }
        for why in [&self.broken, &self.account_broken].into_iter().flatten() {
            tracing::warn!("{why}");
        }
        tracing::info!("{} TP-Link devices", self.devices.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if let Some(why) = &self.account_broken {
            problems.push(format!(
                "{why}; set the account again with \"Change the TP-Link account\""
            ));
        }
        let list = |t: Trouble| {
            self.trouble
                .iter()
                .filter(|(_, x)| **x == t)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        };
        let needs = list(Trouble::NeedsAccount);
        if !needs.is_empty() {
            problems.push(format!(
                "{} need the TP-Link account they were set up with; set it with \"Change the TP-Link account\"",
                needs.join(", ")
            ));
        }
        let refuse = list(Trouble::Refused);
        if !refuse.is_empty() {
            problems.push(format!(
                "{} do not accept the TP-Link account; if its password changed in the app, change it here too",
                refuse.join(", ")
            ));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        });
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let place = Place {
            id: s.id.clone(),
            mac: s.mac.clone(),
            host: s.host.clone(),
            port: s.port,
            way: s.way,
        };
        let t = Tplink::new(
            place,
            self.account.clone(),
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

    /// Keeps the account (or removes it) and gives it to every device.
    fn set_account(&mut self, account: Option<Account>) {
        if let Err(e) = store::save_account(&self.dir, account.as_ref()) {
            tracing::warn!("writing {} failed: {e}", store::ACCOUNT);
        }
        self.account_broken = None;
        self.account = account;
        for h in self.devices.values() {
            let _ = h.tx.try_send(ToDevice::Account(self.account.clone()));
        }
        self.report_health();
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
                    "the TP-Link module has no long operations",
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
        self.store.devices.retain(|d| d.id != id);
        self.save();
        if self.trouble.remove(id).is_some() {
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
                }
            }
            FromDevice::Trouble { id, trouble } => {
                let changed = match trouble {
                    Some(t) if self.devices.contains_key(&id) => self.trouble.insert(id, t) != Some(t),
                    _ => self.trouble.remove(&id).is_some(),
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
        assert_eq!(i.id, "tplink");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, vec!["add", "account"]);
        assert_eq!(i.brands, vec!["TP-Link", "Kasa", "Tapo"]);
    }
}
