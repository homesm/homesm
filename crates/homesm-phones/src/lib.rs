//! homesm-phones: the phones module (id `phones`), "Phones on the Wi-Fi".
//!
//! It finds a household's phones on the home network and reports each as a
//! device of kind `phone` with one part, `main`, carrying the capability
//! `presence` (`present`), for homes without HomeSM's own phone app. A phone
//! is followed by its per-network private (randomised) MAC, never by a name:
//! the module keeps no names, rooms or rights, and the core links a phone to
//! a person ([docs/modules/phones.md](../../../docs/modules/phones.md)).
//!
//! How it sees a phone, without polling where it can:
//! - the kernel's neighbour table over rtnetlink (one dump, then its changes
//!   pushed), which needs no privilege;
//! - one probe per followed phone every 30 s on an exact timer: a UDP
//!   datagram the kernel resolves by ARP (IPv4) or neighbour solicitation
//!   (IPv6), so a phone that keeps answering ARP while asleep stays present;
//! - where it holds `CAP_NET_RAW`, a packet socket the kernel delivers only
//!   ARP frames to, so a phone that joins is heard within a second.
//!
//! The capability is needed only for the listener, so the module runs as its
//! own process and the core gets no such right. Without it the module still
//! works in a reduced mode (the neighbour table and the UDP probes) and says
//! so in its health. On a system that is not Linux it reports that it is not
//! supported, and the workspace still builds there.

mod setup;
mod store;
mod tracker;

#[cfg(target_os = "linux")]
mod linux;

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Device, Health, HealthState, Identifier, ModuleInfo, Network, NetworkState, Part,
    PartCapability, RpcError, SetupFlow, SetupStep, code, connects, possession, purpose,
};
use tokio::sync::mpsc;

use crate::store::{Store, Stored};
use crate::tracker::{Candidate, Heard, Mac, Neigh, Seen, Tracker, mac_colons, mac_hex};

