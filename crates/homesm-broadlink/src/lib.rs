//! homesm-broadlink: the Broadlink module (id `broadlink`), for Broadlink's
//! universal remotes on the home network: RM4 pro, RM4 mini, RM4C, RM mini 3,
//! RM pro and RM pro+, RM2 and the others of the RM family that speak the
//! same local protocol.
//!
//! - **The remotes** are found with Broadlink's hello, broadcast on UDP port
//!   80, or asked at an address; each is signed in to with Broadlink's
//!   default key and served by a task of its own (`device`), read every 60 s
//!   on an exact timer, as a Broadlink pushes nothing. An RM4's HTS2 cable
//!   sensor and an RM pro's thermometer are parts of the remote's device.
//! - **The remote-controlled devices** (a TV, an air conditioner, a gate)
//!   are kept as the hub module keeps its infrared ones: one part per
//!   learned button, each kept in the hub's form (`codes.rs`, its own file
//!   compiled here) and sent as a Broadlink code (`code`). Infrared buttons
//!   have the capability `infrared`; radio buttons (433 and 315 MHz)
//!   `radio_button`.
//!
//! The protocol is described in `docs/modules/broadlink.md`.

mod api;
#[cfg(test)]
mod broken_tests;
mod code;
/// The hub module's infrared codes (decoding the common protocols, building
/// their frames, Pronto), compiled from its own file, so that a button is
/// kept the same way in both modules.
#[allow(dead_code)]
#[path = "../../homesm-hub/src/codes.rs"]
mod codes;
mod device;
mod link;
mod models;
mod packet;
mod setup;
mod store;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStep, Step,
    code as err, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::device::{Broadlink, FromDevice, Job, Reach, ToDevice};
use crate::link::Link;
use crate::setup::{Event, Flow};
use crate::store::{Button, Buttons, Devices, RcDevice, Remote, Signal};

/// Timings in one learned infrared code, at most (the hub's limit).
pub const MAX_RAW: usize = 1024;
/// Timings in one learned radio code, at most.
const MAX_RADIO: usize = 2048;
/// Broadlink remotes at most; remote-controlled devices; buttons of one.
const MAX_REMOTES: usize = 32;
const MAX_DEVICES: usize = 64;
const MAX_BUTTONS: usize = 100;
/// Codes waiting to be sent by one remote, and other messages for its task.
const SENDS: usize = 16;
const CONTROL: usize = 8;
/// Notes from the remotes' tasks and from searches, at most.
const EVENTS: usize = 64;
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A remote that stops answering is looked for at most this often.
const LOST_SEARCH: Duration = Duration::from_secs(5 * 60);
/// A command's deadline is held to this, at most.
const MAX_DEADLINE: Duration = Duration::from_secs(600);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("broadlink", "Broadlink remotes", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Broadlink remote")
                .purpose(purpose::ADD)
                .connects(connects::LAN),
            SetupFlow::new("learn", "Learn a button")
                .purpose(purpose::ADD)
                .connects(connects::INFRARED),
            SetupFlow::new("forget", "Forget a learned button").connects(connects::INFRARED),
            SetupFlow::new("reconnect", "Reconnect a Broadlink remote")
                .purpose(purpose::RECONNECT)
                .connects(connects::LAN),
        ])
        .connects(&[connects::LAN, connects::INFRARED])
        .brands(&["Broadlink"])
}

/// Where and how the remotes are reached.
#[derive(Debug, Clone)]
struct Opts {
    /// The devices' port (`--port`, 80).
    port: u16,
    /// Where the search's hello goes (`--search a:p,b:p`, else the
    /// broadcast address).
    search: Vec<SocketAddr>,
    discovery: Duration,
    lost: Duration,
    device: device::Options,
}

