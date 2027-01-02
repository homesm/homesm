//! homesm-nettools: the network tools module (id `nettools`,
//! `docs/modules/nettools.md`), tools that work on any address of the home
//! network and on its connection to the internet:
//!
//! - whether a machine answers (`reachability`): an ICMP echo every 30 s on
//!   an unprivileged ICMP socket where the system allows it, else a TCP
//!   connection to a few ports;
//! - Wake on LAN (`wake_on_lan`): a magic packet for its MAC address;
//! - an internet speed test (`speed_test`) against Cloudflare's speed test
//!   service: by hand, by a rule, and on a schedule that skips a test while
//!   the internet is reached over mobile data.
//!
//! A machine is one device, with either or both: its address and its MAC
//! address. The speed test is one device of its own. They are kept in
//! `devices.json`.

mod machine;
mod ping;
mod speed;
mod store;
mod tester;
mod wol;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::CauseBy;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    CommandParams, Health, HealthState, ModuleInfo, OpState, Operation, RpcError, SetupFlow,
    SetupStartParams, SetupStep, SetupStepParams, Step, StepKind, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::machine::{ToMachine, Watch};
use crate::ping::Method;
use crate::speed::Plan;
use crate::store::{Machine, SpeedTest, Store};
use crate::tester::{FromTester, Kernel, Tester, ToTester};

/// Machines at most.
const MAX_MACHINES: usize = 64;
/// Messages queued for one task, at most.
const QUEUE: usize = 4;
/// Notes from the speed test, at most.
const EVENTS: usize = 8;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// The longest address or host name taken.
const MAX_ADDRESS: usize = 253;
/// The speed test's device id: there is one.
const SPEED_TEST: &str = "speed_test";

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("nettools", "Network tools", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("machine", "Watch or wake a machine").purpose(purpose::ADD),
            SetupFlow::new("speed_test", "Measure the internet speed").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["Ping", "Wake on LAN", "Internet speed test"])
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// What tests and development may change.
#[derive(Debug, Clone)]
struct Options {
    every: Duration,
    tcp_only: bool,
    server: String,
    plan: Plan,
    kernel: Kernel,
}

