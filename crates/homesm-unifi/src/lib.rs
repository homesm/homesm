//! homesm-unifi: the UniFi module (id `unifi`, `docs/modules/unifi.md`),
//! for UniFi consoles: a UniFi OS console (a Dream Machine, a Cloud Key, a
//! Cloud Gateway, a UNVR) with its Network application and UniFi Protect, or
//! a Network application of its own.
//!
//! - Network: the site's access points, switches and gateways with their
//!   state, running time, clients, processor, memory and temperature, a
//!   switch's PoE ports switched and their power cycled, a device
//!   restarted; the clients a person follows as phones whose presence is
//!   whether the console lists them connected, and which may be blocked
//!   from the network.
//! - Protect: cameras and doorbells (motion, people, vehicles and animals
//!   they recognise, rings, RTSP addresses, still pictures served on this
//!   machine), lights and sensors.
//!
//! Each console gets a task that signs in with a local account, over TLS
//! with the console's certificate pinned, reads it whole and then listens
//! on its event WebSockets: nothing is polled.

#[cfg(test)]
mod broken_tests;
mod console;
mod network;
mod protect;
mod session;
mod setup;
mod store;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub use protect::{decode as decode_protect, encode as encode_protect};

use crate::console::{Console, FromConsole, ToConsole};
use crate::setup::{Event, Flow};
use crate::store::{Secrets, Store};
use homesm_modkit::pictures::Pictures;

/// Consoles at most.
pub const MAX_CONSOLES: usize = 4;
/// Clients followed per console, at most.
pub const MAX_FOLLOWED: usize = 32;
/// Devices removed in HomeSM and kept from coming back, per console.
const MAX_REMOVED: usize = 256;
/// Commands waiting for one console's task.
const QUEUE: usize = 16;
/// Notes from the consoles' tasks and from set-up, at most.
const EVENTS: usize = 64;
/// How long a followed client may go unseen before it counts as away,
/// unless the console is added with another time.
pub const AWAY_AFTER: Duration = Duration::from_secs(5 * 60);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("unifi", "UniFi", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a UniFi console").purpose(purpose::ADD),
            SetupFlow::new("follow", "Follow a phone on UniFi").purpose(purpose::ADD),
            SetupFlow::new("forget", "Forget a UniFi console"),
        ])
        .connects(&[connects::LAN])
        .brands(&["UniFi", "Ubiquiti", "UniFi Protect", "UniFi Network"])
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
    homesm_modkit::init_logging("unifi");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    // For tests: a hold, in seconds, shorter than the shortest a person may set.
    let away_s: Option<u64> = arg(&args, "--away-after-s");
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, away_s);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle {
    tx: mpsc::Sender<ToConsole>,
    task: JoinHandle<()>,
}

pub(crate) struct Module {
    notifier: Notifier,
    dir: PathBuf,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    /// A hold in seconds that replaces each console's (tests).
    away_s: Option<u64>,
    consoles: HashMap<String, Handle>,
    /// What keeps each console from working.
    problems: BTreeMap<String, String>,
    /// Consoles that show another certificate than the one pinned.
    untrusted: BTreeSet<String>,
    up_tx: mpsc::Sender<FromConsole>,
    up_rx: mpsc::Receiver<FromConsole>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    pictures: Pictures,
}

