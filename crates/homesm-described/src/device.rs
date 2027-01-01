//! A device at run time. Each device is one task: it holds the device's last
//! readings, its commands in progress and the driver for its protocol, and
//! sleeps until the next poll, deadline or stale reading is due.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use homesm_base::catalogue::ValueType;
use homesm_base::{Data, Quality};
use homesm_modkit::Notifier;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, OpState, Operation, Part, PartCapability,
    Reading, Reconnect,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::convert;
use crate::desc::{CommandBinding, Model, NumberOrText, Protocol};

/// What was entered for a description's settings.
pub type Settings = BTreeMap<String, Value>;

/// A configured device: its id, its description and its settings.
#[derive(Debug)]
pub struct Instance {
    pub id: String,
    pub model: Arc<Model>,
    pub settings: Settings,
    /// Over HTTPS to an address the person entered: the SHA-256 of the
    /// certificate it showed when it was added (`tls_sha256`).
    pub pin: Option<String>,
}

impl Instance {
    /// A setting as text: what was entered, or the description's default.
    pub fn setting(&self, name: &str) -> Option<String> {
        self.settings
            .get(name)
            .or_else(|| self.model.desc.settings.get(name)?.default.as_ref())
            .map(convert::setting_text)
    }

    /// Fills `{setting}` placeholders.
    pub fn fill(&self, text: &str) -> Result<String, String> {
        convert::fill(text, |n| self.setting(n))
    }

