//! homesm-charging: the EV chargers module (id `charging`,
//! `docs/modules/charging.md`), which brings wallboxes into HomeSM without
//! the car's own service:
//!
//! - an OCPP 1.6J central system: charge points connect to this machine
//!   over a WebSocket, sign in with a password HomeSM made for them, and
//!   report their connectors' states, meter values and sessions; HomeSM
//!   starts and stops sessions, sets a current limit as a default charging
//!   profile, takes a connector out of service and restarts a charger;
//! - evcc, through its local API: each loadpoint an `ev_charger`, each
//!   vehicle evcc knows a car.
//!
//! The module task holds every charge point's state; each connection's task
//! is a pipe of frames (`server.rs`). Charge points, sessions and evccs are
//! kept in `charging.json`, the charge points' passwords in
//! `passwords.json`.

#[cfg(test)]
mod broken_tests;
mod chargers;
mod checks;
mod evcc;
mod ocpp;
mod server;
mod setup;
mod site;
mod sites;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Health, HealthState, ModuleInfo, Network, NetworkState, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::chargers::{Live, Waiting};
use crate::server::{FromConn, Server};
use crate::site::FromSite;
use crate::sites::{Probed, SiteHandle};
use crate::store::{Passwords, Store};

/// Charge points added, at most.
pub(crate) const MAX_CHARGERS: usize = 16;
/// Charge points that connected and wait to be added, at most.
pub(crate) const MAX_WAITING: usize = 8;
/// Frames from all connections waiting for the module, at most.
const FROM_CONNECTIONS: usize = 256;
/// How long after the module starts a charge point may take to connect
/// before it is reported offline.
const STARTING: Duration = Duration::from_secs(120);
/// Notes from the evccs' tasks, and evcc addresses asked, at most.
const FROM_SITES: usize = 64;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("charging", "EV chargers", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add an OCPP charger").purpose(purpose::ADD),
            SetupFlow::new("evcc", "Add evcc").purpose(purpose::ADD),
            SetupFlow::new("settings", "OCPP settings"),
        ])
        .connects(&[connects::LAN])
        .brands(&[
            "OCPP", "evcc", "Wallbox", "Easee", "go-e", "ABB", "Alfen", "Zaptec",
        ])
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Runs the module until the core sends `shutdown`. `--ocpp-port <n>`
/// overrides the port in the settings (tests).
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("charging");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let port: Option<u16> = arg(&args, "--ocpp-port");
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, port);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

