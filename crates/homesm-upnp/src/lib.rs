//! homesm-upnp: the UPnP module (id `upnp`): Sonos speakers, other UPnP
//! and DLNA media renderers, and routers with UPnP's Internet Gateway
//! Device (`docs/modules/upnp.md`).
//!
//! Devices are found with SSDP or added by address, and kept in
//! `devices.json` under ids made from their UDNs (a Sonos speaker's from
//! its MAC address). Each device gets a task that subscribes to the
//! changes of its services (GENA) and sends commands as SOAP actions; one
//! small HTTP server takes every device's changes, and one socket on port
//! 1900 hears devices announce themselves, so that a device that comes
//! back or moves to another address is followed at once.

#[cfg(test)]
mod broken_tests;
mod denon;
mod desc;
mod device;
mod gena;
mod http;
pub mod igd;
mod library;
mod media;
mod profile;
mod soap;
mod store;
mod url;

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Reply, Request, ssdp};
use homesm_protocol::{
    Choice, CommandParams, Health, HealthState, LibraryBrowseParams, LibraryPage, ModuleInfo, RpcError,
    SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::device::{Directory, FromDevice, Shared, Task, ToDevice};
use crate::profile::{Family, Profile};
use crate::soap::SoapError;
use crate::store::{Store, Stored};
use crate::url::Url;

/// Devices at most.
const MAX_DEVICES: usize = 64;
/// How long a media server has for one page of its library, within the
/// protocol's 5 s.
const BROWSE: Duration = Duration::from_millis(4500);
/// Commands queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks, searches and the network, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// Devices whose descriptions one search reads.
const MAX_FOUND: usize = 32;
/// The longest address `play_url` takes.
const MAX_PLAY_URL: usize = 1024;
/// What a search asks for.
const TARGETS: [&str; 5] = [
    "urn:schemas-upnp-org:device:ZonePlayer:1",
    "urn:schemas-upnp-org:device:MediaRenderer:1",
    "urn:schemas-upnp-org:device:MediaServer:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
];

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new(
        "upnp",
        "Sonos, media players and routers",
        env!("CARGO_PKG_VERSION"),
    )
    .offers(&["setup", "remove", "library"])
    .setup(vec![
        SetupFlow::new("add", "Add a speaker, media player or router").purpose(purpose::ADD),
    ])
    .connects(&[connects::LAN])
    .brands(&["Sonos", "Denon", "Marantz", "Yamaha", "DLNA", "FRITZ!Box"])
}

/// The module's own options, after the kit's.
#[derive(Debug, Clone)]
struct Options {
    /// How long a search listens.
    discovery: Duration,
    /// Where searches go: SSDP's group, or one address in tests.
    ssdp_to: SocketAddr,
    /// The port announcements are heard on; 0 hears none.
    ssdp_port: u16,
    /// The port of the events server; 0 lets the system choose.
    events_port: u16,
    /// How often a router's counters are read (`--counters-ms`, for tests).
    counters_every: Duration,
    /// A Denon or Marantz receiver's control port (`--denon-port`, for tests).
    denon_port: u16,
}

impl Options {
    fn parse(rest: &[String]) -> Options {
        let val = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        Options {
            discovery: val("--discovery-ms")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(DISCOVERY),
            ssdp_to: val("--ssdp-to")
                .and_then(|v| v.parse().ok())
                .unwrap_or(SocketAddr::V4(ssdp::GROUP)),
            ssdp_port: val("--ssdp-port")
                .and_then(|v| v.parse().ok())
                .unwrap_or(ssdp::PORT),
            events_port: val("--events-port").and_then(|v| v.parse().ok()).unwrap_or(0),
            counters_every: val("--counters-ms")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .filter(|d| *d >= Duration::from_millis(100))
                .unwrap_or(device::COUNTERS_EVERY),
            denon_port: val("--denon-port")
                .and_then(|v| v.parse().ok())
                .unwrap_or(denon::PORT),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("upnp");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::parse(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, opts).await;
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// A device someone can pick.
#[derive(Debug, Clone)]
struct Found {
    profile: Profile,
}

impl Found {
    fn id(&self) -> String {
        self.profile.device_id()
    }
    fn host(&self) -> String {
        Url::parse(&self.profile.location)
            .map(|u| u.host)
            .unwrap_or_default()
    }
}

enum Event {
    Found { flow: String, found: Vec<Found> },
    Ssdp(ssdp::Message),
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
    /// A receiver's control port answers.
    control: Arc<AtomicBool>,
    profile: Profile,
    boot_id: Option<u32>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    store: Store,
    broken: Option<String>,
    /// Why changes cannot arrive, or announcements are not heard.
    events_failed: Option<String>,
    hearing_failed: Option<String>,
    shared: Shared,
    server: Option<JoinHandle<()>>,
    listener: Option<JoinHandle<()>>,
    devices: HashMap<String, Handle>,
    up_tx: mpsc::Sender<FromDevice>,
    up_rx: mpsc::Receiver<FromDevice>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn progress(text: &str) -> Step {
    Step::progress(
        "Looking for speakers, players and routers",
        Some(text.into()),
        0.0,
    )
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(
            text.unwrap_or_else(|| {
                "Its IP address, or the address of its UPnP description (http://…).".into()
            }),
        ),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": 1024,
                    "description": "Such as 192.168.1.20 or http://192.168.1.1:5000/rootDesc.xml"
                }
            }
        }),
    )
}

