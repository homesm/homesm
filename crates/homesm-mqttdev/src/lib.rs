//! homesm-mqttdev: the MQTT devices module (id `mqtt`), for devices that a
//! program announces on an MQTT broker: the devices of Zigbee2MQTT bridges,
//! read from each bridge's own typed list, and the devices announced in
//! Home Assistant's discovery format (`docs/modules/mqtt.md`).
//!
//! Found devices are offered in "Add a device"; nothing is added by itself.
//! A device added keeps its plan (its parts and how each value is read and
//! set), its state comes from its bridge's messages, and a command goes to
//! its `/set` topic and is confirmed when its state shows it.

#[cfg(test)]
mod broken_tests;
mod broker;
mod discovered;
pub mod ha;
mod jinja;
mod setup;
mod store;
pub mod template;
pub mod z2m;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, CommandParams, Device, Health, HealthState, Identifier, ModuleInfo, Network, NetworkState,
    OpState, Operation, Reading, RpcError, SetupFlow, Step, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::broker::{FromBroker, ToBroker};
use crate::setup::{Event, Flow};
use crate::store::{Broker, Store, Stored};
use crate::z2m::{Bind, Z2mDevice};

/// Devices at most; bridges at most.
const MAX_DEVICES: usize = 500;
const MAX_BRIDGES: usize = 8;
/// Commands waiting for their outcome, per device at most.
const MAX_PENDING: usize = 16;
const EVENTS: usize = 256;
/// How long the broker may be away before its devices are offline.
const BROKER_GRACE: Duration = Duration::from_secs(60);
/// Devices asked for their state with `/get` after a start, one this often.
const ASK_EVERY: Duration = Duration::from_millis(250);
/// Properties asked in one `/get`, at most.
const ASK_MAX: usize = 8;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("mqtt", "MQTT devices", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add MQTT devices").purpose(purpose::ADD),
            SetupFlow::new("broker", "Set the MQTT broker"),
        ])
        .connects(&[connects::LAN])
        .brands(&["Zigbee2MQTT", "MQTT"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("mqtt");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    // HomeSM's own broker's socket, which the core names with `--mqtt`.
    let socket = args
        .rest
        .iter()
        .position(|a| a == "--mqtt")
        .and_then(|i| args.rest.get(i + 1))
        .map(PathBuf::from);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, socket);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// What a bridge said last.
#[derive(Default)]
struct Bridge {
    devices: Vec<Z2mDevice>,
    online: Option<bool>,
    version: Option<String>,
}

/// A command waiting for the state that confirms it.
struct Pending {
    op: String,
    deadline: Instant,
    /// The value that confirms it: part, capability, value, data.
    expect: (String, String, String, Data),
}

/// What is known of an added device now.
#[derive(Default)]
struct Live {
    state: Map<String, Value>,
    /// From the device's own availability topic, when it is published.
    own: Option<bool>,
    heard: bool,
    shown: Option<Availability>,
    pending: Vec<Pending>,
    /// An announced device's last values, by part, capability and value.
    last: HashMap<String, Data>,
    /// What each of an announced device's availability topics said.
    avail: HashMap<String, bool>,
    /// Templates already reported as not understood.
    failed: HashSet<String>,
    /// The last value of each term of an announced device's sums
    /// ([`ha::seen_held`]).
    held: HashMap<String, f64>,
}

struct Module {
    mqtt_socket: Option<PathBuf>,
    notifier: Notifier,
    dir: PathBuf,
    store: Store,
    broken: Option<String>,
    live: HashMap<String, Live>,
    bridges: BTreeMap<String, Bridge>,
    /// Device topics: the state topic and the availability topic, to the id.
    topics: HashMap<String, (String, bool)>,
    /// The topics of announced devices, to their ids.
    announced: HashMap<String, Vec<String>>,
    /// Home Assistant's discovery configs on the broker.
    configs: ha::Configs,
    broker: Option<(mpsc::Sender<ToBroker>, JoinHandle<()>)>,
    broker_state: Option<Result<(), String>>,
    lost_at: Option<Instant>,
    broker_tx: mpsc::Sender<FromBroker>,
    broker_rx: mpsc::Receiver<FromBroker>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    asks: VecDeque<String>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, mqtt_socket: Option<PathBuf>) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (broker_tx, broker_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(16);
        Module {
            mqtt_socket,
            notifier,
            dir,
            store,
            broken,
            live: HashMap::new(),
            bridges: BTreeMap::new(),
            topics: HashMap::new(),
            announced: HashMap::new(),
            configs: ha::Configs::default(),
            broker: None,
            broker_state: None,
            lost_at: None,
            broker_tx,
            broker_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            asks: VecDeque::new(),
        }
    }

    fn start(&mut self) {
        for s in self.store.devices.clone() {
            self.live.insert(s.id.clone(), Live::default());
            self.notifier.device(describe(&s, Availability::Unknown));
        }
        if let Some(b) = self.store.broker.clone() {
            self.start_broker(b);
        }
        self.watch();
        self.report_health();
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn start_broker(&mut self, b: Broker) {
        if let Some((_, task)) = self.broker.take() {
            task.abort();
        }
        self.broker_state = None;
        let (tx, rx) = mpsc::channel(EVENTS);
        self.broker_tx = tx;
        self.broker_rx = rx;
        self.broker = Some(broker::start(b, self.mqtt_socket.clone(), self.broker_tx.clone()));
    }

    fn set_broker(&mut self, b: Option<Broker>) {
        self.store.broker = b.clone();
        self.save();
        match b {
            Some(b) => self.start_broker(b),
            None => {
                if let Some((_, task)) = self.broker.take() {
                    task.abort();
                }
                self.broker_state = None;
                self.bridges.clear();
                // Without a broker every device is offline at once.
                self.lost_at = None;
            }
        }
        self.watch();
        self.refresh_availability();
        self.report_health();
    }

    /// Follows the state and availability topics of every device added.
    fn watch(&mut self) {
        self.topics.clear();
        self.announced.clear();
        for s in &self.store.devices {
            match &s.ha {
                Some(plan) => {
                    for t in plan.topics() {
                        self.announced.entry(t).or_default().push(s.id.clone());
                    }
                }
                None => {
                    self.topics.insert(s.state_topic(), (s.id.clone(), false));
                    self.topics
                        .insert(format!("{}/availability", s.state_topic()), (s.id.clone(), true));
                }
            }
        }
        if let Some((tx, _)) = &self.broker {
            let all: BTreeSet<String> = self.topics.keys().chain(self.announced.keys()).cloned().collect();
            let _ = tx.try_send(ToBroker::Topics(all));
        }
    }

    fn publish_raw(&self, topic: String, payload: Vec<u8>) -> bool {
        match (&self.broker, &self.broker_state) {
            (Some((tx, _)), Some(Ok(()))) => tx.try_send(ToBroker::Publish { topic, payload }).is_ok(),
            _ => false,
        }
    }

    fn publish(&self, topic: String, payload: Value) -> bool {
        match (&self.broker, &self.broker_state) {
            (Some((tx, _)), Some(Ok(()))) => tx
                .try_send(ToBroker::Publish {
                    topic,
                    payload: payload.to_string().into_bytes(),
                })
                .is_ok(),
            _ => false,
        }
    }

    fn report_health(&self) {
        let mut networks = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(why.clone());
        }
        if self.store.broker.is_some() {
            let (state, detail) = match &self.broker_state {
                None => (NetworkState::Starting, None),
                Some(Ok(())) => (NetworkState::Running, None),
                Some(Err(e)) => (NetworkState::Failed, Some(e.clone())),
            };
            networks.push(Network::new("mqtt", state).detail(detail));
        }
        for (base, b) in &self.bridges {
            if b.online == Some(false) {
                problems.push(format!("the Zigbee2MQTT bridge {base} is offline"));
            }
        }
        let bridges: Vec<String> = self
            .bridges
            .iter()
            .map(|(base, b)| match &b.version {
                Some(v) => format!("{base} (Zigbee2MQTT {v})"),
                None => base.clone(),
            })
            .collect();
        let mut detail = devices_said(self.store.devices.len());
        if !bridges.is_empty() {
            detail.push_str(&format!("; bridges: {}", bridges.join(", ")));
        }
        // An added device whose program announces another set of components,
        // or commands to other topics.
        for s in &self.store.devices {
            let Some(p) = &s.ha else { continue };
            for line in [ha::ANOTHER_SET, ha::OTHER_COMMANDS] {
                if p.left_out.iter().any(|l| l == line) {
                    detail.push_str(&format!("; {}: {line}", s.name));
                }
            }
        }
        if !problems.is_empty() {
            detail = format!("{}; {detail}", problems.join("; "));
        }
        let degraded = !problems.is_empty() || matches!(self.broker_state, Some(Err(_)));
        self.notifier.health(
            Health::new(if degraded {
                HealthState::Degraded
            } else {
                HealthState::Ok
            })
            .detail(Some(detail))
            .networks(networks),
        );
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        let mut ask = tokio::time::interval(ASK_EVERY);
        ask.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let next = self.next_deadline();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(b) = self.broker_rx.recv() => self.on_broker(b),
                Some(e) = self.events_rx.recv() => self.event(e),
                _ = ask.tick(), if !self.asks.is_empty() => self.ask_next(),
                () = sleep_opt(next) => self.on_time(),
            }
        }
        if let Some((_, task)) = self.broker.take() {
            task.abort();
        }
        tracing::info!("stopped");
    }

    fn next_deadline(&self) -> Option<Instant> {
        let pending = self
            .live
            .values()
            .flat_map(|l| l.pending.iter().map(|p| p.deadline))
            .min();
        let grace = self
            .lost_at
            .filter(|_| self.store.broker.is_some())
            .map(|t| t + BROKER_GRACE)
            .filter(|t| *t > Instant::now());
        [pending, grace].into_iter().flatten().min()
    }

    fn on_time(&mut self) {
        let now = Instant::now();
        let mut expired = Vec::new();
        for l in self.live.values_mut() {
            l.pending.retain(|p| {
                let keep = p.deadline > now;
                if !keep {
                    expired.push(p.op.clone());
                }
                keep
            });
        }
        for op in expired {
            self.notifier.operation(
                Operation::new(&op, OpState::Unknown)
                    .evidence("The device had not reported the new state by the deadline."),
            );
        }
        self.refresh_availability();
    }

    fn on_broker(&mut self, b: FromBroker) {
        match b {
            FromBroker::Up(state) => {
                let up = state.is_ok();
                let changed = self.broker_state.as_ref() != Some(&state);
                self.broker_state = Some(state);
                if up {
                    self.lost_at = None;
                    // Zigbee2MQTT keeps no device's state on the broker unless
                    // set to: each device is asked for what it can tell.
                    self.asks = self.store.devices.iter().map(|s| s.id.clone()).collect();
                } else if self.lost_at.is_none() {
                    self.lost_at = Some(Instant::now());
                }
                if changed {
                    self.refresh_availability();
                    self.report_health();
                }
            }
            FromBroker::Message { topic, payload } => self.on_message(&topic, &payload),
        }
    }

    fn on_message(&mut self, topic: &str, payload: &[u8]) {
        if topic.starts_with("homeassistant/") && topic.ends_with("/config") {
            self.on_config(topic, payload);
            return;
        }
        if let Some(ids) = self.announced.get(topic).cloned() {
            self.on_announced(&ids, topic, payload);
            return;
        }
        if let Some((id, availability)) = self.topics.get(topic).cloned() {
            if availability {
                self.on_availability(&id, payload);
            } else {
                self.on_state(&id, payload);
            }
            return;
        }
        let Some((base, rest)) = broker::split_base(topic) else {
            return;
        };
        if !matches!(rest, "bridge/devices" | "bridge/state" | "bridge/info") {
            return;
        }
        if !self.bridges.contains_key(base) && self.bridges.len() >= MAX_BRIDGES {
            return;
        }
        let base = base.to_owned();
        match rest {
            "bridge/devices" => match serde_json::from_slice::<Vec<Value>>(payload) {
                Ok(list) => {
                    let devices: Vec<Z2mDevice> = list
                        .into_iter()
                        .filter_map(|v| serde_json::from_value(v).ok())
                        .collect();
                    self.bridges.entry(base.clone()).or_default().devices = devices;
                    self.follow_bridge(&base);
                }
                Err(e) => tracing::warn!("the device list of the bridge {base} cannot be read: {e}"),
            },
            "bridge/state" => {
                let online = match serde_json::from_slice::<Value>(payload) {
                    Ok(Value::Object(o)) => o.get("state").and_then(Value::as_str) == Some("online"),
                    _ => payload == b"online",
                };
                let b = self.bridges.entry(base).or_default();
                if b.online != Some(online) {
                    b.online = Some(online);
                    self.refresh_availability();
                    self.report_health();
                }
            }
            _ => {
                if let Ok(v) = serde_json::from_slice::<Value>(payload) {
                    let version = v.get("version").and_then(Value::as_str).map(str::to_owned);
                    let b = self.bridges.entry(base).or_default();
                    if b.version != version {
                        b.version = version;
                        self.report_health();
                    }
                }
            }
        }
    }

    /// A bridge's new list: devices renamed there are followed under their
    /// new names, and devices whose features changed get a new plan.
    fn follow_bridge(&mut self, base: &str) {
        let Some(b) = self.bridges.get(base) else { return };
        let mut renamed = false;
        let mut changed = Vec::new();
        for s in self.store.devices.iter_mut().filter(|s| s.base == base) {
            let Some(d) = b
                .devices
                .iter()
                .find(|d| d.ieee_address.eq_ignore_ascii_case(&s.ieee))
            else {
                continue;
            };
            if d.friendly_name != s.name {
                tracing::info!(
                    "{}: renamed at {base} from {} to {}",
                    s.id,
                    s.name,
                    d.friendly_name
                );
                s.name = d.friendly_name.clone();
                renamed = true;
            }
            if let Some(def) = &d.definition {
                let plan = z2m::plan(def);
                if plan != s.plan && !plan.parts.is_empty() {
                    s.plan = plan;
                    changed.push(s.clone());
                }
            }
        }
        if renamed || !changed.is_empty() {
            self.save();
        }
        if renamed {
            self.watch();
        }
        for s in changed {
            let a = self
                .live
                .get(&s.id)
                .and_then(|l| l.shown)
                .unwrap_or(Availability::Unknown);
            self.notifier.device(describe(&s, a));
        }
    }

    fn on_availability(&mut self, id: &str, payload: &[u8]) {
        let online = match serde_json::from_slice::<Value>(payload) {
            Ok(Value::Object(o)) => o.get("state").and_then(Value::as_str) == Some("online"),
            _ => payload == b"online",
        };
        if let Some(l) = self.live.get_mut(id) {
            l.own = Some(online);
        }
        self.refresh_availability();
    }

    fn on_state(&mut self, id: &str, payload: &[u8]) {
        let Ok(Value::Object(state)) = serde_json::from_slice::<Value>(payload) else {
            return;
        };
        let Some(s) = self.store.devices.iter().find(|s| s.id == id) else {
            return;
        };
        let Some(l) = self.live.get_mut(id) else { return };
        // Only what changed is told, but every action (a press is an event).
        let changed: Map<String, Value> = state
            .iter()
            .filter(|(k, v)| k.as_str() == "action" || l.state.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, v) in state {
            if k != "action" {
                l.state.insert(k, v);
            }
        }
        l.heard = true;
        let seen = z2m::seen(&s.plan.binds, &changed);
        let at = homesm_base::time::now_ms();
        for (part, cap, value, data) in &seen.readings {
            self.notifier
                .reading(Reading::new(id, part, cap, value, data.clone()).at(at));
        }
        for (part, event, count) in &seen.events {
            let data = count.map(|n| BTreeMap::from([("count".to_owned(), Data::Number(f64::from(n)))]));
            self.notifier.event(id, part, "button", event, data);
        }
        // Commands this state confirms.
        let mut done = Vec::new();
        l.pending.retain(|p| {
            let hit = seen.readings.iter().any(|(part, cap, value, d)| {
                *part == p.expect.0 && *cap == p.expect.1 && *value == p.expect.2 && same(d, &p.expect.3)
            });
            if hit {
                done.push((p.op.clone(), describe_value(&p.expect.3)));
            }
            !hit
        });
        for (op, what) in done {
            self.notifier.operation(
                Operation::new(&op, OpState::Confirmed).evidence(format!("The device reported {what}.")),
            );
        }
        self.refresh_availability();
    }

    /// Each device's availability: offline while the broker has been away
    /// for a minute or its bridge is offline, else as its own availability
    /// topic says, else online once it was heard.
    fn refresh_availability(&mut self) {
        let away = self.lost_at.is_some_and(|t| t.elapsed() >= BROKER_GRACE) || self.store.broker.is_none();
        for s in &self.store.devices {
            let Some(l) = self.live.get_mut(&s.id) else {
                continue;
            };
            let bridge_off = self.bridges.get(&s.base).and_then(|b| b.online) == Some(false);
            let a = if away || bridge_off {
                Availability::Offline
            } else {
                match l.own {
                    Some(true) => Availability::Online,
                    Some(false) => Availability::Offline,
                    None if l.heard => Availability::Online,
                    None => Availability::Unknown,
                }
            };
            if l.shown != Some(a) {
                l.shown = Some(a);
                if a != Availability::Unknown {
                    self.notifier.availability(&s.id, a);
                }
            }
        }
    }

    /// Asks the next device for the state it can tell (`/get`).
    fn ask_next(&mut self) {
        let Some(id) = self.asks.pop_front() else { return };
        let Some(s) = self.store.devices.iter().find(|s| s.id == id) else {
            return;
        };
        let mut ask = Map::new();
        for b in s.plan.binds.iter().filter(|b| b.gettable) {
            if ask.len() >= ASK_MAX {
                break;
            }
            ask.insert(b.property.clone(), Value::String(String::new()));
        }
        if !ask.is_empty() {
            let _ = self.publish(format!("{}/get", s.state_topic()), Value::Object(ask));
        }
    }

    /// Adds devices of a bridge; the step that says what was added.
    fn add(&mut self, chosen: Vec<(String, Z2mDevice)>) -> Step {
        let mut added = Vec::new();
        let mut left = Vec::new();
        for (base, d) in chosen {
            if self.store.devices.len() >= MAX_DEVICES {
                return Step::error(
                    "Not all were added",
                    Some(format!("This module serves at most {MAX_DEVICES} devices.")),
                );
            }
            let (Some(id), Some(def)) = (z2m::device_id(&d.ieee_address), d.definition.as_ref()) else {
                continue;
            };
            let plan = z2m::plan(def);
            if plan.parts.is_empty() {
                left.push(format!("{} (nothing this module can read)", d.friendly_name));
                continue;
            }
            for l in &plan.left_out {
                left.push(format!("{}: {l}", d.friendly_name));
            }
            let s = Stored {
                id: id.clone(),
                base,
                ieee: d.ieee_address.to_ascii_lowercase(),
                name: d.friendly_name.clone(),
                maker: def.vendor.clone(),
                model: def.description.clone(),
                model_id: def.model.clone(),
                plan,
                key: String::new(),
                ha: None,
            };
            self.notifier.device(describe(&s, Availability::Unknown));
            self.live.insert(id.clone(), Live::default());
            self.asks.push_back(id.clone());
            added.push(d.friendly_name.clone());
            self.store.devices.push(s);
            tracing::info!("added {id}");
        }
        self.added(added, left)
    }

    /// Saves and follows what was added; the step that says so.
    fn added(&mut self, added: Vec<String>, left: Vec<String>) -> Step {
        self.save();
        self.watch();
        self.refresh_availability();
        self.report_health();
        let title = match added.as_slice() {
            [] => return Step::error("Nothing was added", Some(left.join("; "))),
            [one] => format!("Added {one}"),
            many => format!("Added {} devices", many.len()),
        };
        let mut text =
            "Its state comes through the MQTT broker; commands are confirmed by the state it reports."
                .to_owned();
        if !left.is_empty() {
            text.push_str(&format!(" Not placed: {}.", left.join("; ")));
        }
        Step::done(title, Some(text))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.store.devices.len();
        self.store.devices.retain(|d| d.id != id);
        if before == self.store.devices.len() {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        if let Some(l) = self.live.remove(id) {
            for p in l.pending {
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error("The device was removed."));
            }
        }
        self.save();
        self.watch();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    /// Checks a command and sends it to the device's `/set` topic.
    fn command(&mut self, p: &CommandParams) -> Result<(), RpcError> {
        let s = self
            .store
            .devices
            .iter()
            .find(|d| d.id == p.device)
            .cloned()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if let Some(plan) = s.ha.clone() {
            return self.command_announced(&s, &plan, p);
        }
        let live_state = self.live.get(&s.id).map(|l| l.state.clone()).unwrap_or_default();
        let (payload, expect) = build(&s.plan.binds, p, &live_state)?;
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.max(1));
        let offline = self.live.get(&s.id).and_then(|l| l.shown) == Some(Availability::Offline);
        if offline {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error("The device is offline at its Zigbee2MQTT bridge."),
            );
            return Ok(());
        }
        if !self.publish(format!("{}/set", s.state_topic()), payload) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("The MQTT broker is not connected."));
            return Ok(());
        }
        match expect {
            Some(expect) => {
                let l = self.live.entry(s.id.clone()).or_default();
                if l.pending.len() >= MAX_PENDING {
                    l.pending.remove(0);
                }
                l.pending.push(Pending {
                    op: p.op.clone(),
                    deadline,
                    expect,
                });
            }
            None => {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Sent)
                        .evidence("Zigbee2MQTT took the command; this device's state does not show it."),
                );
            }
        }
        Ok(())
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(&params));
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
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// A device as the core sees it.
fn describe(s: &Stored, availability: Availability) -> Device {
    let (identifier, parts, kind) = match &s.ha {
        Some(plan) => (
            Identifier::new("vendor", format!("mqtt:{}", s.key)),
            plan.parts.clone(),
            plan.kind.clone(),
        ),
        None => (
            Identifier::new("zigbee_ieee", z2m::ieee_identifier(&s.ieee)),
            s.plan.parts.clone(),
            s.plan.kind.clone(),
        ),
    };
    Device::new(s.id.clone(), vec![identifier], availability, parts)
        .maker((!s.maker.is_empty()).then(|| s.maker.clone()))
        .model((!s.model.is_empty()).then(|| s.model.clone()))
        .model_id((!s.model_id.is_empty()).then(|| s.model_id.clone()))
        .kind(kind)
        .suggested_name(Some(s.name.clone()))
}