impl Options {
    fn from(args: &Args) -> Options {
        let mut plan = Plan::default();
        if args.rest.iter().any(|a| a == "--speed-small") {
            plan = Plan {
                pings: 3,
                down: vec![10_000, 100_000],
                up: vec![10_000, 100_000],
                enough: Duration::from_secs(2),
            };
        }
        let mut kernel = Kernel::default();
        if let Some(r) = arg::<PathBuf>(args, "--net-route") {
            kernel.route = r;
        }
        if let Some(s) = arg::<PathBuf>(args, "--sys-class-net") {
            kernel.sys_class_net = s;
        }
        Options {
            every: arg(args, "--ping-every-ms")
                .map(Duration::from_millis)
                .unwrap_or(machine::EVERY),
            tcp_only: args.rest.iter().any(|a| a == "--ping-tcp"),
            server: arg(args, "--speed-server").unwrap_or_else(|| speed::SERVER.to_owned()),
            plan,
            kernel,
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("nettools");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let options = Options::from(&args);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, options);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Handle<T> {
    tx: mpsc::Sender<T>,
    task: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowKind {
    Machine,
    SpeedTest,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    options: Options,
    method: Method,
    store: Store,
    broken: Option<String>,
    watches: HashMap<String, Handle<ToMachine>>,
    tester: Option<Handle<ToTester>>,
    running: bool,
    last_failure: Option<String>,
    events_tx: mpsc::Sender<FromTester>,
    events_rx: mpsc::Receiver<FromTester>,
    flows: HashMap<String, (Instant, FlowKind)>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, options: Options) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        let method = if options.tcp_only || !ping::icmp_allowed() {
            Method::Tcp
        } else {
            Method::Icmp
        };
        Module {
            notifier,
            dir,
            options,
            method,
            store,
            broken,
            watches: HashMap::new(),
            tester: None,
            running: false,
            last_failure: None,
            events_tx,
            events_rx,
            flows: HashMap::new(),
        }
    }

    fn start(&mut self) {
        for m in self.store.machines.clone() {
            self.serve(&m);
        }
        if let Some(s) = self.store.speed_test.clone() {
            self.spawn_tester(&s);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!(
            "{} machines, answers asked over {}",
            self.store.machines.len(),
            self.method.as_str()
        );
        self.report_health();
    }

    fn report_health(&self) {
        let mut notes = Vec::new();
        if self.method == Method::Tcp {
            notes.push(
                "This system lets the module send no ICMP echo (on Linux, net.ipv4.ping_group_range), so it asks \
                 machines over TCP instead, which a firewall may leave unanswered"
                    .to_owned(),
            );
        }
        if let Some(e) = &self.last_failure {
            notes.push(format!("The last speed test failed: {e}"));
        }
        let health = match &self.broken {
            Some(why) => Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module")),
            None if notes.is_empty() => Health::ok(),
            None => Health::ok().detail(notes.join(". ")),
        };
        self.notifier.health(health);
    }

    /// Announces a machine and, with an address, starts asking it.
    fn serve(&mut self, m: &Machine) {
        self.notifier.device(machine::describe(m));
        if let Some(h) = self.watches.remove(&m.id) {
            h.task.abort();
        }
        if let Some(address) = &m.address {
            let (tx, rx) = mpsc::channel(QUEUE);
            let w = Watch::new(
                m.id.clone(),
                address.clone(),
                self.method,
                self.options.every,
                self.notifier.clone(),
            );
            let task = tokio::spawn(w.run(rx));
            self.watches.insert(m.id.clone(), Handle { tx, task });
        }
    }

    fn spawn_tester(&mut self, s: &SpeedTest) {
        let (tx, rx) = mpsc::channel(QUEUE);
        let t = Tester::new(
            s.id.clone(),
            self.options.server.clone(),
            self.options.plan.clone(),
            s.every_hours,
            s.last_run,
            self.options.kernel.clone(),
            self.notifier.clone(),
            self.events_tx.clone(),
        );
        let task = tokio::spawn(t.run(rx));
        self.tester = Some(Handle { tx, task });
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
                Some(e) = self.events_rx.recv() => self.on_tester(e),
            }
        }
        for h in self.watches.values() {
            let _ = h.tx.try_send(ToMachine::Stop);
        }
        if let Some(t) = &self.tester {
            let _ = t.tx.try_send(ToTester::Stop);
        }
        for (_, h) in self.watches.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        if let Some(t) = self.tester.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), t.task).await;
        }
        tracing::info!("stopped");
    }

    fn on_tester(&mut self, e: FromTester) {
        match e {
            FromTester::Started => self.running = true,
            FromTester::Ended { at, result } => {
                self.running = false;
                if let Some(s) = &mut self.store.speed_test {
                    s.last_run = Some(at);
                }
                self.save();
                let failure = result.err();
                if failure != self.last_failure {
                    self.last_failure = failure;
                    self.report_health();
                }
            }
        }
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
                    "the network tools have no long operations",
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

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        match (p.capability.as_str(), p.command.as_str()) {
            ("wake_on_lan", "wake") => self.wake(&p),
            ("speed_test", "run") => self.speed_test(&p),
            _ if self.known(&p.device) => Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} has no command {}.{}", p.device, p.capability, p.command),
            )),
            _ => Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            )),
        }
    }

    fn known(&self, id: &str) -> bool {
        self.store.machines.iter().any(|m| m.id == id)
            || self.store.speed_test.as_ref().is_some_and(|s| s.id == id)
    }

    fn wake(&mut self, p: &CommandParams) -> Result<(), RpcError> {
        let m = self
            .store
            .machines
            .iter()
            .find(|m| m.id == p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let mac = m.mac.as_deref().and_then(wol::parse_mac).ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "this machine has no MAC address to wake",
            )
        })?;
        let to = m
            .wake_to
            .as_deref()
            .and_then(parse_wake_to)
            .unwrap_or_else(|| SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, wol::PORT)));
        if let Some(h) = self.watches.get(&p.device) {
            let _ = h.tx.try_send(ToMachine::Woken);
        }
        let notifier = self.notifier.clone();
        let op = p.op.clone();
        let answers = m.address.is_some();
        tokio::spawn(async move {
            let update = match wol::wake(&mac, to).await {
                Ok(()) => Operation::new(&op, OpState::Sent).evidence(if answers {
                    format!("The magic packet went to {to} three times; whether it answers shows within two minutes.")
                } else {
                    format!("The magic packet went to {to} three times; nothing comes back from a sleeping machine.")
                }),
                Err(e) => Operation::new(&op, OpState::Failed).error(format!("The magic packet could not be sent: {e}")),
            };
            notifier.operation(update);
        });
        Ok(())
    }

    fn speed_test(&mut self, p: &CommandParams) -> Result<(), RpcError> {
        let Some(t) = &self.tester else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        if self.store.speed_test.as_ref().is_none_or(|s| s.id != p.device) {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        }
        if self.running {
            return Err(RpcError::new(code::BUSY, "a speed test is running already"));
        }
        if p.cause.by != CauseBy::Person && self.options.kernel.on_mobile_data() {
            return Err(RpcError::new(
                code::NOT_PERMITTED,
                "the internet is reached over mobile data now, so a speed test runs only when a person starts it",
            ));
        }
        t.tx.try_send(ToTester::Run)
            .map_err(|_| RpcError::new(code::BUSY, "the speed test is busy"))?;
        self.running = true;
        self.notifier.operation(
            Operation::new(&p.op, OpState::Sent)
                .evidence("The test takes up to 90 seconds; its values change when it ends."),
        );
        Ok(())
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if self.store.speed_test.as_ref().is_some_and(|s| s.id == id) {
            if let Some(t) = self.tester.take() {
                t.task.abort();
            }
            self.store.speed_test = None;
            self.running = false;
        } else if let Some(i) = self.store.machines.iter().position(|m| m.id == id) {
            self.store.machines.remove(i);
            if let Some(h) = self.watches.remove(id) {
                h.task.abort();
            }
        } else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    // ------------------------------------------------------------- set-up

    fn open(&mut self, kind: FlowKind) -> String {
        self.flows.retain(|_, (at, _)| at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(id.clone(), (Instant::now(), kind));
        id
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let kind = match p.flow.as_str() {
            "machine" => FlowKind::Machine,
            "speed_test" => FlowKind::SpeedTest,
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up flow {other}: machine, speed_test"),
                ));
            }
        };
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The module's list cannot be read", Some(why.clone())),
            ));
        }
        let flow = self.open(kind);
        let step = match kind {
            FlowKind::Machine => machine_form(None),
            FlowKind::SpeedTest => speed_form(self.store.speed_test.as_ref().map(|s| s.every_hours), None),
        };
        Ok(SetupStep::new(flow, step))
    }

    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow = p.flow_id.clone();
        let Some((_, kind)) = self.flows.get(&flow).copied() else {
            return SetupStep::new(
                flow,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let step = match kind {
            FlowKind::Machine => self.add_machine(&p.input),
            FlowKind::SpeedTest => self.add_speed_test(&p.input),
        };
        if matches!(step.kind, StepKind::Done | StepKind::Error) {
            self.flows.remove(&flow);
        }
        SetupStep::new(flow, step)
    }

    fn add_machine(&mut self, input: &Map<String, Value>) -> Step {
        let text = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let address = text("address");
        if let Some(a) = &address
            && !valid_address(a)
        {
            return machine_form(Some(
                "The address is an IP address such as 192.168.1.20, or a host name such as nas.local.",
            ));
        }
        let mac = match text("mac") {
            None => None,
            Some(m) => match wol::parse_mac(&m) {
                Some(mac) => Some(wol::format_mac(&mac)),
                None => {
                    return machine_form(Some(
                        "A MAC address is six pairs of digits such as 00:11:32:ab:cd:ef.",
                    ));
                }
            },
        };
        if address.is_none() && mac.is_none() {
            return machine_form(Some("An address to ask, a MAC address to wake, or both."));
        }
        let wake_to = match text("wake_to") {
            None => None,
            Some(w) => match parse_wake_to(&w) {
                Some(a) => Some(a.to_string()),
                None => {
                    return machine_form(Some(
                        "Send the packet to an IPv4 address such as 192.168.1.255, with :port when it is not 9.",
                    ));
                }
            },
        };
        let kind = text("kind")
            .filter(|k| machine::KINDS.contains(&k.as_str()))
            .unwrap_or_else(|| "computer".to_owned());
        // The same machine by its MAC address, else by its address.
        let at = self.store.machines.iter().position(|m| {
            (mac.is_some() && m.mac == mac) || (mac.is_none() && m.mac.is_none() && m.address == address)
        });
        let id = match (at, &mac) {
            (Some(i), _) => self.store.machines[i].id.clone(),
            (None, Some(mac)) => format!("machine_{}", mac.replace(':', "")),
            (None, None) => format!("machine_{}", homesm_base::ids::random(12)),
        };
        if at.is_none() && self.store.machines.len() >= MAX_MACHINES {
            return Step::error(
                "The machine was not added",
                Some(format!("This module follows at most {MAX_MACHINES} machines.")),
            );
        }
        let m = Machine {
            id: id.clone(),
            address: address.clone(),
            mac: mac.clone(),
            wake_to,
            kind,
        };
        match at {
            Some(i) => self.store.machines[i] = m.clone(),
            None => self.store.machines.push(m.clone()),
        }
        self.save();
        self.serve(&m);
        tracing::info!("{} {id}", if at.is_some() { "changed" } else { "added" });
        let mut what = Vec::new();
        if let Some(a) = &address {
            what.push(format!(
                "{a} is asked every {} seconds whether it answers",
                self.options.every.as_secs()
            ));
        }
        if let Some(mac) = &mac {
            what.push(format!("Wake wakes {mac}"));
        }
        let title = if at.is_some() {
            "The machine is changed"
        } else {
            "The machine is added"
        };
        Step::done(title, Some(format!("{}.", what.join("; "))))
    }

    fn add_speed_test(&mut self, input: &Map<String, Value>) -> Step {
        let every = input
            .get("every")
            .and_then(Value::as_str)
            .and_then(|s| EVERY_TEXT.iter().find(|(t, _)| *t == s).map(|(_, h)| *h));
        let Some(every) = every else {
            return speed_form(None, Some("Choose how often it runs by itself."));
        };
        match &mut self.store.speed_test {
            Some(s) => {
                s.every_hours = every;
                self.save();
                if let Some(t) = &self.tester {
                    let _ = t.tx.try_send(ToTester::Every(every));
                }
                Step::done("The speed test is changed", Some(every_text(every)))
            }
            None => {
                let s = SpeedTest {
                    id: SPEED_TEST.to_owned(),
                    every_hours: every,
                    last_run: None,
                };
                self.store.speed_test = Some(s.clone());
                self.save();
                self.spawn_tester(&s);
                let first = if every > 0 {
                    " The first test starts now."
                } else {
                    ""
                };
                Step::done(
                    "The speed test is added",
                    Some(format!("{}{first}", every_text(every))),
                )
            }
        }
    }
}

