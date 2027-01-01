//! homesm-fritz: the FRITZ!Box module (id `fritz`, `docs/modules/fritz.md`):
//! AVM's FRITZ!Box on the home network, through its two interfaces for
//! programs, signed in with one FRITZ!Box user:
//!
//! - TR-064 (SOAP on port 49000, HTTP digest authentication): the box as a
//!   router, with its internet line's state and speeds, its running time,
//!   its guest Wi-Fi switched on and off, a restart, and the hosts a person
//!   follows as presence;
//! - AHA-HTTP (its web interface, a session signed in with PBKDF2): its
//!   FRITZ!SmartHome devices, by their AIN: DECT plugs with their power and
//!   energy, radiator valves, buttons, blinds, lamps and door sensors.
//!
//! The box pushes nothing to a client, so each box gets a task that reads
//! TR-064 every 30 seconds and the smart home every 10, on exact timers, and
//! again at once after a command. Boxes are found with an SSDP search for
//! TR-064's device type, or added by address, and kept in `boxes.json`.

mod aha;
mod auth;
#[cfg(test)]
mod broken_tests;
mod checks;
mod fritzbox;
mod model;
mod setup;
mod store;
mod tr064;
mod xml;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::fritzbox::{FritzBox, FromBox, Login, Timing, ToBox};
use crate::setup::{Event, Flow};
use crate::store::{Store, Stored};

