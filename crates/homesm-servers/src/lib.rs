//! homesm-servers: the home servers module (id `servers`,
//! `docs/modules/servers.md`), for servers of the home's own that each have
//! an account and an interface of their own:
//!
//! - a Synology NAS over the DSM Web API: its processor, memory, uptime and
//!   temperature, each volume's space and health, each disk's health and
//!   temperature; restarted and shut down on a command;
//! - a Network UPS Tools server and its UPSes, over NUT's protocol: each
//!   UPS's state, runtime, load, charge and power, with on battery, power
//!   back and battery low as events;
//! - AdGuard Home over its REST API: its name lookups and how many it
//!   blocked, and its protection, filtering, safe browsing, parental control
//!   and safe search switched on and off.
//!
//! None of them pushes, so each server gets a task that reads it on an
//! exact timer (`work.rs`): a NAS and AdGuard Home every 60 s, a UPS every
//! 10 s, so that a power cut reaches rules within seconds. Servers are kept
//! in `servers.json`, their accounts in `secrets.json`.

mod adguard;
#[cfg(test)]
mod broken_tests;
mod nut;
mod setup;
mod store;
mod synology;
mod util;
mod work;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::local::{Target, Trust};
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::setup::{Event, Flow};
use crate::store::{Kind, Secrets, Server, Store};
use crate::work::{FromServer, ToServer};

/// Servers at most, of all kinds.
const MAX_SERVERS: usize = 16;
/// Messages queued for one server's task, at most.
const SERVER_QUEUE: usize = 8;
/// Notes from the servers' tasks and from set-up conversations, at most.
const EVENTS: usize = 64;
/// How long an mDNS search for NUT servers listens (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("servers", "Home servers", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("synology", "Add a Synology NAS").purpose(purpose::ADD),
            SetupFlow::new("nut", "Add a UPS through Network UPS Tools").purpose(purpose::ADD),
            SetupFlow::new("adguard", "Add AdGuard Home").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&[
            "Synology",
            "Network UPS Tools",
            "APC",
            "Eaton",
            "CyberPower",
            "AdGuard Home",
        ])
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// How often each kind is read (shorter in tests: `--interval-ms` sets all
/// three).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Intervals {
    nas: Duration,
    nut: Duration,
    adguard: Duration,
}