/// Two values the same, numbers within a hundredth of their size.
fn same(a: &Data, b: &Data) -> bool {
    match (a, b) {
        (Data::Number(x), Data::Number(y)) => (x - y).abs() <= (y.abs() * 0.01).max(0.5),
        _ => a == b,
    }
}

fn describe_value(d: &Data) -> String {
    match d {
        Data::Bool(true) => "on".into(),
        Data::Bool(false) => "off".into(),
        Data::Number(n) => format!("{}", (n * 10.0).round() / 10.0),
        Data::Text(t) => t.clone(),
        Data::Color(_) => "the colour".into(),
        Data::Null => "nothing".into(),
    }
}

type Expect = Option<(String, String, String, Data)>;

/// The JSON a command sends, and the value that will confirm it.
fn build(binds: &[Bind], p: &CommandParams, state: &Map<String, Value>) -> Result<(Value, Expect), RpcError> {
    let find = |cap: &str, value: &str| {
        binds
            .iter()
            .find(|b| b.part == p.part && b.capability == cap && b.value == value && b.settable)
    };
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} {} is not a command of this part", p.capability, p.command),
        )
    };
    let arg = |name: &str| p.args.get(name).cloned();
    let num = |name: &str| arg(name).and_then(|d| d.as_f64());
    let bad = |what: &str| RpcError::new(code::INVALID_ARGUMENTS, format!("{} needs {what}", p.command));
    let expect_of = |b: &Bind, d: Data| Some((b.part.clone(), b.capability.clone(), b.value.clone(), d));
    let mut out = Map::new();
    let expect = match (p.capability.as_str(), p.command.as_str()) {
        ("onoff", c @ ("turn_on" | "turn_off" | "toggle")) => {
            let b = find("onoff", "on").ok_or_else(unsupported)?;
            let now = state
                .get(&b.property)
                .and_then(|v| z2m::read(&b.conv, v))
                .and_then(|d| d.as_bool());
            let want = match c {
                "turn_on" => Some(true),
                "turn_off" => Some(false),
                // A toggle delivered twice would undo itself: sent as on or off.
                _ => now.map(|n| !n),
            };
            match want {
                Some(w) => {
                    out.insert(
                        b.property.clone(),
                        z2m::write(&b.conv, &Data::Bool(w)).ok_or_else(unsupported)?,
                    );
                    expect_of(b, Data::Bool(w))
                }
                None => {
                    out.insert(b.property.clone(), json!("TOGGLE"));
                    None
                }
            }
        }
        ("level", "set_level") => {
            let b = find("level", "level").ok_or_else(unsupported)?;
            let level = num("level").ok_or_else(|| bad("level"))?.clamp(0.0, 100.0);
            out.insert(
                b.property.clone(),
                z2m::write(&b.conv, &Data::Number(level)).ok_or_else(unsupported)?,
            );
            transition(&mut out, p);
            expect_of(b, Data::Number(level))
        }
        ("color_temperature", "set_color_temperature") => {
            let b = find("color_temperature", "kelvin").ok_or_else(unsupported)?;
            let k = num("kelvin").ok_or_else(|| bad("kelvin"))?;
            out.insert(
                b.property.clone(),
                z2m::write(&b.conv, &Data::Number(k)).ok_or_else(unsupported)?,
            );
            transition(&mut out, p);
            expect_of(b, Data::Number(k))
        }
        ("color", "set_color") => {
            let b = find("color", "color").ok_or_else(unsupported)?;
            let c = arg("color")
                .filter(|d| matches!(d, Data::Color(_)))
                .ok_or_else(|| bad("a colour"))?;
            out.insert(
                b.property.clone(),
                z2m::write(&b.conv, &c).ok_or_else(|| bad("a colour"))?,
            );
            transition(&mut out, p);
            // A colour comes back in the device's own form: not compared.
            None
        }
        ("window_covering", c @ ("open" | "close" | "stop")) => {
            let b = binds
                .iter()
                .find(|b| b.part == p.part && b.capability == "window_covering" && b.value.is_empty())
                .ok_or_else(unsupported)?;
            let word = match c {
                "open" => "OPEN",
                "close" => "CLOSE",
                _ => "STOP",
            };
            out.insert(b.property.clone(), json!(word));
            None
        }
        ("window_covering", c @ ("set_position" | "set_tilt")) => {
            let value = if c == "set_position" { "position" } else { "tilt" };
            let b = find("window_covering", value).ok_or_else(unsupported)?;
            let n = num(value).ok_or_else(|| bad(value))?.clamp(0.0, 100.0);
            out.insert(b.property.clone(), json!(n.round()));
            // A blind takes longer than a deadline to get there.
            None
        }
        ("lock", c @ ("lock" | "unlock")) => {
            let b = find("lock", "state").ok_or_else(unsupported)?;
            let word = if c == "lock" { "locked" } else { "unlocked" };
            out.insert(
                b.property.clone(),
                z2m::write(&b.conv, &Data::Text(word.into())).ok_or_else(unsupported)?,
            );
            expect_of(b, Data::Text(word.into()))
        }
        ("thermostat", "set_setpoint") => {
            let b = find("thermostat", "setpoint").ok_or_else(unsupported)?;
            let t = num("setpoint").ok_or_else(|| bad("setpoint"))?;
            out.insert(
                b.property.clone(),
                z2m::write(&b.conv, &Data::Number(t)).ok_or_else(unsupported)?,
            );
            expect_of(b, Data::Number(t))
        }
        ("thermostat", "set_mode") | ("fan", "set_mode") => {
            let b = find(&p.capability, "mode").ok_or_else(unsupported)?;
            let m = arg("mode").ok_or_else(|| bad("mode"))?;
            let v = z2m::write(&b.conv, &m)
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "the device has no such mode"))?;
            out.insert(b.property.clone(), v);
            expect_of(b, m)
        }
        _ => return Err(unsupported()),
    };
    Ok((Value::Object(out), expect))
}