pub(crate) struct Module {
    notifier: Notifier,
    dir: PathBuf,
    store: Store,
    passwords: Passwords,
    broken: Option<String>,
    access: server::Shared,
    port_arg: Option<u16>,
    server: Option<Server>,
    server_error: Option<String>,
    conn_tx: mpsc::Sender<FromConn>,
    conn_rx: mpsc::Receiver<FromConn>,
    /// The added charge points' state, by charge point id; at most
    /// [`MAX_CHARGERS`].
    live: BTreeMap<String, Live>,
    /// Charge points that connected and are not added; at most
    /// [`MAX_WAITING`].
    waiting: BTreeMap<String, Waiting>,
    flows: HashMap<String, setup::Flow>,
    next_call: u64,
    /// Until then a charge point that has not connected is `unknown`.
    starting_until: Option<Instant>,
    /// The evccs' tasks, by the evcc's id; at most [`sites::MAX_SITES`].
    sites: BTreeMap<String, SiteHandle>,
    site_tx: mpsc::Sender<FromSite>,
    site_rx: mpsc::Receiver<FromSite>,
    site_health: BTreeMap<String, (NetworkState, Option<String>)>,
    probe_tx: mpsc::Sender<Probed>,
    probe_rx: mpsc::Receiver<Probed>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, port_arg: Option<u16>) -> Module {
        let (store, passwords, broken) = match store::load(&dir) {
            Ok((s, p)) => (s, p, None),
            Err(e) => (Store::default(), Passwords::default(), Some(e)),
        };
        let (conn_tx, conn_rx) = mpsc::channel(FROM_CONNECTIONS);
        let (site_tx, site_rx) = mpsc::channel(FROM_SITES);
        let (probe_tx, probe_rx) = mpsc::channel(FROM_SITES);
        Module {
            notifier,
            dir,
            store,
            passwords,
            broken,
            access: server::Shared::default(),
            port_arg,
            server: None,
            server_error: None,
            conn_tx,
            conn_rx,
            live: BTreeMap::new(),
            waiting: BTreeMap::new(),
            flows: HashMap::new(),
            next_call: 1,
            starting_until: Some(Instant::now() + STARTING),
            sites: BTreeMap::new(),
            site_tx,
            site_rx,
            site_health: BTreeMap::new(),
            probe_tx,
            probe_rx,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        self.sync_access();
        for c in self.store.chargers.clone() {
            self.live.insert(c.id.clone(), Live::default());
            self.notifier
                .device(chargers::describe(&c, homesm_protocol::Availability::Unknown));
        }
        let port = self.port_arg.unwrap_or(self.store.ocpp_port);
        self.listen(port);
        self.start_sites();
        tracing::info!(
            "{} charge points, {} evccs",
            self.store.chargers.len(),
            self.store.evcc.len()
        );
    }

    /// Starts the central system on `port`, in place of one that runs.
    fn listen(&mut self, port: u16) {
        if let Some(s) = self.server.take() {
            s.stop();
        }
        match Server::start(port, self.access.clone(), self.conn_tx.clone()) {
            Ok(s) => {
                tracing::info!("charge points connect to port {}", s.port);
                self.server = Some(s);
                self.server_error = None;
            }
            Err(e) => {
                tracing::warn!("the OCPP server cannot listen on port {port}: {e}");
                self.server_error = Some(format!("Port {port} cannot be used: {e}."));
            }
        }
        self.health();
    }

    /// The port charge points connect to, while the server runs.
    pub(crate) fn port(&self) -> Option<u16> {
        self.server.as_ref().map(|s| s.port)
    }

    /// The passwords the handshakes check, from the file.
    fn sync_access(&self) {
        let mut a = self.access.lock().unwrap_or_else(|e| e.into_inner());
        a.passwords = self
            .passwords
            .chargers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
    }

    pub(crate) fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    pub(crate) fn save_passwords(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save_passwords(&self.dir, &self.passwords) {
            tracing::warn!("writing {} failed: {e}", store::PASSWORDS);
        }
        self.sync_access();
    }

    pub(crate) fn health(&self) {
        let connected = self.live.values().filter(|l| l.conn.is_some()).count();
        let ocpp = match (&self.server, &self.server_error) {
            (Some(s), _) => Network::new("ocpp", NetworkState::Running).detail(format!(
                "Port {}; {connected} of {} charge points connected, {} waiting to be added.",
                s.port,
                self.store.chargers.len(),
                self.waiting.len()
            )),
            (None, Some(e)) => Network::new("ocpp", NetworkState::Failed).detail(e.clone()),
            (None, None) => Network::new("ocpp", NetworkState::Starting),
        }
        .title("OCPP central system")
        .setup(&["settings"]);
        let mut detail = None;
        let mut state = HealthState::Ok;
        if let Some(why) = &self.broken {
            state = HealthState::Degraded;
            detail = Some(format!("{why}; fix or remove the file, then restart the module"));
        } else if let Some(e) = &self.server_error {
            state = HealthState::Degraded;
            detail = Some(format!("The OCPP central system does not run: {e}"));
        }
        let mut networks = vec![ocpp];
        networks.extend(self.site_networks());
        self.notifier
            .health(Health::new(state).detail(detail).networks(networks));
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let next = self.next_timer();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(c) = self.conn_rx.recv() => self.on_conn(c),
                Some(m) = self.site_rx.recv() => self.on_site(m),
                Some(p) = self.probe_rx.recv() => self.on_probed(p),
                _ = sleep_opt(next) => self.on_timers(),
            }
        }
        if let Some(s) = self.server.take() {
            s.stop();
        }
        for l in self.live.values_mut() {
            l.conn = None;
        }
        self.waiting.clear();
        self.stop_sites().await;
        tracing::info!("stopped");
    }

    fn next_timer(&self) -> Option<Instant> {
        let chargers = self.live.values().filter_map(Live::next_timer);
        chargers.chain(self.starting_until).min()
    }

    fn on_timers(&mut self) {
        let now = Instant::now();
        if self.starting_until.is_some_and(|t| t <= now) {
            self.starting_until = None;
            self.offline_after_start();
        }
        self.charger_timers(now);
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                if params.device.starts_with(chargers::PREFIX) {
                    self.command(params, reply);
                } else if params.device.starts_with(site::PREFIX) {
                    self.site_command(params, reply);
                } else {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        format!("no device {}", params.device),
                    )));
                }
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the EV chargers module has no long operations",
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

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        if let Some(id) = device.strip_prefix(chargers::PREFIX) {
            return self.remove_charger(id);
        }
        if device.starts_with(site::PREFIX) {
            return self.remove_site_device(device);
        }
        Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_its_flows() {
        let i = info();
        assert_eq!(i.id, "charging");
        assert_eq!(i.setup[0].id, "add");
        assert!(i.brands.iter().any(|b| b == "OCPP"));
    }
}