/// The commands each capability takes here.
fn takes(capability: &str, command: &str) -> bool {
    matches!(
        (capability, command),
        ("onoff", "turn_on" | "turn_off" | "toggle")
            | ("level", "set_level")
            | ("restart", "restart")
            | ("network_access", "allow" | "block")
            | ("camera", "snapshot")
    )
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, away_s: Option<u64>) -> Module {
        let (store, secrets, broken) = match store::load(&dir) {
            Ok((s, l)) => (s, l, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            store,
            secrets,
            broken,
            away_s,
            consoles: HashMap::new(),
            problems: BTreeMap::new(),
            untrusted: BTreeSet::new(),
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            pictures: Pictures::default(),
        }
    }

    fn start(&mut self) {
        for c in self.store.consoles.clone() {
            self.spawn(&c);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} consoles", self.consoles.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems: Vec<String> = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        problems.extend(self.problems.values().cloned());
        if !self.untrusted.is_empty() {
            let names: Vec<String> = self
                .untrusted
                .iter()
                .filter_map(|id| self.store.consoles.iter().find(|c| &c.id == id))
                .map(|c| c.host.clone())
                .collect();
            problems.push(format!(
                "{} show another certificate than when they were added; add them again if that is expected",
                names.join(", ")
            ));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        });
    }

    pub(crate) fn spawn(&mut self, c: &store::Console) {
        let Some(login) = self.secrets.logins.get(&c.id).cloned() else {
            self.problems.insert(
                c.id.clone(),
                format!("{}: its login is missing; add it again", c.host),
            );
            return;
        };
        let mut conf = c.clone();
        if let Some(s) = self.away_s {
            conf.away_after_s = s.max(1);
        }
        let (tx, rx) = mpsc::channel(QUEUE);
        let console = Console::new(
            conf,
            login,
            self.notifier.clone(),
            self.up_tx.clone(),
            self.pictures.clone(),
        );
        let task = tokio::spawn(console.run(rx));
        self.consoles.insert(c.id.clone(), Handle { tx, task });
    }

    pub(crate) async fn stop(&mut self, id: &str) {
        if let Some(h) = self.consoles.remove(id) {
            let _ = h.tx.try_send(ToConsole::Stop);
            if tokio::time::timeout(Duration::from_secs(2), h.task)
                .await
                .is_err()
            {
                tracing::debug!("the task of console {id} did not stop in time");
            }
        }
    }

    pub(crate) fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    pub(crate) fn save_secrets(&self) {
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
                        if self.handle(r).await {
                            break;
                        }
                    }
                    None => break,
                },
                Some(e) = self.up_rx.recv() => self.on_console(e),
                Some(e) = self.events_rx.recv() => self.event(e).await,
            }
        }
        let ids: Vec<String> = self.consoles.keys().cloned().collect();
        for id in ids {
            self.stop(&id).await;
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    async fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the UniFi module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let step = self.setup_step(params).await;
                let _ = reply.send(Ok(step));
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

    /// Checks a command against the device as described, and passes it to
    /// its console's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let unknown = || RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device));
        let console = self
            .store
            .consoles
            .iter()
            .find_map(|c| {
                if c.removed.contains(&p.device) {
                    return None;
                }
                if c.followed.iter().any(|f| network::client_id(&f.mac) == p.device) {
                    let shape = network::describe_client(
                        "00:00:00:00:00:01",
                        "",
                        homesm_protocol::Availability::Online,
                    );
                    return Some((c.id.clone(), shape));
                }
                c.known
                    .iter()
                    .find(|d| d.device == p.device)
                    .map(|d| (c.id.clone(), d.clone()))
            })
            .ok_or_else(unknown)?;
        let (id, device) = console;
        let part = device.parts.iter().find(|x| x.part == p.part).ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} has no part {}", p.device, p.part),
            )
        })?;
        if !part.capabilities.iter().any(|c| c.capability == p.capability)
            || !takes(&p.capability, &p.command)
        {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!(
                    "{} of {} takes no {}.{}",
                    p.part, p.device, p.capability, p.command
                ),
            ));
        }
        if p.command == "set_level"
            && !p
                .args
                .get("level")
                .and_then(Data::as_f64)
                .is_some_and(|l| (0.0..=100.0).contains(&l))
        {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "a level of 0 to 100 is needed",
            ));
        }
        let h = self
            .consoles
            .get(&id)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "its console's login is missing; add it again"))?;
        h.tx.try_send(ToConsole::Command(Box::new(p)))
            .map_err(|_| RpcError::new(code::BUSY, "the console has too many commands waiting"))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let Some(i) = self.store.consoles.iter().position(|c| {
            c.followed.iter().any(|f| network::client_id(&f.mac) == id)
                || c.known.iter().any(|d| d.device == id)
        }) else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        };
        let c = &mut self.store.consoles[i];
        let note = if c.followed.iter().any(|f| network::client_id(&f.mac) == id) {
            c.followed.retain(|f| network::client_id(&f.mac) != id);
            ToConsole::Followed(c.followed.clone())
        } else {
            c.known.retain(|d| d.device != id);
            if !c.removed.iter().any(|r| r == id) {
                if c.removed.len() >= MAX_REMOVED {
                    c.removed.remove(0);
                }
                c.removed.push(id.to_owned());
            }
            ToConsole::Removed(c.removed.clone())
        };
        let console = c.id.clone();
        self.save();
        if let Some(h) = self.consoles.get(&console) {
            let _ = h.tx.try_send(note);
        }
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_console(&mut self, e: FromConsole) {
        match e {
            FromConsole::Known { console, devices } => {
                if let Some(c) = self.store.consoles.iter_mut().find(|c| c.id == console)
                    && c.known != devices
                {
                    c.known = devices;
                    self.save();
                }
            }
            FromConsole::Health {
                console,
                problem,
                untrusted,
            } => {
                let changed = match problem {
                    Some(p) => self.problems.insert(console.clone(), p.clone()) != Some(p),
                    None => self.problems.remove(&console).is_some(),
                };
                let flipped = if untrusted {
                    self.untrusted.insert(console)
                } else {
                    self.untrusted.remove(&console)
                };
                if changed || flipped {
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
    fn info_offers_three_flows() {
        let i = info();
        assert_eq!(i.id, "unifi");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, ["add", "follow", "forget"]);
        assert!(takes("camera", "snapshot"));
        assert!(!takes("camera", "turn_on"));
    }
}