fn family_title(f: Family) -> &'static str {
    match f {
        Family::Sonos => "Sonos speaker",
        Family::Renderer => "Media player",
        Family::Router => "Router",
        Family::Server => "Media server",
    }
}

/// Reads the descriptions at `locations` and keeps the devices this module
/// serves, one per device. Sonos speakers that are part of another (a sub,
/// a surround, the second of a pair) are left out.
async fn describe(locations: Vec<String>, directory: &Directory) -> Vec<Found> {
    let reads = locations.into_iter().take(MAX_FOUND).map(|loc| async move {
        let url = Url::parse(&loc)?;
        let text = http::get(&url, desc::MAX_DESCRIPTION).await.ok()?;
        let root = desc::parse(&url, &text).ok()?;
        Profile::from_description(&url, &root)
    });
    let mut seen = HashSet::new();
    let found: Vec<Found> = futures_util::future::join_all(reads)
        .await
        .into_iter()
        .flatten()
        .filter(|p| seen.insert(p.device_id()))
        .map(|profile| Found { profile })
        .collect();
    let mut hidden = HashSet::new();
    if let Some(g) = found.iter().find_map(|f| {
        f.profile
            .groups
            .as_ref()
            .and_then(|g| g.control_url().map(|u| (u, g.service_type.clone())))
    }) && let Ok(a) = soap::call(&g.0, &g.1, "GetZoneGroupState", &[]).await
        && let Some(state) = soap::arg(&a, "ZoneGroupState")
        && let Ok(members) = media::zone_groups(state)
    {
        for m in members {
            if let Some(loc) = &m.location {
                directory.put(&m.id, loc);
            }
            if m.invisible {
                hidden.insert(m.id);
            }
        }
    }
    found
        .into_iter()
        .filter(|f| {
            f.profile.family != Family::Sonos
                || media::rincon(&f.profile.udn).is_none_or(|r| !hidden.contains(r))
        })
        .collect()
}

/// Asks the network, or one address, for the devices this module serves.
async fn search(to: SocketAddr, wait: Duration, directory: Directory) -> Vec<Found> {
    let answers = match ssdp::search(&TARGETS, to, wait).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!("the SSDP search failed: {e}");
            Vec::new()
        }
    };
    let mut locations = Vec::new();
    for a in answers {
        if let Some(loc) = &a.location
            && !locations.contains(loc)
        {
            if let Some(r) = media::rincon(a.udn()) {
                directory.put(r, loc);
            }
            locations.push(loc.clone());
        }
    }
    describe(locations, &directory).await
}

/// The devices at an address a person entered: a description's address,
/// or a host that is asked directly, and as a Sonos speaker.
async fn probe(address: String, wait: Duration, directory: Directory) -> Vec<Found> {
    if address.starts_with("http://") || address.starts_with("HTTP://") {
        return describe(vec![address], &directory).await;
    }
    let mut found = Vec::new();
    let host = address.trim_end_matches('/').to_owned();
    if let Ok(mut addrs) = tokio::net::lookup_host((host.as_str(), ssdp::PORT)).await
        && let Some(to) = addrs.find(SocketAddr::is_ipv4)
    {
        found = search(to, wait, directory.clone()).await;
    }
    if found.is_empty() {
        found = describe(
            vec![format!("http://{host}:1400/xml/device_description.xml")],
            &directory,
        )
        .await;
    }
    found
}