    /// A number or a `{setting}` for one.
    pub fn number(&self, v: &NumberOrText) -> Result<i64, String> {
        match v {
            NumberOrText::Number(n) => Ok(*n),
            NumberOrText::Text(t) => {
                let text = self.fill(t)?;
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.fract() == 0.0)
                    .map(|n| n as i64)
                    .ok_or_else(|| format!("{text} is not a whole number"))
            }
        }
    }

    /// The full topic of a binding: under the base topic, or absolute when
    /// it starts with `/`.
    pub fn topic(&self, topic: &str) -> Result<String, String> {
        if let Some(abs) = topic.strip_prefix('/') {
            return self.fill(abs);
        }
        let base = self
            .model
            .desc
            .connection
            .as_ref()
            .and_then(|c| c.mqtt.as_ref())
            .map(|m| m.base_topic.as_str())
            .unwrap_or_default();
        Ok(format!("{}/{}", self.fill(base)?, self.fill(topic)?))
    }

    fn identifiers(&self) -> Vec<Identifier> {
        let conn = self.model.desc.connection.as_ref();
        let (scheme, value) = match self.model.desc.protocol {
            Protocol::Http => {
                let base = conn
                    .and_then(|c| c.http.as_ref())
                    .and_then(|h| self.fill(&h.base).ok())
                    .unwrap_or_default();
                let authority = base
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .split('/')
                    .next()
                    .unwrap_or_default();
                let host = convert::host_port(authority, 80).map(|h| h.0).unwrap_or_default();
                if host.parse::<std::net::IpAddr>().is_ok() {
                    ("ip", host)
                } else {
                    ("vendor", format!("http:{authority}"))
                }
            }
            Protocol::Modbus => {
                let m = conn.and_then(|c| c.modbus.as_ref());
                let host = m
                    .and_then(|m| m.host.as_ref())
                    .and_then(|h| self.fill(h).ok())
                    .unwrap_or_default();
                let port = m
                    .and_then(|m| m.port.as_ref())
                    .and_then(|p| self.number(p).ok())
                    .unwrap_or(502);
                let unit = m.and_then(|m| self.number(&m.unit).ok()).unwrap_or(0);
                ("vendor", format!("modbus:{host}:{port}/{unit}"))
            }
            _ => {
                let base = conn
                    .and_then(|c| c.mqtt.as_ref())
                    .and_then(|m| self.fill(&m.base_topic).ok())
                    .unwrap_or_default();
                ("vendor", format!("mqtt:{base}"))
            }
        };
        let mut value = value;
        if value.len() > 128 {
            let mut cut = 128;
            while !value.is_char_boundary(cut) {
                cut -= 1;
            }
            value.truncate(cut);
        }
        vec![Identifier::new(scheme, value)]
    }

    /// Whether the device has an address of its own that Reconnect can try
    /// again or change: one the person entered, over HTTP or Modbus TCP. An
    /// MQTT device, a topic and a host the description writes out have
    /// none.
    pub fn has_address(&self) -> bool {
        let conn = self.model.desc.connection.as_ref();
        match self.model.desc.protocol {
            Protocol::Http => conn
                .and_then(|c| c.http.as_ref())
                .is_some_and(|h| !h.host_written_out()),
            Protocol::Modbus => conn
                .and_then(|c| c.modbus.as_ref())
                .and_then(|m| m.host.as_deref())
                .is_some_and(|h| !convert::placeholders(h).is_empty()),
            _ => false,
        }
    }

    /// Whether it is asked at a host its description writes out: Reconnect
    /// asks it once more there, and offers no other address.
    pub fn fixed_host(&self) -> bool {
        let conn = self.model.desc.connection.as_ref();
        match self.model.desc.protocol {
            Protocol::Http => conn
                .and_then(|c| c.http.as_ref())
                .is_some_and(|h| h.host_written_out()),
            Protocol::Modbus => conn
                .and_then(|c| c.modbus.as_ref())
                .and_then(|m| m.host.as_deref())
                .is_some_and(|h| convert::placeholders(h).is_empty()),
            _ => false,
        }
    }

    /// What the device says of Reconnect when nothing holds it back: `none`
    /// when it has no address at all (an MQTT device or topic), else nothing
    /// (the module's listed conversation applies).
    pub fn reconnect(&self) -> Option<Reconnect> {
        (!self.has_address() && !self.fixed_host()).then_some(Reconnect::None)
    }

    /// The device as the inventory shows it.
    pub fn inventory(&self, availability: Availability) -> Device {
        let d = &self.model.desc;
        let parts = d
            .parts
            .iter()
            .map(|p| {
                Part::new(
                    p.id.clone(),
                    p.capabilities
                        .iter()
                        .map(|u| {
                            let cap = homesm_base::catalogue::Catalogue::get().capability(&u.capability);
                            let optional =
                                |v: &&String| cap.and_then(|c| c.value(v)).is_some_and(|d| d.optional);
                            let mut pc = PartCapability::new(&u.capability);
                            pc.features = u.features.clone();
                            // A command the description maps brings the feature it needs.
                            for f in u
                                .commands
                                .keys()
                                .filter_map(|c| cap.and_then(|x| x.command(c))?.feature.clone())
                            {
                                if !pc.features.contains(&f) {
                                    pc.features.push(f);
                                }
                            }
                            pc.values = u.values.keys().filter(optional).cloned().collect();
                            pc.limits = u
                                .limits
                                .iter()
                                .map(|(k, l)| {
                                    let limits = Limits::new()
                                        .min(l.min)
                                        .max(l.max)
                                        .step(l.step)
                                        .options(l.options.clone());
                                    (k.clone(), limits)
                                })
                                .collect();
                            pc
                        })
                        .collect(),
                )
                .kind(p.kind.clone())
                .label(p.title.clone())
            })
            .collect();
        // An MQTT topic matched no description; it is named after its topic.
        let topic = d.id == crate::topic::DESCRIPTION;
        Device::new(self.id.clone(), self.identifiers(), availability, parts)
            .maker(d.maker.clone())
            .model(d.model.clone())
            .kind(d.kind.clone())
            .description((!topic).then(|| d.id.clone()))
            .suggested_name(topic.then(|| crate::topic::suggested_name(&self.settings)))
            .reconnect(self.reconnect())
    }
}

/// What a device task is told.
#[derive(Debug)]
pub enum DeviceMsg {
    /// A command the module accepted, and when.
    Command(Box<CommandParams>, Instant),
    /// A message on one of the device's topics; `retained` when the broker
    /// kept it and hands it over because the topic was just subscribed to.
    Mqtt {
        topic: String,
        payload: Bytes,
        retained: bool,
    },
    /// The broker connection came up or went down.
    Broker(bool),
}