fn arg<T: std::str::FromStr>(rest: &[String], name: &str) -> Option<T> {
    rest.iter()
        .position(|a| a == name)
        .and_then(|i| rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

fn ms(rest: &[String], name: &str, default: Duration) -> Duration {
    arg(rest, name).map(Duration::from_millis).unwrap_or(default)
}

fn options(rest: &[String]) -> Opts {
    let port = arg(rest, "--port").unwrap_or(80);
    let search = arg::<String>(rest, "--search")
        .map(|s| {
            s.split(',')
                .filter_map(|a| a.trim().parse().ok())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec![SocketAddr::from((Ipv4Addr::BROADCAST, port))]);
    Opts {
        port,
        search,
        discovery: ms(rest, "--discovery-ms", DISCOVERY),
        lost: ms(rest, "--lost-ms", LOST_SEARCH),
        device: device::Options {
            interval: ms(rest, "--interval-ms", device::INTERVAL),
            answer: ms(rest, "--answer-ms", device::ANSWER),
            learn: ms(rest, "--learn-ms", device::LEARN),
            poll: ms(rest, "--poll-ms", device::POLL),
        },
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("broadlink");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = options(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, opts);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle {
    control: mpsc::Sender<ToDevice>,
    jobs: mpsc::Sender<Job>,
    task: JoinHandle<()>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Opts,
    devices: Devices,
    buttons: Buttons,
    broken: Option<String>,
    tasks: HashMap<String, Handle>,
    reach: HashMap<String, Reach>,
    from_tx: mpsc::Sender<FromDevice>,
    from_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Names given in set-up, until the core has them (never written).
    names: HashMap<String, String>,
    /// The conversation each remote learns for.
    listening: HashMap<String, String>,
    last_lost_search: Option<Instant>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Opts) -> Module {
        let mut broken = Vec::new();
        let devices = store::load::<Devices>(&dir, store::DEVICES).unwrap_or_else(|e| {
            broken.push(e);
            Devices::default()
        });
        let buttons = store::load::<Buttons>(&dir, store::BUTTONS).unwrap_or_else(|e| {
            broken.push(e);
            Buttons::default()
        });
        let (from_tx, from_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            opts,
            devices,
            buttons,
            broken: (!broken.is_empty()).then(|| broken.join("; ")),
            tasks: HashMap::new(),
            reach: HashMap::new(),
            from_tx,
            from_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            names: HashMap::new(),
            listening: HashMap::new(),
            last_lost_search: None,
        }
    }

    fn start(&mut self) {
        for r in self.devices.remotes.clone() {
            self.spawn(&r);
        }
        for d in self.buttons.devices.clone() {
            self.announce_rc(&d);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!(
            "{} Broadlink remotes, {} remote-controlled devices",
            self.tasks.len(),
            self.buttons.devices.len()
        );
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        let mut locked: Vec<&String> = self
            .reach
            .iter()
            .filter(|(_, r)| **r == Reach::Locked)
            .map(|(id, _)| id)
            .collect();
        locked.sort();
        for id in locked {
            problems.push(setup::locked_text(&self.named(id), &self.remote_ip(id)));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join(" "))
        });
    }

    fn spawn(&mut self, r: &Remote) {
        let (Some(model), Some(mac), Ok(host)) = (
            models::find(r.devtype),
            link::mac_bytes(&r.mac),
            r.host.parse::<SocketAddr>(),
        ) else {
            tracing::warn!("{} cannot be served: {} at {}", r.id, r.devtype, r.host);
            return;
        };
        let (control, control_rx) = mpsc::channel(CONTROL);
        let (jobs, jobs_rx) = mpsc::channel(SENDS);
        let b = Broadlink::new(
            r.clone(),
            Link::new(host, mac, model, self.opts.device.answer),
            self.notifier.clone(),
            self.from_tx.clone(),
            self.opts.device,
        );
        let task = tokio::spawn(b.run(control_rx, jobs_rx));
        if let Some(old) = self.tasks.insert(r.id.clone(), Handle { control, jobs, task }) {
            old.task.abort();
        }
    }

    fn save_devices(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, store::DEVICES, &self.devices) {
            tracing::warn!("writing {} failed: {e}", store::DEVICES);
        }
    }

    fn save_buttons(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, store::BUTTONS, &self.buttons) {
            tracing::warn!("writing {} failed: {e}", store::BUTTONS);
        }
    }

    /// A remote-controlled device can be used while its Broadlink can.
    fn rc_availability(&self, via: &str) -> Availability {
        if !self.tasks.contains_key(via) {
            return Availability::Offline;
        }
        match self.reach.get(via) {
            Some(Reach::Online) => Availability::Online,
            None | Some(Reach::Unknown) => Availability::Unknown,
            Some(Reach::Offline | Reach::Locked) => Availability::Offline,
        }
    }

    fn announce_rc(&self, d: &RcDevice) {
        self.notifier.device(api::controlled(
            d,
            self.rc_availability(&d.via),
            self.names.get(&d.id),
        ));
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
                Some(e) = self.from_rx.recv() => self.on_device(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.tasks.values() {
            let _ = h.control.try_send(ToDevice::Stop);
        }
        for (_, h) in self.tasks.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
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
                    err::UNSUPPORTED_COMMAND,
                    "the Broadlink module has no long operations",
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
                    .map_err(|e| RpcError::new(err::INTERNAL, format!("backup failed: {e}")));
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

    /// The code that sends a button `presses` times.
    fn code_for(&self, d: &RcDevice, b: &Button, presses: u32) -> Vec<u8> {
        match (&b.radio, d.signal) {
            (Some(r), _) => {
                let repeat = ((u32::from(r.repeat) + 1) * presses).clamp(1, 256) - 1;
                code::build(r.kind, repeat as u8, &b.raw)
            }
            (None, Signal::Radio) => code::build(0xb2, (presses.clamp(1, 256) - 1) as u8, &b.raw),
            (None, Signal::Infrared) => {
                let (per_press, period) = codes::frames_per_press(b.code.as_ref());
                code::infrared(&b.frame(), presses * per_press, period)
            }
        }
    }

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        if self.devices.remotes.iter().any(|r| r.id == p.device) {
            return Err(RpcError::new(
                err::UNSUPPORTED_COMMAND,
                "a Broadlink takes no commands; its learned buttons do",
            ));
        }
        let d = self
            .buttons
            .devices
            .iter()
            .find(|d| d.id == p.device)
            .ok_or_else(|| RpcError::new(err::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let b = d.buttons.iter().find(|b| b.id == p.part).ok_or_else(|| {
            RpcError::new(
                err::UNKNOWN_DEVICE,
                format!("{} has no button {}", p.device, p.part),
            )
        })?;
        let cap = api::capability(d.signal);
        if p.capability != cap || p.command != "send" {
            return Err(RpcError::new(
                err::UNSUPPORTED_COMMAND,
                format!(
                    "a learned button has only {cap}.send, not {}.{}",
                    p.capability, p.command
                ),
            ));
        }
        let mut presses = 1u32;
        for (k, v) in &p.args {
            match (k.as_str(), v) {
                ("repeat", Data::Number(n)) if n.fract() == 0.0 && (1.0..=20.0).contains(n) => {
                    presses = *n as u32
                }
                ("repeat", _) => {
                    return Err(RpcError::new(
                        err::INVALID_ARGUMENTS,
                        "repeat is a whole number from 1 to 20",
                    ));
                }
                (other, _) => {
                    return Err(RpcError::new(
                        err::INVALID_ARGUMENTS,
                        format!("send takes no argument {other}"),
                    ));
                }
            }
        }
        if p.deadline_ms == 0 {
            return Err(RpcError::new(
                err::DEADLINE_PASSED,
                "the command's deadline has passed",
            ));
        }
        let what_remote = self.named(&d.via);
        let Some(h) = self.tasks.get(&d.via) else {
            return Err(RpcError::new(
                err::NOT_READY,
                "the Broadlink that sent it was removed; add it again",
            ));
        };
        match self.reach.get(&d.via) {
            Some(Reach::Online) => {}
            Some(Reach::Locked) => {
                return Err(RpcError::new(
                    err::NOT_READY,
                    format!("{what_remote} is locked in the Broadlink app"),
                ));
            }
            _ => {
                return Err(RpcError::new(
                    err::NOT_READY,
                    format!("{what_remote} does not answer"),
                ));
            }
        }
        let what = if presses > 1 {
            format!("{} ({presses} times)", b.label)
        } else {
            b.label.clone()
        };
        let model = what_remote.trim_start_matches("the ");
        let sent = match &b.radio {
            Some(r) => format!(
                "The {model} sent {what} by {}; a radio remote's signal gives no answer, so it is not confirmed.",
                setup::radio_words(r)
            ),
            None => format!(
                "The {model} sent {what} by infrared; infrared gives no answer, so it is not confirmed."
            ),
        };
        let job = Job {
            op: Some(p.op.clone()),
            code: self.code_for(d, b, presses),
            deadline: Some(Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_DEADLINE)),
            what,
            sent,
        };
        h.jobs
            .try_send(job)
            .map_err(|_| RpcError::new(err::BUSY, format!("{what_remote} is busy; try again")))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if let Some(i) = self.devices.remotes.iter().position(|r| r.id == id) {
            self.devices.remotes.remove(i);
            if let Some(h) = self.tasks.remove(id) {
                h.task.abort();
            }
            if let Some(flow) = self.listening.remove(id) {
                self.reset_flow(&flow);
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::error("The Broadlink was removed", Some("Learning stopped.".into())),
                ));
            }
            let was_locked = self.reach.remove(id) == Some(Reach::Locked);
            self.save_devices();
            self.notifier.removed(id);
            // What it sent stays, unusable until it is added again.
            for d in self.buttons.devices.clone() {
                if d.via == id {
                    self.notifier.availability(&d.id, Availability::Offline);
                }
            }
            if was_locked {
                self.report_health();
            }
            tracing::info!("removed {id}");
            return Ok(());
        }
        let before = self.buttons.devices.len();
        self.buttons.devices.retain(|d| d.id != id);
        if self.buttons.devices.len() == before {
            return Err(RpcError::new(err::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.names.remove(id);
        self.save_buttons();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, e: FromDevice) {
        match e {
            FromDevice::Reach { id, reach } => {
                if !self.tasks.contains_key(&id) {
                    return;
                }
                let before = self.rc_availability(&id);
                let was = self.reach.insert(id.clone(), reach);
                let now = self.rc_availability(&id);
                if before != now {
                    for d in &self.buttons.devices {
                        if d.via == id {
                            self.notifier.availability(&d.id, now);
                        }
                    }
                }
                if (was == Some(Reach::Locked)) != (reach == Reach::Locked) {
                    self.report_health();
                }
            }
            FromDevice::Changed { remote } => {
                if let Some(r) = self.devices.remotes.iter_mut().find(|r| r.id == remote.id) {
                    // Its address is the module's: a move may be on its way to the task.
                    let next = Remote {
                        host: r.host.clone(),
                        ..*remote
                    };
                    if *r != next {
                        *r = next;
                        self.save_devices();
                    }
                }
            }
            FromDevice::Lost { id } => {
                if self
                    .last_lost_search
                    .is_some_and(|t| t.elapsed() < self.opts.lost)
                {
                    return;
                }
                self.last_lost_search = Some(Instant::now());
                tracing::info!("{id} does not answer: looking for it on the network");
                let tx = self.events_tx.clone();
                let targets = self.opts.search.clone();
                let wait = self.opts.discovery;
                tokio::spawn(async move {
                    let found = setup::search(&targets, wait).await;
                    let _ = tx.send(Event::Relocated { found }).await;
                });
            }
            FromDevice::Learning { flow, news } => self.learning(flow, news),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_its_flows() {
        let i = info();
        assert_eq!(i.id, "broadlink");
        let ids: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["add", "learn", "forget", "reconnect"]);
        for f in &i.setup {
            if let Some(c) = &f.connects {
                assert!(i.connects.contains(c), "{}", f.id);
            }
        }
    }

    #[test]
    fn options_are_read() {
        let o = options(&[]);
        assert_eq!(o.port, 80);
        assert_eq!(
            o.search,
            vec!["255.255.255.255:80".parse::<SocketAddr>().unwrap()]
        );
        assert_eq!(o.device.interval, Duration::from_secs(60));
        let rest: Vec<String> = [
            "--port",
            "8080",
            "--search",
            "127.0.0.1:5001, 127.0.0.1:5002",
            "--interval-ms",
            "300",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = options(&rest);
        assert_eq!(o.port, 8080);
        assert_eq!(o.search.len(), 2);
        assert_eq!(o.device.interval, Duration::from_millis(300));
        let o = options(&["--port".to_string(), "8080".to_string()]);
        assert_eq!(
            o.search,
            vec!["255.255.255.255:8080".parse::<SocketAddr>().unwrap()]
        );
    }
}