impl Module {
    async fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        let routes = gena::Routes::default();
        let mut events_failed = None;
        let mut port = 0;
        let mut server = None;
        match tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, opts.events_port)).await {
            Ok(l) => {
                port = l.local_addr().map(|a| a.port()).unwrap_or(0);
                tracing::info!("devices' changes arrive on port {port}");
                server = Some(tokio::spawn(gena::serve(l, routes.clone())));
            }
            Err(e) => events_failed = Some(format!("the port for changes cannot be opened: {e}")),
        }
        let mut hearing_failed = None;
        let mut listener = None;
        if opts.ssdp_port != 0 {
            match ssdp::Listener::bind(opts.ssdp_port) {
                Ok(mut l) => {
                    let tx = events_tx.clone();
                    listener = Some(tokio::spawn(async move {
                        loop {
                            match l.next().await {
                                // A busy module drops announcements; they repeat.
                                Ok((m, _)) => {
                                    let _ = tx.try_send(Event::Ssdp(m));
                                }
                                Err(e) => {
                                    tracing::debug!("announcements: {e}");
                                    tokio::time::sleep(Duration::from_secs(1)).await;
                                }
                            }
                        }
                    }));
                }
                Err(e) => {
                    hearing_failed = Some(format!(
                        "devices' announcements cannot be heard on port {} ({e}); a device that moves to \
                         another address is found again only by adding it again",
                        opts.ssdp_port
                    ))
                }
            }
        }
        let counters_every = opts.counters_every;
        let denon_port = opts.denon_port;
        Module {
            notifier,
            dir,
            opts,
            store,
            broken,
            events_failed,
            hearing_failed,
            shared: Shared {
                routes,
                port,
                directory: Directory::default(),
                counters_every,
                denon_port,
            },
            server,
            listener,
            devices: HashMap::new(),
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.spawn(s, false);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} devices", self.devices.len());
        self.notifier.health(self.health());
    }

    fn health(&self) -> Health {
        let (state, detail) = if let Some(e) = &self.events_failed {
            (
                HealthState::Failing,
                Some(format!("{e}; no device's changes arrive")),
            )
        } else if let Some(why) = &self.broken {
            (
                HealthState::Degraded,
                Some(format!("{why}; fix or remove the file, then restart the module")),
            )
        } else if let Some(e) = &self.hearing_failed {
            (HealthState::Degraded, Some(e.clone()))
        } else {
            (HealthState::Ok, None)
        };
        Health::new(state).detail(detail)
    }

    fn spawn(&mut self, s: Stored, first: bool) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let online = Arc::new(AtomicBool::new(false));
        let control = Arc::new(AtomicBool::new(false));
        let task = Task::new(
            s.id.clone(),
            s.profile.clone(),
            online.clone(),
            control.clone(),
            self.notifier.clone(),
            self.up_tx.clone(),
            self.shared.clone(),
            first,
        );
        let stop = Arc::new(Notify::new());
        let task = tokio::spawn(task.run(rx, stop.clone()));
        self.devices.insert(
            s.id,
            Handle {
                tx,
                stop,
                task,
                online,
                control,
                profile: s.profile,
                boot_id: None,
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
        for t in [self.server.take(), self.listener.take()].into_iter().flatten() {
            t.abort();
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
                    "the UPnP module has no long operations",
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
            Request::LibraryBrowse { params, reply } => self.browse(params, reply),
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

    /// One page of a media server's folder, asked of the server within the
    /// protocol's 5 s; the top folder's count is reported as `items` too.
    fn browse(&mut self, p: LibraryBrowseParams, reply: Reply<LibraryPage>) {
        let found = self.devices.get(&p.device).and_then(|h| {
            let d = h.profile.directory.clone().filter(|_| p.part == "main")?;
            Some((d, h.online.load(Ordering::Relaxed)))
        });
        let Some((d, online)) = found else {
            let _ = reply.send(Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("{} has no library at {}", p.device, p.part),
            )));
            return;
        };
        let Some(control) = d.control_url().filter(|_| online) else {
            let _ = reply.send(Err(RpcError::new(
                code::NOT_READY,
                "the media server cannot be reached",
            )));
            return;
        };
        let container = p.container.clone().unwrap_or_else(|| "0".into());
        if container.len() > library::MAX_ID {
            let _ = reply.send(Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "a folder's id is at most 256 characters",
            )));
            return;
        }
        let notifier = self.notifier.clone();
        let (device, start, count) = (p.device.clone(), p.start, p.count());
        tokio::spawn(async move {
            let r = tokio::time::timeout(
                BROWSE,
                library::browse(&control, &d.service_type, &container, start, count),
            )
            .await;
            let answer = match r {
                Ok(Ok((items, total))) => {
                    if container == "0" {
                        notifier.value(
                            &device,
                            "main",
                            "media_library",
                            "items",
                            Data::Number(f64::from(total)),
                        );
                    }
                    Ok(LibraryPage::new(container, total, start, items))
                }
                Ok(Err(SoapError::Refused {
                    code: library::NO_SUCH_OBJECT,
                    ..
                })) => Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("the server has no folder {container}"),
                )),
                Ok(Err(e)) => Err(RpcError::new(
                    code::NOT_READY,
                    format!("the media server did not answer: {e}"),
                )),
                Err(_) => Err(RpcError::new(
                    code::NOT_READY,
                    "the media server did not answer in time",
                )),
            };
            let _ = reply.send(answer);
        });
    }

    /// Checks a command at once and hands it to the device's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let h = self
            .devices
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        check(&h.profile, &p)?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let by_control = device::by_control(&h.profile, &p) && h.control.load(Ordering::Relaxed);
        if !h.online.load(Ordering::Relaxed) && !by_control {
            return Err(RpcError::new(
                code::NOT_READY,
                format!("the {} cannot be reached", h.profile.family.noun()),
            ));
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
        // says follows its removal; it ends its subscriptions on the way.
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
        self.store.devices.retain(|d| d.id != id);
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_device(&mut self, u: FromDevice) {
        match u {
            FromDevice::Profile { id, profile } => {
                if let Some(h) = self.devices.get_mut(&id) {
                    h.profile = (*profile).clone();
                }
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && s.profile != *profile
                {
                    s.profile = *profile;
                    self.save();
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Ssdp(m) => self.heard(m),
            Event::Found { flow, found } => {
                let Some(f) = self.flows.get(&flow) else { return };
                if !matches!(f.state, FlowState::Searching | FlowState::Probing) {
                    return;
                }
                let probing = matches!(f.state, FlowState::Probing);
                let step = if probing && found.len() == 1 {
                    self.flows.remove(&flow);
                    self.add(vec![found[0].clone()])
                } else if probing && found.is_empty() {
                    self.set_state(&flow, FlowState::Address);
                    address_step(Some(
                        "No speaker, media player or router this module serves answered there.".into(),
                    ))
                } else {
                    let step = self.pick_step(&found, None);
                    self.set_state(&flow, FlowState::Pick(found));
                    step
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// An announcement: a device that came back, moved or started again.
    fn heard(&mut self, m: ssdp::Message) {
        if let (Some(r), Some(loc)) = (media::rincon(m.udn()), &m.location) {
            self.shared.directory.put(r, loc);
        }
        let udn = m.udn();
        for h in self.devices.values_mut() {
            if h.profile.udn != udn {
                continue;
            }
            match m.kind {
                ssdp::Kind::ByeBye => {
                    let _ = h.tx.try_send(ToDevice::Gone);
                }
                _ => {
                    let Some(loc) = m.location.clone() else { continue };
                    let restarted = m.boot_id.is_some() && h.boot_id.is_some() && m.boot_id != h.boot_id;
                    if m.boot_id.is_some() {
                        h.boot_id = m.boot_id;
                    }
                    if !h.online.load(Ordering::Relaxed) || loc != h.profile.location || restarted {
                        let _ = h.tx.try_send(ToDevice::Seen {
                            location: loc.clone(),
                            boot_id: m.boot_id,
                        });
                        h.profile.location = loc;
                    }
                }
            }
        }
    }

    /// Adds devices, or gives one already here its new address.
    fn add(&mut self, found: Vec<Found>) -> Step {
        let mut added = Vec::new();
        let mut moved = Vec::new();
        let mut full = false;
        for f in found {
            let id = f.id();
            let name = if f.profile.name.is_empty() {
                family_title(f.profile.family).to_owned()
            } else {
                f.profile.name.clone()
            };
            if let Some(h) = self.devices.get_mut(&id) {
                let _ = h.tx.try_send(ToDevice::Seen {
                    location: f.profile.location.clone(),
                    boot_id: None,
                });
                moved.push(name);
                continue;
            }
            if self.devices.len() >= MAX_DEVICES {
                full = true;
                continue;
            }
            let s = Stored {
                id: id.clone(),
                profile: f.profile.clone(),
            };
            self.store.devices.push(s.clone());
            self.spawn(s, true);
            tracing::info!("added {id} at {}", f.host());
            added.push(name);
        }
        self.save();
        if full && added.is_empty() {
            return Step::error(
                "No more devices",
                Some(format!("This module serves at most {MAX_DEVICES} devices.")),
            );
        }
        match (added.as_slice(), moved.as_slice()) {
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
                let p = &f.profile;
                let here = if self.devices.contains_key(&f.id()) {
                    ", already added"
                } else {
                    ""
                };
                let model = if p.model.is_empty() || p.model == p.name {
                    String::new()
                } else {
                    format!(", {}", p.model)
                };
                Choice::new(
                    f.id(),
                    if p.name.is_empty() {
                        family_title(p.family).into()
                    } else {
                        p.name.clone()
                    },
                )
                .text(format!("{}{model}, {}{here}", family_title(p.family), f.host()))
            })
            .collect();
        let new = found
            .iter()
            .filter(|f| !self.devices.contains_key(&f.id()))
            .count();
        if new > 1 {
            choices.push(Choice::new("all", format!("All {new} new ones")));
        }
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "Nothing this module serves answered on this network.".to_owned(),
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
        let (tx, to, wait, dir) = (
            self.events_tx.clone(),
            self.opts.ssdp_to,
            self.opts.discovery,
            self.shared.directory.clone(),
        );
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let found = search(to, wait, dir).await;
            let _ = tx.send(Event::Found { flow, found }).await;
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
                        .filter(|f| !self.devices.contains_key(&f.id()))
                        .collect();
                    self.add(new)
                }
                Some(c) => match found.iter().find(|f| f.id() == c) {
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
                    .filter(|a| !a.is_empty() && a.len() <= 1024 && !a.contains(char::is_whitespace))
                    .map(str::to_owned);
                match address {
                    None => address_step(Some("An address such as 192.168.1.20 is needed.".into())),
                    Some(a) if a.contains("://") && Url::parse(&a).is_none() => {
                        address_step(Some("A description's address starts with http://.".into()))
                    }
                    Some(a) => {
                        self.set_state(&flow_id, FlowState::Probing);
                        let (tx, wait, dir) = (
                            self.events_tx.clone(),
                            self.opts.discovery.min(Duration::from_secs(2)),
                            self.shared.directory.clone(),
                        );
                        let flow = flow_id.clone();
                        tokio::spawn(async move {
                            let found = probe(a, wait, dir).await;
                            let _ = tx.send(Event::Found { flow, found }).await;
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
    /// The server, the listener and the devices' tasks end with the module.
    fn drop(&mut self) {
        for t in [self.server.take(), self.listener.take()].into_iter().flatten() {
            t.abort();
        }
        for h in self.devices.values() {
            h.task.abort();
        }
    }
}

/// Checks a command against what the device can do: 1002 for a command it
/// does not have, 1003 for arguments that are missing, unknown, of the
/// wrong type or out of range.
fn check(p: &Profile, c: &CommandParams) -> Result<(), RpcError> {
    let unsupported = |m: String| Err(RpcError::new(code::UNSUPPORTED_COMMAND, m));
    let invalid = |arg: &str, m: String| {
        Err(RpcError::new(code::INVALID_ARGUMENTS, m).with_data(json!({ "argument": arg })))
    };
    let parts = p.parts();
    let Some(part) = parts.iter().find(|x| x.part == c.part) else {
        return unsupported(format!("the device has no part {}", c.part));
    };
    let Some(pc) = part.capabilities.iter().find(|x| x.capability == c.capability) else {
        return unsupported(format!("the device has no capability {}", c.capability));
    };
    let needs: &[&str] = match (c.capability.as_str(), c.command.as_str()) {
        ("media_playback", "play" | "stop" | "pause" | "next" | "previous") => &[],
        ("media_playback", "play_url") => &["url"],
        ("volume", "set_volume") => &["volume"],
        ("volume", "mute") => &["muted"],
        ("onoff", "turn_on" | "turn_off" | "toggle") => &[],
        ("choice", "choose") => &["option"],
        (cap, cmd) => return unsupported(format!("{cap} has no command {cmd} here")),
    };
    // A receiver's volume and mute go over its control protocol.
    let by_control = p.receiver.is_some() && c.capability == "volume";
    let action = match c.command.as_str() {
        "next" => Some("Next"),
        "previous" => Some("Previous"),
        "stop" => Some("Stop"),
        "mute" if !by_control => Some("SetMute"),
        _ => None,
    };
    if action.is_some_and(|a| !p.has(a)) {
        return unsupported(format!("the {} has no {}", p.family.noun(), c.command));
    }
    if c.command == "play_url" && !pc.features.iter().any(|f| f == "play_url") {
        return unsupported(format!("the {} cannot play an address", p.family.noun()));
    }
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
            ("option", Some(Data::Text(o))) => {
                let known = pc
                    .limits
                    .get("option")
                    .and_then(|l| l.options.as_ref())
                    .is_some_and(|os| os.contains(o));
                if !known {
                    return invalid("option", format!("{} has no option {o}", c.part));
                }
            }
            (n, Some(_)) => return invalid(n, format!("{n} has the wrong type")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "upnp");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn options_are_read() {
        let o = Options::parse(&[
            "--discovery-ms".into(),
            "300".into(),
            "--ssdp-to".into(),
            "127.0.0.1:41900".into(),
            "--ssdp-port".into(),
            "0".into(),
        ]);
        assert_eq!(o.discovery, Duration::from_millis(300));
        assert_eq!(o.ssdp_to.port(), 41900);
        assert_eq!(o.ssdp_port, 0);
        assert_eq!(o.events_port, 0);
        let d = Options::parse(&[]);
        assert_eq!(d.ssdp_to, SocketAddr::V4(ssdp::GROUP));
        assert_eq!(d.ssdp_port, 1900);
    }

    fn sonos() -> Profile {
        let loc = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        let d = desc::parse(&loc, include_str!("../tests/data/sonos-one.xml")).unwrap();
        Profile::from_description(&loc, &d).unwrap()
    }

    fn cmd(cap: &str, command: &str, args: &[(&str, Data)]) -> CommandParams {
        CommandParams::new("op", "sonos_48a6b8c3d2e1", "main", cap, command)
            .args(
                args.iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect::<BTreeMap<_, _>>(),
            )
            .cause(homesm_base::Cause::new(homesm_base::CauseBy::Person, "p"))
    }

    #[test]
    fn commands_are_checked() {
        let p = sonos();
        assert!(check(&p, &cmd("media_playback", "play", &[])).is_ok());
        assert!(
            check(
                &p,
                &cmd("volume", "set_volume", &[("volume", Data::Number(30.0))])
            )
            .is_ok()
        );
        let url = Data::Text("http://radio.example.org/live.mp3".into());
        assert!(check(&p, &cmd("media_playback", "play_url", &[("url", url)])).is_ok());
        let code_of = |c: CommandParams| check(&p, &c).unwrap_err().code;
        assert_eq!(code_of(cmd("onoff", "turn_on", &[])), 1002);
        assert_eq!(code_of(cmd("media_playback", "seek", &[])), 1002);
        assert_eq!(
            code_of(cmd("volume", "set_volume", &[("volume", Data::Number(101.0))])),
            1003
        );
        assert_eq!(code_of(cmd("volume", "set_volume", &[])), 1003);
        assert_eq!(
            code_of(cmd("volume", "mute", &[("muted", Data::Number(1.0))])),
            1003
        );
        assert_eq!(
            code_of(cmd("media_playback", "play", &[("x", Data::Bool(true))])),
            1003
        );
        let ftp = Data::Text("ftp://x/y".into());
        assert_eq!(code_of(cmd("media_playback", "play_url", &[("url", ftp)])), 1003);
        let mut r = sonos();
        r.family = Family::Renderer;
        r.missing = vec!["Next".into(), "SetAVTransportURI".into()];
        assert_eq!(
            check(&r, &cmd("media_playback", "next", &[])).unwrap_err().code,
            1002
        );
        let url = Data::Text("http://x/y.mp3".into());
        assert_eq!(
            check(&r, &cmd("media_playback", "play_url", &[("url", url)]))
                .unwrap_err()
                .code,
            1002
        );
    }
}