const EVERY_TEXT: &[(&str, u32)] = &[
    ("Only by hand and by rules", 0),
    ("Every hour", 1),
    ("Every 3 hours", 3),
    ("Every 6 hours", 6),
    ("Every 12 hours", 12),
    ("Once a day", 24),
];

fn every_text(h: u32) -> String {
    match h {
        0 => "It runs when a person or a rule starts it.".to_owned(),
        1 => {
            "It runs by itself every hour, but not while the internet is reached over mobile data.".to_owned()
        }
        24 => {
            "It runs by itself once a day, but not while the internet is reached over mobile data.".to_owned()
        }
        h => format!(
            "It runs by itself every {h} hours, but not while the internet is reached over mobile data."
        ),
    }
}

/// An IP address or a host name: letters, digits, dots and hyphens.
fn valid_address(a: &str) -> bool {
    a.len() <= MAX_ADDRESS
        && (a.parse::<std::net::IpAddr>().is_ok()
            || (!a.is_empty()
                && !a.starts_with(['.', '-'])
                && a.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')))
}

/// Where a magic packet goes: an IPv4 address, with `:port` (9 when left
/// out).
fn parse_wake_to(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    if let Ok(a) = s.parse::<SocketAddrV4>() {
        return Some(SocketAddr::V4(a));
    }
    s.parse::<Ipv4Addr>()
        .ok()
        .map(|ip| SocketAddr::V4(SocketAddrV4::new(ip, wol::PORT)))
}

fn machine_form(error: Option<&str>) -> Step {
    let text = error.map(str::to_owned).unwrap_or_else(|| {
        "A machine on the home network: its address to ask whether it answers, its MAC address to wake it with \
         Wake on LAN, or both. A machine that should wake must allow it in its firmware and its system."
            .to_owned()
    });
    Step::form(
        "A machine on the network",
        Some(text),
        json!({
            "type": "object",
            "order": ["address", "mac", "kind", "wake_to"],
            "properties": {
                "address": {"type": "string", "title": "Address", "maxLength": MAX_ADDRESS,
                            "description": "Its IP address or host name, such as 192.168.1.20 or nas.local"},
                "mac": {"type": "string", "title": "MAC address", "maxLength": 17,
                        "description": "To wake it, such as 00:11:32:ab:cd:ef; its system or your router shows it"},
                "kind": {"type": "string", "title": "What it is", "enum": machine::KINDS, "default": "computer"},
                "wake_to": {"type": "string", "title": "Send the wake to", "maxLength": 21,
                            "description": "Only when the machine is on another network than this one: that network's broadcast address, such as 192.168.2.255"}
            }
        }),
    )
}

fn speed_form(current: Option<u32>, error: Option<&str>) -> Step {
    let text = error.map(str::to_owned).unwrap_or_else(|| {
        "Measures the home's internet against Cloudflare's speed test service, which sees the home's internet \
         address as any website does. A test receives and sends some tens of megabytes (more on a fast line); \
         it runs when you start it, when a rule does, and on the schedule chosen here, but never by itself while \
         the internet is reached over mobile data."
            .to_owned()
    });
    let default = EVERY_TEXT
        .iter()
        .find(|(_, h)| Some(*h) == current)
        .or_else(|| EVERY_TEXT.iter().find(|(_, h)| *h == 6))
        .map_or("Every 6 hours", |(t, _)| *t);
    let options: Vec<&str> = EVERY_TEXT.iter().map(|(t, _)| *t).collect();
    Step::form(
        "Internet speed test",
        Some(text),
        json!({
            "type": "object",
            "required": ["every"],
            "properties": {
                "every": {"type": "string", "title": "Runs by itself", "enum": options, "default": default}
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_two_flows() {
        let i = info();
        assert_eq!(i.id, "nettools");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, ["machine", "speed_test"]);
    }

    #[test]
    fn addresses_and_wake_targets_are_checked() {
        assert!(valid_address("192.168.1.20"));
        assert!(valid_address("nas.local"));
        assert!(valid_address("fd00::20"));
        assert!(!valid_address("a b"));
        assert!(!valid_address("-x"));
        assert_eq!(parse_wake_to("192.168.2.255"), "192.168.2.255:9".parse().ok());
        assert_eq!(parse_wake_to("192.168.2.255:7"), "192.168.2.255:7".parse().ok());
        assert_eq!(parse_wake_to("nas.local"), None);
        assert_eq!(
            EVERY_TEXT.iter().map(|(_, h)| *h).collect::<Vec<_>>(),
            [0, 1, 3, 6, 12, 24]
        );
    }
}