/// Boxes at most: a home's FRITZ!Box and its repeaters.
const MAX_BOXES: usize = 4;
/// Hosts followed as presence, at most, over all boxes.
const MAX_FOLLOWED: usize = 32;
/// Messages queued for one box's task, at most.
const BOX_QUEUE: usize = 16;
/// Notes from the boxes' tasks and from set-up's searches, at most.
const EVENTS: usize = 32;
/// How long an SSDP search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("fritz", "FRITZ!Box", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a FRITZ!Box").purpose(purpose::ADD),
            SetupFlow::new("follow", "Follow a phone the FRITZ!Box sees").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["FRITZ!Box", "AVM", "FRITZ!DECT", "FRITZ!SmartHome"])
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// What tests shorten: the search, the timers, TR-064's port.
#[derive(Debug, Clone, Copy)]
struct Settings {
    discovery: Duration,
    tr: Duration,
    aha: Duration,
    /// Overrides the store's away time (tests).
    away: Option<Duration>,
    tr064_port: u16,
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("fritz");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let ms = |name: &str| arg::<u64>(&args, name).map(Duration::from_millis);
    let settings = Settings {
        discovery: ms("--discovery-ms").unwrap_or(DISCOVERY),
        tr: ms("--tr-interval-ms").unwrap_or(fritzbox::TR_INTERVAL),
        aha: ms("--aha-interval-ms").unwrap_or(fritzbox::AHA_INTERVAL),
        away: ms("--away-ms"),
        tr064_port: arg(&args, "--tr064-port").unwrap_or(tr064::PORT),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, settings);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle {
    tx: mpsc::Sender<ToBox>,
    task: JoinHandle<()>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    settings: Settings,
    store: Store,
    broken: Option<String>,
    boxes: HashMap<String, Handle>,
    from_tx: mpsc::Sender<FromBox>,
    from_rx: mpsc::Receiver<FromBox>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// What needs a person, per box.
    problems: BTreeMap<String, String>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, settings: Settings) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (from_tx, from_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            settings,
            store,
            broken,
            boxes: HashMap::new(),
            from_tx,
            from_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            problems: BTreeMap::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.boxes.clone() {
            self.spawn(&s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} boxes", self.boxes.len());
        self.report_health();
    }

    fn away(&self) -> Duration {
        self.settings
            .away
            .unwrap_or(Duration::from_secs(self.store.away_minutes.clamp(1, 30) * 60))
    }

    fn login(s: &Stored) -> Login {
        Login {
            host: s.host.clone(),
            web_port: s.web_port,
            tr064_port: s.tr064_port,
            user: s.user.clone(),
            password: s.password.clone(),
        }
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(BOX_QUEUE);
        let b = FritzBox::new(
            s.id.clone(),
            s.serial.clone(),
            &Self::login(s),
            s.profile.clone(),
            s.dect.clone(),
            s.ignored.clone(),
            s.hosts.clone(),
            Timing {
                tr: self.settings.tr,
                aha: self.settings.aha,
                away: self.away(),
            },
            self.notifier.clone(),
            self.from_tx.clone(),
        );
        let task = tokio::spawn(b.run(rx));
        self.boxes.insert(s.id.clone(), Handle { tx, task });
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        problems.extend(self.problems.values().cloned());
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
                Some(e) = self.from_rx.recv() => self.on_box(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.boxes.values() {
            let _ = h.tx.try_send(ToBox::Stop);
        }
        for (_, h) in self.boxes.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        tracing::info!("stopped");
    }

    /// The box a device belongs to.
    fn owner(&self, device: &str) -> Option<&Stored> {
        self.store.boxes.iter().find(|b| {
            b.id == device
                || b.hosts.iter().any(|h| model::host_id(&h.mac) == device)
                || b.dect.iter().any(|d| model::dect_id(&d.ain) == device)
        })
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let target = self.owner(&params.device).map(|b| b.id.clone());
                match target.and_then(|id| self.boxes.get(&id)) {
                    Some(h) => {
                        if let Err(e) = h.tx.try_send(ToBox::Command(Box::new(params), reply)) {
                            let reply = match e {
                                mpsc::error::TrySendError::Full(ToBox::Command(_, r))
                                | mpsc::error::TrySendError::Closed(ToBox::Command(_, r)) => Some(r),
                                _ => None,
                            };
                            if let Some(r) = reply {
                                let _ = r.send(Err(RpcError::new(code::BUSY, "the FRITZ!Box is busy")));
                            }
                        }
                    }
                    None => {
                        let _ = reply.send(Err(RpcError::new(
                            code::UNKNOWN_DEVICE,
                            format!("no device {}", params.device),
                        )));
                    }
                }
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the FRITZ!Box module has no long operations",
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

    /// Removes a box with everything it knows, a followed host, or a smart
    /// home device (which the box keeps listing: it is not reported again).
    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let unknown = || RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}"));
        let i = self
            .store
            .boxes
            .iter()
            .position(|b| {
                b.id == id
                    || b.hosts.iter().any(|h| model::host_id(&h.mac) == id)
                    || b.dect.iter().any(|d| model::dect_id(&d.ain) == id)
            })
            .ok_or_else(unknown)?;
        let b = &mut self.store.boxes[i];
        if b.id == id {
            let b = self.store.boxes.remove(i);
            if let Some(h) = self.boxes.remove(&b.id) {
                let _ = h.tx.try_send(ToBox::Stop);
                h.task.abort();
            }
            for h in &b.hosts {
                self.notifier.removed(&model::host_id(&h.mac));
            }
            for d in &b.dect {
                if model::describe_dect(d, &b.id).is_some() {
                    self.notifier.removed(&model::dect_id(&d.ain));
                }
            }
            self.notifier.removed(&b.id);
            if self.problems.remove(&b.id).is_some() {
                self.report_health();
            }
        } else if let Some(h) = b.hosts.iter().position(|h| model::host_id(&h.mac) == id) {
            b.hosts.remove(h);
            let hosts = b.hosts.clone();
            let box_id = b.id.clone();
            if let Some(h) = self.boxes.get(&box_id) {
                let _ = h.tx.try_send(ToBox::Hosts(hosts));
            }
            self.notifier.removed(id);
        } else if let Some(d) = b.dect.iter().position(|d| model::dect_id(&d.ain) == id) {
            let d = b.dect.remove(d);
            if !b.ignored.contains(&d.ain) && b.ignored.len() < aha::MAX_DEVICES {
                b.ignored.push(d.ain);
            }
            let ignored = b.ignored.clone();
            let box_id = b.id.clone();
            if let Some(h) = self.boxes.get(&box_id) {
                let _ = h.tx.try_send(ToBox::Ignored(ignored));
            }
            self.notifier.removed(id);
        }
        self.save();
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_box(&mut self, e: FromBox) {
        match e {
            FromBox::Profile { id, profile } => {
                if let Some(s) = self.store.boxes.iter_mut().find(|b| b.id == id)
                    && s.profile != profile
                {
                    s.profile = profile;
                    self.save();
                }
            }
            FromBox::Dect { id, dect } => {
                if let Some(s) = self.store.boxes.iter_mut().find(|b| b.id == id)
                    && s.dect != dect
                {
                    s.dect = dect;
                    self.save();
                }
            }
            FromBox::Problem { id, problem } => {
                let changed = match problem {
                    Some(p) if self.boxes.contains_key(&id) => self.problems.insert(id, p.clone()) != Some(p),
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
    fn info_offers_two_flows() {
        let i = info();
        assert_eq!(i.id, "fritz");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, ["add", "follow"]);
    }
}