/// How a device took a command.
#[derive(Debug, PartialEq)]
pub enum Ack {
    /// The device itself answered that it took it.
    Device(String),
    /// It went out; the protocol gives no confirmation.
    Published(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Expect {
    Bool(bool),
    Number(f64, f64),
    Text(String),
}

impl Expect {
    fn met(&self, d: &Data) -> bool {
        match (self, d) {
            (Expect::Bool(a), Data::Bool(b)) => a == b,
            (Expect::Number(a, tol), Data::Number(b)) => (a - b).abs() <= *tol,
            (Expect::Text(a), Data::Text(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Debug)]
struct Pending {
    op: String,
    /// The value (its index in the model) and the state it must show.
    expects: Vec<(usize, Expect, bool)>,
    deadline: Instant,
}

#[derive(Debug)]
struct Last {
    data: Data,
    at: i64,
    stale_at: Option<Instant>,
}

fn data_text(d: &Data) -> String {
    match d {
        Data::Bool(b) => b.to_string(),
        Data::Number(n) => convert::num(*n).to_string(),
        Data::Text(t) => t.clone(),
        Data::Color(c) => serde_json::to_string(c).unwrap_or_default(),
        Data::Null => "nothing".into(),
    }
}

/// A device task's state that every protocol shares.
pub struct Ctx {
    pub inst: Arc<Instance>,
    pub notifier: Notifier,
    last: Vec<Option<Last>>,
    pending: Vec<Pending>,
    online: Option<bool>,
    /// What keeps the device from being reached that the person can mend
    /// (another certificate), told to the module for its health and for
    /// Reconnect. `None` until the first is told.
    problem: Option<Option<String>>,
    problems: Option<mpsc::Sender<(String, Option<String>)>>,
    /// Whether the device is held back for a person (a certificate
    /// problem), as last told in the inventory (`reconnect: needed`).
    held: bool,
    /// Whether the device answers, shared with the module (Reconnect).
    reached: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Ctx {
    pub fn new(inst: Arc<Instance>, notifier: Notifier) -> Ctx {
        let n = inst.model.values.len();
        Ctx {
            inst,
            notifier,
            last: (0..n).map(|_| None).collect(),
            pending: Vec::new(),
            online: None,
            problem: None,
            problems: None,
            held: false,
            reached: None,
        }
    }

    /// Tells the module whether the device answers, in `reached`.
    pub fn watching(mut self, reached: Arc<std::sync::atomic::AtomicBool>) -> Ctx {
        self.reached = Some(reached);
        self
    }

    /// Tells the module the device's problems, by its id.
    pub fn telling(mut self, problems: mpsc::Sender<(String, Option<String>)>) -> Ctx {
        self.problems = Some(problems);
        self
    }

    pub fn id(&self) -> &str {
        &self.inst.id
    }

    /// The device's problem, as last told.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_ref().and_then(|p| p.as_deref())
    }

    /// The device's problem changed: told to the module once per change. A
    /// certificate problem holds the device back for a person, and the
    /// inventory says so (`reconnect: needed`) until it is gone.
    pub fn set_problem(&mut self, problem: Option<String>) {
        if self.problem.as_ref() == Some(&problem) {
            return;
        }
        let held = problem
            .as_deref()
            .is_some_and(crate::http::is_certificate_problem);
        if held != self.held {
            self.held = held;
            let reconnect = if held {
                Some(Reconnect::Needed)
            } else {
                self.inst.reconnect()
            };
            self.notifier.reconnect(&self.inst.id, reconnect);
        }
        self.problem = Some(problem.clone());
        if let Some(tx) = &self.problems {
            // A full queue drops the change, and the next poll tells it
            // again.
            if tx.try_send((self.inst.id.clone(), problem)).is_err() {
                self.problem = None;
            }
        }
    }

    /// Reads a device's value for binding `idx` and reports it. Returns
    /// false when the value does not fit (the description does not expect
    /// what the device sent).
    pub fn read(&mut self, idx: usize, raw: &Value) -> bool {
        let model = self.inst.model.clone();
        let Some(b) = model.values.get(idx) else {
            return false;
        };
        match convert::to_catalogue(raw, &b.transform, b.def) {
            Some(data) => {
                self.report(idx, data);
                true
            }
            None => {
                tracing::debug!(
                    "{}: {} {}.{}: {raw} does not fit",
                    self.inst.id,
                    b.part,
                    b.capability,
                    b.value
                );
                false
            }
        }
    }

    /// Reports a fresh reading, and confirms the commands it shows done.
    pub fn report(&mut self, idx: usize, data: Data) {
        self.report_from(idx, data, homesm_base::time::now_ms());
    }

    /// Reports a reading the device took at `at` (milliseconds since
    /// 1970), and confirms the commands it shows done.
    pub fn report_from(&mut self, idx: usize, data: Data, at: i64) {
        let model = self.inst.model.clone();
        let Some(b) = model.values.get(idx) else {
            return;
        };
        self.notifier.reading(
            Reading::new(
                self.inst.id.clone(),
                b.part.clone(),
                b.capability.clone(),
                b.value.clone(),
                data.clone(),
            )
            .at(at),
        );
        self.confirm(idx, &data);
        self.last[idx] = Some(Last {
            data,
            at,
            stale_at: b.stale_after.map(|d| Instant::now() + d),
        });
    }

    /// Confirms the commands that a reading of value `idx` shows done,
    /// before the reading itself is reported.
    pub fn confirm(&mut self, idx: usize, data: &Data) {
        let model = self.inst.model.clone();
        let Some(b) = model.values.get(idx) else {
            return;
        };
        let mut done = Vec::new();
        for (k, p) in self.pending.iter_mut().enumerate() {
            for (i, e, met) in p.expects.iter_mut() {
                if *i == idx && e.met(data) {
                    *met = true;
                }
            }
            if p.expects.iter().all(|e| e.2) {
                done.push(k);
            }
        }
        for k in done.into_iter().rev() {
            let p = self.pending.remove(k);
            let evidence = format!("the device reported {} = {}", b.value, data_text(data));
            self.notifier
                .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
        }
    }

    /// Whether a command in progress waits for this reading of value `idx`.
    pub fn expects(&self, idx: usize, data: &Data) -> bool {
        self.pending.iter().any(|p| {
            p.expects
                .iter()
                .any(|(i, e, met)| *i == idx && !met && e.met(data))
        })
    }

    /// The device was reached, or could not be. Going offline makes its
    /// readings unavailable (the kit reports them so).
    pub fn set_online(&mut self, online: bool) {
        if self.online == Some(online) {
            return;
        }
        self.online = Some(online);
        if let Some(r) = &self.reached {
            r.store(online, std::sync::atomic::Ordering::Relaxed);
        }
        let availability = if online {
            tracing::info!("{} is reachable", self.inst.id);
            Availability::Online
        } else {
            for l in self.last.iter_mut() {
                *l = None;
            }
            Availability::Offline
        };
        self.notifier.availability(&self.inst.id, availability);
    }

    /// The states a command must lead to, from the catalogue: `turn_on`
    /// makes `on` true; an argument with a value's name sets that value.
    fn expectations(
        &self,
        cmd: &CommandBinding,
        args: &BTreeMap<String, Data>,
    ) -> Vec<(usize, Expect, bool)> {
        let model = &self.inst.model;
        let value = |id: &str| {
            model
                .values
                .iter()
                .position(|b| b.part == cmd.part && b.capability == cmd.capability && b.value == id)
        };
        let mut out = Vec::new();
        if cmd.capability == crate::topic::CAPABILITY {
            // `publish` shows only when the topic hears its own message.
            if let (Some(i), Some(text)) = (value("text"), crate::topic::echo(&self.inst, args)) {
                out.push((i, Expect::Text(text), false));
            }
            return out;
        }
        if cmd.capability == "onoff" {
            if let Some(i) = value("on") {
                let want = match cmd.command.as_str() {
                    "turn_on" => Some(true),
                    "turn_off" => Some(false),
                    "toggle" => match self.last[i].as_ref().map(|l| &l.data) {
                        Some(Data::Bool(b)) => Some(!b),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(w) = want {
                    out.push((i, Expect::Bool(w), false));
                }
            }
            return out;
        }
        for (name, data) in args {
            let Some(i) = value(name) else {
                continue;
            };
            let def = model.values[i].def;
            let e = match data {
                Data::Bool(b) => Expect::Bool(*b),
                Data::Number(n) => {
                    let range = match (def.min, def.max) {
                        (Some(lo), Some(hi)) => (hi - lo) / 100.0,
                        _ => 0.0,
                    };
                    let tol = def.step.unwrap_or(0.0).max(range).max(n.abs() * 0.005).max(1e-6);
                    Expect::Number(*n, tol)
                }
                Data::Text(t) if matches!(def.kind, ValueType::Enum | ValueType::Text) => {
                    Expect::Text(t.clone())
                }
                _ => continue,
            };
            out.push((i, e, false));
        }
        out
    }

    fn finish(&mut self, op: &str, state: OpState, text: String) {
        self.pending.retain(|p| p.op != op);
        let mut o = Operation::new(op, state);
        if state == OpState::Failed {
            o = o.error(text);
        } else {
            o = o.evidence(text);
        }
        self.notifier.operation(o);
    }

    fn is_pending(&self, op: &str) -> bool {
        self.pending.iter().any(|p| p.op == op)
    }

    /// The next deadline or stale reading.
    fn next_wake(&self) -> Option<Instant> {
        let deadlines = self.pending.iter().map(|p| p.deadline);
        let stale = self.last.iter().flatten().filter_map(|l| l.stale_at);
        deadlines.chain(stale).min()
    }

    /// Commands past their deadline end as unknown; readings older than
    /// the device's reporting interval are reported again as stale.
    fn on_wake(&mut self, now: Instant) {
        let late: Vec<String> = self
            .pending
            .iter()
            .filter(|p| p.deadline <= now)
            .map(|p| p.op.clone())
            .collect();
        for op in late {
            self.finish(
                &op,
                OpState::Unknown,
                "no reading showed the new state before the deadline".into(),
            );
        }
        let model = self.inst.model.clone();
        for (idx, last) in self.last.iter_mut().enumerate() {
            let Some(l) = last else {
                continue;
            };
            if l.stale_at.is_some_and(|t| t <= now) {
                l.stale_at = None;
                let b = &model.values[idx];
                self.notifier.reading(
                    Reading::new(
                        self.inst.id.clone(),
                        b.part.clone(),
                        b.capability.clone(),
                        b.value.clone(),
                        l.data.clone(),
                    )
                    .at(l.at)
                    .quality(Quality::Stale),
                );
            }
        }
    }
}

/// When a poll runs next. After a success, one interval later; after a
/// first failure, again within 5 s; while the device is unreachable, every
/// interval but at least every 10 s and at most every 60 s.
pub fn next_due(due: Instant, every: Duration, now: Instant, ok: bool, failures: u32) -> Instant {
    if ok {
        let next = due + every;
        return if next <= now { now + every } else { next };
    }
    if failures <= 1 {
        now + every.min(Duration::from_secs(5))
    } else {
        now + every.clamp(Duration::from_secs(10), Duration::from_secs(60))
    }
}

/// The protocol side of a device.
pub enum Driver {
    Http(crate::http::HttpDriver),
    Modbus(crate::modbus::ModbusDriver),
    Mqtt(crate::mqtt::MqttDriver),
    Topic(crate::topic::TopicDriver),
}

impl Driver {
    fn next_due(&self) -> Option<Instant> {
        match self {
            Driver::Http(d) => d.next_due(),
            Driver::Modbus(d) => d.next_due(),
            Driver::Mqtt(_) => None,
            Driver::Topic(d) => d.next_due(),
        }
    }

    async fn poll_due(&mut self, ctx: &mut Ctx, now: Instant) {
        match self {
            Driver::Http(d) => d.poll_due(ctx, now).await,
            Driver::Modbus(d) => d.poll_due(ctx, now).await,
            Driver::Mqtt(_) => {}
            Driver::Topic(d) => d.due(ctx, now),
        }
    }

    async fn send(
        &mut self,
        ctx: &mut Ctx,
        cmd: &CommandBinding,
        args: &BTreeMap<String, Data>,
    ) -> Result<Ack, String> {
        match self {
            Driver::Http(d) => d.send(ctx, cmd, args).await,
            Driver::Modbus(d) => d.send(ctx, cmd, args).await,
            Driver::Mqtt(d) => d.send(ctx, cmd, args).await,
            Driver::Topic(d) => d.send(args).await,
        }
    }

    /// What the broker task dropped of an MQTT topic's messages, when it
    /// changes; for other devices, never.
    async fn dropped(&mut self) -> u64 {
        match self {
            Driver::Topic(d) => d.dropped_changed().await,
            _ => std::future::pending().await,
        }
    }

    async fn refresh(&mut self, ctx: &mut Ctx, values: &[usize]) {
        match self {
            Driver::Http(d) => d.refresh(ctx, values).await,
            Driver::Modbus(d) => d.refresh(ctx, values).await,
            Driver::Mqtt(_) | Driver::Topic(_) => {}
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The device's task, until its inbox closes or the task is stopped.
pub async fn run(mut ctx: Ctx, mut driver: Driver, mut inbox: mpsc::Receiver<DeviceMsg>) {
    match &mut driver {
        Driver::Mqtt(d) => d.start(&mut ctx),
        Driver::Topic(d) => d.start(&mut ctx),
        Driver::Http(d) => d.start(&mut ctx),
        Driver::Modbus(_) => {}
    }
    loop {
        let wake = match (driver.next_due(), ctx.next_wake()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        tokio::select! {
            msg = inbox.recv() => match msg {
                None => break,
                Some(DeviceMsg::Command(p, accepted)) => command(&mut ctx, &mut driver, *p, accepted).await,
                Some(DeviceMsg::Mqtt { topic, payload, retained }) => match &mut driver {
                    Driver::Mqtt(d) => d.on_message(&mut ctx, &topic, &payload),
                    Driver::Topic(d) => d.on_message(&mut ctx, &topic, &payload, retained),
                    _ => {}
                },
                Some(DeviceMsg::Broker(up)) => match &mut driver {
                    Driver::Mqtt(d) => d.on_broker(&mut ctx, up),
                    Driver::Topic(d) => d.on_broker(&mut ctx, up),
                    _ => {}
                },
            },
            n = driver.dropped() => {
                if let Driver::Topic(d) = &mut driver {
                    d.on_dropped(&mut ctx, n);
                }
            }
            _ = sleep_until(wake) => {
                driver.poll_due(&mut ctx, Instant::now()).await;
                ctx.on_wake(Instant::now());
            }
        }
    }
}

/// Sends a command and reports its outcome: confirmed when the device's
/// answer or a following reading shows the new state; sent when the
/// protocol gives no confirmation; failed with the reason; unknown when
/// nothing showed it before the deadline.
async fn command(ctx: &mut Ctx, driver: &mut Driver, p: CommandParams, accepted: Instant) {
    let deadline = accepted + Duration::from_millis(p.deadline_ms);
    if Instant::now() >= deadline {
        ctx.finish(
            &p.op,
            OpState::Failed,
            "the deadline passed before the command could be sent".into(),
        );
        return;
    }
    let model = ctx.inst.model.clone();
    let Some(binding) = model.command(&p.part, &p.capability, &p.command) else {
        ctx.finish(&p.op, OpState::Failed, "the device has no such command".into());
        return;
    };
    let expects = ctx.expectations(binding, &p.args);
    let watched: Vec<usize> = expects.iter().map(|e| e.0).collect();
    if !expects.is_empty() {
        ctx.pending.push(Pending {
            op: p.op.clone(),
            expects,
            deadline,
        });
    }
    match tokio::time::timeout_at(deadline, driver.send(ctx, binding, &p.args)).await {
        Err(_) => ctx.finish(
            &p.op,
            OpState::Unknown,
            "the device did not answer before the deadline".into(),
        ),
        Ok(Err(e)) => ctx.finish(&p.op, OpState::Failed, e),
        Ok(Ok(ack)) => {
            if watched.is_empty() {
                // Nothing to read back: the device's answer is all there is.
                let stateless = binding.cap.values.is_empty();
                let (state, text) = match ack {
                    Ack::Device(t) if stateless => (OpState::Confirmed, t),
                    Ack::Device(t) => (
                        OpState::Sent,
                        format!("{t}; the description has no reading that shows the new state"),
                    ),
                    Ack::Published(t) => (OpState::Sent, t),
                };
                ctx.finish(&p.op, state, text);
            } else if ctx.is_pending(&p.op) {
                // The answer did not show the state: read it again. What
                // is still missing is waited for until the deadline.
                let _ = tokio::time::timeout_at(deadline, driver.refresh(ctx, &watched)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_are_scheduled_exactly() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        assert_eq!(next_due(t0, s(30), t0 + s(1), true, 0), t0 + s(30));
        // Late: the next one is a whole interval after now, never a burst.
        assert_eq!(next_due(t0, s(30), t0 + s(45), true, 0), t0 + s(75));
        assert_eq!(next_due(t0, s(30), t0, false, 1), t0 + s(5));
        assert_eq!(next_due(t0, s(2), t0, false, 1), t0 + s(2));
        assert_eq!(next_due(t0, s(2), t0, false, 3), t0 + s(10));
        assert_eq!(next_due(t0, s(600), t0, false, 3), t0 + s(60));
    }
}