impl Intervals {
    fn of(&self, kind: Kind) -> Duration {
        match kind {
            Kind::Synology => self.nas,
            Kind::Nut => self.nut,
            Kind::Adguard => self.adguard,
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("servers");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = arg(&args, "--discovery-ms")
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let every: Option<Duration> = arg(&args, "--interval-ms").map(Duration::from_millis);
    let intervals = Intervals {
        nas: every.unwrap_or(synology::INTERVAL),
        nut: every.unwrap_or(nut::INTERVAL),
        adguard: every.unwrap_or(adguard::INTERVAL),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, intervals);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle {
    tx: mpsc::Sender<ToServer>,
    task: JoinHandle<()>,
}

pub(crate) struct Module {
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    intervals: Intervals,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    servers: HashMap<String, Handle>,
    server_tx: mpsc::Sender<FromServer>,
    server_rx: mpsc::Receiver<FromServer>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// What the person should know of each server, by its id.
    problems: BTreeMap<String, String>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration, intervals: Intervals) -> Module {
        let (store, secrets, broken) = match store::load(&dir) {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (server_tx, server_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            intervals,
            store,
            secrets,
            broken,
            servers: HashMap::new(),
            server_tx,
            server_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            problems: BTreeMap::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.servers.clone() {
            self.spawn(&s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} servers", self.servers.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        for (id, p) in &self.problems {
            let name = self.store.servers.iter().find(|s| s.id == *id).map_or_else(
                || id.clone(),
                |s| format!("{} at {}", s.kind.title(), s.address()),
            );
            problems.push(format!("{name}: {p}"));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        });
    }

    /// Starts a server's task.
    fn spawn(&mut self, s: &Server) {
        let (tx, rx) = mpsc::channel(SERVER_QUEUE);
        let login = self.secrets.logins.get(&s.id).cloned();
        let target = match &s.pin {
            Some(pin) => Target::secure(s.host.clone(), s.port, Trust::Pin(pin.clone())),
            None => Target::plain(s.host.clone(), s.port),
        };
        let interval = self.intervals.of(s.kind);
        let n = self.notifier.clone();
        let events = self.server_tx.clone();
        let task = match s.kind {
            Kind::Synology => {
                let w = synology::Nas::new(
                    s.id.clone(),
                    synology::Session::new(target, login.unwrap_or_default()),
                    s.seen.clone(),
                    n.clone(),
                    events,
                    interval,
                );
                tokio::spawn(work::serve(w, rx, n))
            }
            Kind::Nut => {
                let w = nut::Server::new(
                    s.id.clone(),
                    s.host.clone(),
                    s.port,
                    login,
                    s.ups.clone(),
                    n.clone(),
                    events,
                    interval,
                );
                tokio::spawn(work::serve(w, rx, n))
            }
            Kind::Adguard => {
                let w = adguard::Adguard::new(
                    s.id.clone(),
                    adguard::Client::new(target, login.as_ref()),
                    s.seen.clone(),
                    n.clone(),
                    events,
                    interval,
                );
                tokio::spawn(work::serve(w, rx, n))
            }
        };
        self.servers.insert(s.id.clone(), Handle { tx, task });
    }

    /// Stops a server's task: it ends its session on the way.
    fn stop(&mut self, id: &str) {
        if let Some(h) = self.servers.remove(id)
            && h.tx.try_send(ToServer::Stop).is_err()
        {
            h.task.abort();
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

    /// The server a device is of.
    fn server_of(&self, device: &str) -> Option<&Server> {
        self.store
            .servers
            .iter()
            .find(|s| s.devices().iter().any(|d| d == device))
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
                Some(e) = self.server_rx.recv() => self.on_server(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        let ids: Vec<String> = self.servers.keys().cloned().collect();
        let mut tasks = Vec::new();
        for id in ids {
            if let Some(h) = self.servers.remove(&id) {
                let _ = h.tx.try_send(ToServer::Stop);
                tasks.push(h.task);
            }
        }
        for t in tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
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
                    "the home servers module has no long operations",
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

    /// Checks a command and hands it to its server's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let Some(server) = self.server_of(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        let accepted = match server.kind {
            Kind::Synology => matches!(
                (p.part.as_str(), p.capability.as_str(), p.command.as_str()),
                ("main", "restart", "restart") | ("main", "shutdown", "shut_down")
            ),
            Kind::Adguard => {
                adguard::SWITCHES.iter().any(|(part, _)| *part == p.part)
                    && p.capability == "onoff"
                    && matches!(p.command.as_str(), "turn_on" | "turn_off" | "toggle")
            }
            Kind::Nut => false,
        };
        if !accepted {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!(
                    "{} {} has no command {} on {}",
                    p.device, p.part, p.command, p.capability
                ),
            ));
        }
        let id = server.id.clone();
        let Some(h) = self.servers.get(&id) else {
            return Err(RpcError::new(code::NOT_READY, "the server is not running"));
        };
        h.tx.try_send(ToServer::Command(Box::new(p)))
            .map_err(|_| RpcError::new(code::BUSY, "the server has too many commands waiting"))
    }

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let Some(at) = self
            .store
            .servers
            .iter()
            .position(|s| s.devices().iter().any(|d| d == device))
        else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")));
        };
        let s = &mut self.store.servers[at];
        let id = s.id.clone();
        let whole = if s.kind == Kind::Nut {
            s.ups.retain(|u| u.device != device);
            s.ups.is_empty()
        } else {
            true
        };
        if whole {
            self.stop(&id);
            self.store.servers.remove(at);
            if self.secrets.logins.remove(&id).is_some() {
                self.save_secrets();
            }
            if self.problems.remove(&id).is_some() {
                self.report_health();
            }
        } else if let Some(h) = self.servers.get(&id) {
            let _ = h.tx.try_send(ToServer::Forget(device.to_owned()));
        }
        self.save();
        self.notifier.removed(device);
        tracing::info!("removed {device}");
        Ok(())
    }

    fn on_server(&mut self, e: FromServer) {
        match e {
            FromServer::Seen { id, seen } => {
                if let Some(s) = self.store.servers.iter_mut().find(|s| s.id == id)
                    && s.seen != *seen
                {
                    s.seen = *seen;
                    self.save();
                }
            }
            FromServer::Ups { id, ups } => {
                if let Some(s) = self.store.servers.iter_mut().find(|s| s.id == id) {
                    let mut changed = false;
                    for u in &mut s.ups {
                        if let Some(n) = ups.iter().find(|n| n.device == u.device)
                            && n.seen != u.seen
                        {
                            u.seen = n.seen.clone();
                            changed = true;
                        }
                    }
                    if changed {
                        self.save();
                    }
                }
            }
            FromServer::Problem { id, problem } => {
                let changed = match problem {
                    Some(p) if self.servers.contains_key(&id) => {
                        self.problems.insert(id, p.clone()).as_deref() != Some(p.as_str())
                    }
                    _ => self.problems.remove(&id).is_some(),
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
    fn info_offers_a_flow_per_kind_of_server() {
        let i = info();
        assert_eq!(i.id, "servers");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, ["synology", "nut", "adguard"]);
    }
}
