//! homesm-printer: the printer module (id `printer`), for network printers
//! that speak IPP: their state (idle, printing, stopped, and what needs
//! attention in plain words) and each ink's or toner's level; over SNMP,
//! where the printer answers it, its page count and the units IPP does not
//! list (a drum, a belt, a fuser), with a Brother's own values.
//!
//! Each printer gets a task that reads it with Get-Printer-Attributes every
//! 60 seconds on an exact timer, over plain IPP or over IPPS with its
//! certificate pinned, and then over SNMP; a printer pushes nothing to a
//! client that has not subscribed to its events. Printers are found with an
//! mDNS question for `_ipp._tcp` and `_ipps._tcp`, or added by address, and
//! kept in `devices.json` (`docs/modules/printer.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod brother;
mod client;
mod device;
mod ipp;
mod mib;
mod setup;
mod snmp;
mod snmp_client;
mod store;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::device::{FromDevice, Printer, ToDevice};
use crate::setup::{Event, Flow};
use crate::store::{Store, Stored};

/// Printers at most.
const MAX_DEVICES: usize = 32;
/// Messages queued for one printer's task, at most.
const DEVICE_QUEUE: usize = 4;
/// Notes from the printers' tasks and from searches, at most.
const EVENTS: usize = 32;
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("printer", "Printers", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![SetupFlow::new("add", "Add a printer").purpose(purpose::ADD)])
        .connects(&[connects::LAN])
        .brands(&["HP", "Canon", "Epson", "Brother", "Kyocera", "Lexmark", "Xerox"])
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
    homesm_modkit::init_logging("printer");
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
    let snmp = mib::Options {
        port: arg(&args, "--snmp-port").unwrap_or(snmp_client::PORT),
        retry: arg(&args, "--snmp-retry-ms")
            .map(Duration::from_millis)
            .unwrap_or(mib::RETRY),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, interval, snmp);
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
    snmp: mib::Options,
    store: Store,
    broken: Option<String>,
    devices: HashMap<String, Handle>,
    device_tx: mpsc::Sender<FromDevice>,
    device_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Printers that show another certificate than the one pinned (one per
    /// printer at most).
    untrusted: BTreeSet<String>,
}

impl Module {
    fn new(
        dir: PathBuf,
        notifier: Notifier,
        discovery: Duration,
        interval: Duration,
        snmp: mib::Options,
    ) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (device_tx, device_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            interval,
            snmp,
            store,
            broken,
            devices: HashMap::new(),
            device_tx,
            device_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            untrusted: BTreeSet::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.spawn(&s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} printers", self.devices.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if !self.untrusted.is_empty() {
            problems.push(format!(
                "{} show another certificate than when they were added; add them again if that is expected",
                self.untrusted.iter().cloned().collect::<Vec<_>>().join(", ")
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
        let p = Printer::new(
            s.id.clone(),
            s.host.clone(),
            s.path.clone(),
            s.pin.clone(),
            s.profile.clone(),
            self.notifier.clone(),
            self.device_tx.clone(),
        )
        .with_interval(self.interval)
        .with_snmp(self.snmp, s.community.clone());
        let task = tokio::spawn(p.run(rx));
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
            Request::Command { params, reply } => {
                let e = if self.devices.contains_key(&params.device) {
                    RpcError::new(code::UNSUPPORTED_COMMAND, "a printer takes no commands here")
                } else {
                    RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", params.device))
                };
                let _ = reply.send(Err(e));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the printer module has no long operations",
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
        if self.untrusted.remove(id) {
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
            FromDevice::Untrusted { id, untrusted } => {
                let changed = if untrusted && self.devices.contains_key(&id) {
                    self.untrusted.insert(id)
                } else {
                    self.untrusted.remove(&id)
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
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "printer");
        assert_eq!(i.setup[0].id, "add");
    }
}