/// One probe per followed phone on this exact timer.
const PROBE_EVERY: Duration = Duration::from_secs(30);
/// The sweep for a phone that came back on a new address runs no more often.
const SWEEP_EVERY: Duration = Duration::from_secs(5 * 60);
/// Open set-up conversations remembered at most.
const MAX_FLOWS: usize = 8;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("phones", "Phones on the Wi-Fi", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a phone")
                .purpose(purpose::ADD)
                .possession(possession::ON_REQUEST),
        ])
        .connects(&[connects::LAN])
        .brands(&["iPhone", "Android"])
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
    homesm_modkit::init_logging("phones");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let probe_every = arg(&args, "--probe-ms")
        .map(Duration::from_millis)
        .unwrap_or(PROBE_EVERY);
    let (store, broken) = match store::load(&args.data_dir) {
        Ok(s) => (s, None),
        Err(e) => (Store::default(), Some(e)),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    // While no core is subscribed (a service manager keeps the module running
    // for its capability, but the home has not turned it on), it sends no
    // probes; it only keeps the neighbour table warm.
    let subscribed = runner.core_subscribed();
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let module = Module::new(dir, notifier, store, broken, probe_every);
        module.run(requests, subscribed).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// How the module is running on this machine. Which variants are
/// constructed depends on the platform (`Unsupported` only off Linux).
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum Mode {
    /// It holds `CAP_NET_RAW`: the neighbour table, probes and the listener.
    Full,
    /// No `CAP_NET_RAW`: the neighbour table and probes, no instant arrivals.
    Reduced(String),
    /// The neighbour table could not be read.
    Broken(String),
    /// Not Linux: the module does nothing but say so.
    Unsupported(String),
}

/// A pushed input from the sockets: a reading of the neighbour table, or a
/// device heard by ARP (joining, or any other ARP it sends).
enum Input {
    Neighbours(Vec<Neigh>),
    Arrival(Heard),
}

/// What the module reads of the sockets: pushed inputs, probes, a fresh
/// dump of the neighbour table, and the sweep. Linux has one engine
/// ([`linux::LinuxEngine`]); a test has a fake, so the module's behaviour is
/// checked without real sockets.
trait Engine {
    /// The channel the engine pushes neighbour readings and arrivals into.
    /// Taken once, when the module starts to serve.
    fn inputs(&mut self) -> mpsc::Receiver<Input>;
    /// Asks for a fresh dump of the neighbour table; it arrives as inputs.
    fn request_dump(&self);
    /// Nudges the kernel to resolve an address, refreshing the table.
    async fn probe(&self, ip: IpAddr);
    /// Looks across the home's networks for a phone that came back on a new
    /// address, within the sweep's limits.
    async fn sweep(&self);
}

struct Module {
    dir: PathBuf,
    notifier: Notifier,
    tracker: Tracker,
    seen: Seen,
    store: Store,
    broken: Option<String>,
    mode: Mode,
    /// Where the neighbour table comes from, when it is not rtnetlink.
    table_note: Option<String>,
    probe_every: Duration,
    /// Open set-up conversations: their id, when they started, and, for one
    /// that must prove the person holds the phone, the address of the
    /// person's device.
    flows: std::collections::VecDeque<Flow>,
}

/// An open "Add a phone".
struct Flow {
    id: String,
    at: Instant,
    /// Started with `possession`: only the phone in the person's hand, or
    /// one that just joined, is listed and added.
    held: bool,
    client: Option<IpAddr>,
}

impl Module {
    fn new(
        dir: PathBuf,
        notifier: Notifier,
        store: Store,
        broken: Option<String>,
        probe_every: Duration,
    ) -> Module {
        let mut tracker = Tracker::new(store.gone_minutes);
        for p in &store.phones {
            if let Some(mac) = tracker::mac_from_hex(&p.mac) {
                tracker.restore(p.id.clone(), mac, p.ips.clone());
            }
        }
        Module {
            dir,
            notifier,
            tracker,
            seen: Seen::default(),
            store,
            broken,
            mode: Mode::Reduced(String::new()),
            table_note: None,
            probe_every,
            flows: std::collections::VecDeque::new(),
        }
    }

    /// Reports the devices it already follows, and its health.
    fn start(&mut self) {
        let ids: Vec<String> = self.tracker.phones().map(|(id, _)| id.to_owned()).collect();
        for id in ids {
            if let Some(mac) = self.tracker.mac_of(&id) {
                self.notifier.device(device(&id, &mac));
                self.emit_hold(&id);
            }
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} phones followed", self.tracker.len());
        self.report_health();
    }

    fn report_health(&self) {
        let (state, detail) = match &self.mode {
            Mode::Unsupported(why) => (HealthState::Failing, Some(why.clone())),
            Mode::Broken(why) => (HealthState::Degraded, Some(why.clone())),
            _ if self.broken.is_some() => (
                HealthState::Degraded,
                self.broken
                    .clone()
                    .map(|w| format!("{w}; fix or remove the file, then restart the module")),
            ),
            Mode::Reduced(why) => (HealthState::Ok, Some(why.clone())),
            Mode::Full => (
                HealthState::Ok,
                Some("full mode: reads the neighbour table, probes, and hears arrivals".to_owned()),
            ),
        };
        let detail = match (detail, &self.table_note) {
            (Some(d), Some(t)) => Some(format!("{d}; {t}")),
            (d, t) => d.or_else(|| t.clone()),
        };
        let net_state = match state {
            HealthState::Failing => NetworkState::Failed,
            _ => NetworkState::Running,
        };
        let net = Network::new("home", net_state)
            .title("Home network")
            .detail(detail.clone())
            .devices(self.tracker.len() as u32);
        self.notifier
            .health(Health::new(state).detail(detail).network(net));
    }

    /// The module's engine serves it: pushed inputs, the probe timer, the
    /// leave-delay timer, and the sweep. While no core is subscribed, it only
    /// keeps the neighbour table warm (the pushed inputs), and sends no
    /// probes or sweeps: nothing active runs for a home that has not turned
    /// the module on.
    async fn serve<E: Engine>(
        mut self,
        mut requests: mpsc::Receiver<Request>,
        mut engine: E,
        mut subscribed: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut inputs = engine.inputs();
        engine.request_dump();
        let mut probe = tokio::time::interval(self.probe_every);
        probe.tick().await; // the first tick is now; the probe round is on the next.
        let mut sweep_at = Instant::now() + SWEEP_EVERY;
        let mut watching = false;
        if *subscribed.borrow_and_update() {
            self.start_watching();
            watching = true;
        }
        loop {
            // The leave delay's exact timer: the next phone that may turn
            // away, only while the module is looking.
            let due = self.tracker.next_deadline().filter(|_| watching);
            tokio::select! {
                biased;
                r = requests.recv() => match r {
                    Some(r) => if self.handle(r) { break },
                    None => break,
                },
                changed = subscribed.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let on = *subscribed.borrow_and_update();
                    if on && !watching {
                        self.start_watching();
                        engine.request_dump();
                    } else if !on && watching {
                        self.tracker.stop_watching();
                    }
                    watching = on;
                }
                Some(input) = inputs.recv() => self.on_input(input),
                _ = probe.tick() => {
                    if !watching {
                        continue;
                    }
                    for (_, ips) in self.tracker.to_probe() {
                        for ip in ips {
                            engine.probe(ip).await;
                        }
                    }
                    engine.request_dump();
                    if self.tracker.any_away() && Instant::now() >= sweep_at {
                        engine.sweep().await;
                        sweep_at = Instant::now() + SWEEP_EVERY;
                    }
                }
                _ = sleep_until(due) => {
                    for ch in self.tracker.tick(Instant::now()) {
                        self.emit(&ch.id, ch.present);
                    }
                }
            }
        }
        tracing::info!("stopped");
    }

    /// A core subscribed: the module looks from now, and sends what it
    /// knows again (each phone's hold, and its presence where known), so a
    /// core that comes back holds current, fresh values.
    fn start_watching(&mut self) {
        self.tracker.watch_from(Instant::now());
        let ids: Vec<String> = self.tracker.phones().map(|(id, _)| id.to_owned()).collect();
        for id in &ids {
            self.emit_hold(id);
        }
        for (id, present) in self.tracker.known() {
            self.emit(&id, present);
        }
    }

    /// A phone's hold, the capability's `away_after`.
    fn emit_hold(&self, id: &str) {
        let ms = i64::try_from(self.tracker.hold().as_millis()).unwrap_or(i64::MAX);
        self.notifier.value(
            id,
            "main",
            "presence",
            "away_after",
            Data::Text(homesm_base::time::format_duration(ms)),
        );
    }

    /// Without a working engine (the table could not be read, or the system
    /// is not Linux): answer requests, report nothing.
    async fn request_only(mut self, mut requests: mpsc::Receiver<Request>) {
        while let Some(r) = requests.recv().await {
            if self.handle(r) {
                break;
            }
        }
        tracing::info!("stopped");
    }

    fn on_input(&mut self, input: Input) {
        let now = Instant::now();
        match input {
            Input::Neighbours(table) => {
                self.seen.observe(&table, now);
                for ch in self.tracker.observe(&table, now) {
                    self.emit(&ch.id, ch.present);
                    self.keep_ips(&ch.id);
                }
            }
            Input::Arrival(Heard { mac, ip, joined }) => {
                if let Some(ip) = ip {
                    if joined {
                        self.seen.joined(mac, ip, now);
                    } else {
                        self.seen.heard(mac, ip, now);
                    }
                }
                if let Some(ch) = self.tracker.arrival(&mac, ip, now) {
                    self.emit(&ch.id, ch.present);
                    self.keep_ips(&ch.id);
                }
            }
        }
    }

    /// Keeps the addresses a phone arrived at, so it is probed there after a
    /// restart. Written only on an arrival whose addresses differ from those
    /// kept (a new DHCP lease), a few times a day at most.
    fn keep_ips(&mut self, id: &str) {
        let ips = self.tracker.ips_of(id);
        let Some(s) = self.store.phones.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if s.ips != ips {
            s.ips = ips;
            self.save();
        }
    }

    fn emit(&self, id: &str, present: bool) {
        self.notifier
            .value(id, "main", "presence", "present", Data::Bool(present));
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(params)));
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Command { params, reply } => {
                let e = if self.tracker.has(&params.device) {
                    RpcError::new(code::UNSUPPORTED_COMMAND, "a phone takes no commands")
                } else {
                    RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", params.device))
                };
                let _ = reply.send(Err(e));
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

    fn setup_start(&mut self, params: homesm_protocol::SetupStartParams) -> Result<SetupStep, RpcError> {
        if params.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", params.flow),
            ));
        }
        if let Mode::Unsupported(why) = &self.mode {
            let why = why.clone();
            let flow = self.open_flow(params.possession_asked(), params.client_ip());
            return Ok(SetupStep::new(
                flow,
                homesm_protocol::Step::error("Phones cannot be found here", Some(why)),
            ));
        }
        let client = params.client_ip();
        let held = params.possession_asked();
        let step = self.choice(client, held);
        Ok(SetupStep::new(self.open_flow(held, client), step))
    }

    fn setup_step(&mut self, params: homesm_protocol::SetupStepParams) -> SetupStep {
        let flow = params.flow_id.clone();
        let (held, client) = self
            .flows
            .iter()
            .find(|f| f.id == flow)
            .map_or((false, None), |f| (f.held, f.client));
        match setup::picked(&params).as_deref() {
            Some("again") | None => SetupStep::new(flow, self.choice(client, held)),
            Some(id) => match setup::chosen_mac(id) {
                // With possession, only a phone the step listed.
                Some(mac) if !held || self.listed(client, true).iter().any(|c| c.mac == mac) => {
                    self.add(&flow, mac)
                }
                _ => SetupStep::new(flow, self.choice(client, held)),
            },
        }
    }

    /// The candidates seen now; with `held`, only the phone at the person's
    /// address and those that just joined.
    fn listed(&self, client: Option<IpAddr>, held: bool) -> Vec<Candidate> {
        let mut c = self.seen.candidates(&self.tracker, Instant::now());
        if held {
            c.retain(|x| x.just_joined || Some(x.ip) == client);
        }
        c
    }

    /// The choice step with the candidates seen now.
    fn choice(&self, client: Option<IpAddr>, held: bool) -> homesm_protocol::Step {
        let candidates = self.listed(client, held);
        setup::choice_step(&setup::Listing {
            candidates: &candidates,
            client,
        })
    }

    /// Follows the phone with this MAC, reports its device, and keeps it.
    fn add(&mut self, flow: &str, mac: Mac) -> SetupStep {
        if self.tracker.follows(&mac) {
            return setup::added_step(flow, None);
        }
        let Some(id) = self
            .tracker
            .track(mac, Vec::new(), Instant::now())
            .map(str::to_owned)
        else {
            return setup::full_step(flow, tracker::MAX_PHONES);
        };
        self.store.phones.push(Stored {
            id: id.clone(),
            mac: mac_hex(&mac),
            ips: Vec::new(),
        });
        self.save();
        self.notifier.device(device(&id, &mac));
        self.emit_hold(&id);
        self.report_health();
        tracing::info!("added {id}");
        setup::added_step(flow, None)
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if !self.tracker.untrack(id) {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.store.phones.retain(|p| p.id != id);
        self.save();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    fn save(&mut self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn open_flow(&mut self, held: bool, client: Option<IpAddr>) -> String {
        let now = Instant::now();
        self.flows
            .retain(|f| now.saturating_duration_since(f.at) < Duration::from_secs(30 * 60));
        if self.flows.len() >= MAX_FLOWS {
            self.flows.pop_front();
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.push_back(Flow {
            id: id.clone(),
            at: now,
            held,
            client,
        });
        id
    }

    /// Serves the module with whatever this system offers.
    async fn run(
        mut self,
        requests: mpsc::Receiver<Request>,
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
        subscribed: tokio::sync::watch::Receiver<bool>,
    ) {
        #[cfg(target_os = "linux")]
        {
            match linux::open().await {
                Ok(sockets) => {
                    self.mode = if sockets.capable {
                        Mode::Full
                    } else {
                        Mode::Reduced(
                            sockets
                                .reduced
                                .clone()
                                .unwrap_or_else(|| "reduced mode".to_owned()),
                        )
                    };
                    self.table_note = sockets.table.clone();
                    tracing::info!(
                        "mode {}: CAP_NET_RAW in its effective capabilities: {}; arrival listener: {}; \
                         neighbour table from {}",
                        if sockets.capable { "full" } else { "reduced" },
                        if linux::has_cap_net_raw() { "yes" } else { "no" },
                        if sockets.listener.is_some() {
                            "open"
                        } else {
                            "not open"
                        },
                        if sockets.neigh.is_some() {
                            "rtnetlink"
                        } else {
                            "/proc/net/arp"
                        },
                    );
                    if let Some(why) = &sockets.reduced {
                        tracing::warn!("{why}");
                    }
                    self.start();
                    let engine = linux::LinuxEngine::new(sockets);
                    self.serve(requests, engine, subscribed).await;
                }
                Err(e) => {
                    self.mode = Mode::Broken(format!("cannot read the kernel's neighbour table: {e}"));
                    tracing::error!("cannot read the kernel's neighbour table: {e}");
                    self.start();
                    self.request_only(requests).await;
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.mode = Mode::Unsupported(
                "phones runs on Linux only: it reads the kernel's neighbour table".to_owned(),
            );
            self.start();
            self.request_only(requests).await;
        }
    }
}

/// Sleeps until `at`, or for ever when nothing is due.
async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// A phone as a device: one part `main` with `presence`, by its MAC.
fn device(id: &str, mac: &Mac) -> Device {
    Device::new(
        id,
        vec![Identifier::new("mac", mac_colons(mac))],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("presence")])],
    )
    .kind("phone")
}

#[cfg(test)]
mod tests;