/// A command's transition, in seconds as Zigbee2MQTT takes it.
fn transition(out: &mut Map<String, Value>, p: &CommandParams) {
    if let Some(Data::Text(t)) = p.args.get("transition")
        && let Some(ms) = homesm_base::time::parse_duration(t)
    {
        out.insert("transition".into(), json!(ms as f64 / 1000.0));
    }
}

/// How many devices the module serves, as its health says it: "1 device",
/// "N devices" otherwise.
fn devices_said(n: usize) -> String {
    if n == 1 {
        "1 device".to_owned()
    } else {
        format!("{n} devices")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_health_says_1_device_and_n_devices() {
        assert_eq!(devices_said(0), "0 devices");
        assert_eq!(devices_said(1), "1 device");
        assert_eq!(devices_said(2), "2 devices");
    }

    #[test]
    fn info_offers_add_and_the_broker() {
        let i = info();
        assert_eq!(i.id, "mqtt");
        assert_eq!(
            i.setup.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["add", "broker"]
        );
    }

    #[test]
    fn a_toggle_is_sent_as_on_or_off_when_the_state_is_known() {
        let def: z2m::Definition = serde_json::from_str(
            r#"{"model":"m","vendor":"v","description":"Smart plug","exposes":[{"type":"switch","features":[
            {"type":"binary","name":"state","property":"state","access":7,"value_on":"ON","value_off":"OFF","value_toggle":"TOGGLE"}]}]}"#,
        )
        .unwrap();
        let plan = z2m::plan(&def);
        assert_eq!(plan.kind.as_deref(), Some("plug"));
        let p: CommandParams = serde_json::from_value(json!({
            "op": "o", "device": "d", "part": "main", "capability": "onoff", "command": "toggle",
            "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap();
        let state: Map<String, Value> = serde_json::from_str(r#"{"state":"ON"}"#).unwrap();
        let (payload, expect) = build(&plan.binds, &p, &state).unwrap();
        assert_eq!(payload, json!({"state": "OFF"}));
        assert_eq!(expect.map(|e| e.3), Some(Data::Bool(false)));
        let (payload, expect) = build(&plan.binds, &p, &Map::new()).unwrap();
        assert_eq!(payload, json!({"state": "TOGGLE"}));
        assert!(expect.is_none());
        let mut q = p.clone();
        q.capability = "level".into();
        q.command = "set_level".into();
        assert_eq!(
            build(&plan.binds, &q, &state).unwrap_err().code,
            code::UNSUPPORTED_COMMAND
        );
    }
}
