//! MQTT devices, through one broker connection for the whole module. The
//! broker task subscribes to every device's topics (an MQTT topic's with
//! `+` and `#`), sends each message to the devices it belongs to, publishes
//! commands, and reconnects by itself with growing pauses (1 s to 60 s).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::Duration;

use bytes::Bytes;
use homesm_base::Data;
use homesm_mqtt::client::{self, Address, Event, Options};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::convert::{self, Transform};
use crate::desc::{CommandBinding, Sink, Source};
use crate::device::{Ack, Ctx, DeviceMsg, Instance};
use crate::limits;
use crate::store::Broker;
use crate::topic;

/// Requests to the broker task.
#[derive(Debug)]
enum BrokerReq {
    Register {
        device: String,
        topics: Vec<String>,
        inbox: mpsc::Sender<DeviceMsg>,
        /// For an MQTT topic: its messages are passed on at its rate, and
        /// what is dropped is counted here.
        dropped: Option<watch::Sender<u64>>,
    },
    Unregister {
        device: String,
    },
    Publish {
        topic: String,
        payload: Vec<u8>,
        retain: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Probe {
        id: u64,
        topics: Vec<String>,
        reply: oneshot::Sender<Result<String, String>>,
    },
    ProbeEnd {
        id: u64,
    },
    /// Like a probe, but every message on the topics is passed on, until
    /// `ProbeEnd`.
    Listen {
        id: u64,
        topics: Vec<String>,
        messages: mpsc::Sender<(String, Bytes)>,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// Messages on some topics, while it is kept (`BrokerHandle::listen`).
pub struct Listener {
    id: u64,
    pub messages: mpsc::Receiver<(String, Bytes)>,
    tx: mpsc::Sender<BrokerReq>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.tx.try_send(BrokerReq::ProbeEnd { id: self.id });
    }
}

static NEXT_PROBE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The module's handle on the broker task. Dropping every handle stops it.
#[derive(Debug, Clone)]
pub struct BrokerHandle {
    tx: mpsc::Sender<BrokerReq>,
    place: String,
}

/// The broker connection came up (`Ok`) or went down, with the reason.
pub type BrokerState = Result<(), String>;

impl BrokerHandle {
    pub fn register(&self, device: &str, topics: Vec<String>, inbox: mpsc::Sender<DeviceMsg>) {
        self.register_with(device, topics, inbox, None);
    }

    /// Registers an MQTT topic: its messages are passed on at most at
    /// `limits::TOPIC_RATE`, and the count of those dropped (over the rate,
    /// or with the device's inbox full) goes to `dropped`.
    pub fn register_topic(
        &self,
        device: &str,
        filter: String,
        inbox: mpsc::Sender<DeviceMsg>,
        dropped: watch::Sender<u64>,
    ) {
        self.register_with(device, vec![filter], inbox, Some(dropped));
    }

    fn register_with(
        &self,
        device: &str,
        topics: Vec<String>,
        inbox: mpsc::Sender<DeviceMsg>,
        dropped: Option<watch::Sender<u64>>,
    ) {
        let req = BrokerReq::Register {
            device: device.to_owned(),
            topics,
            inbox,
            dropped,
        };
        if self.tx.try_send(req).is_err() {
            tracing::warn!("the MQTT broker task is busy; {device} is not subscribed");
        }
    }

    pub fn unregister(&self, device: &str) {
        let _ = self.tx.try_send(BrokerReq::Unregister {
            device: device.to_owned(),
        });
    }

    pub async fn publish(&self, topic: String, payload: Vec<u8>, retain: bool) -> Result<(), String> {
        let (reply, rx) = oneshot::channel();
        let req = BrokerReq::Publish {
            topic,
            payload,
            retain,
            reply,
        };
        self.tx
            .try_send(req)
            .map_err(|_| "the MQTT broker connection is busy".to_string())?;
        rx.await
            .map_err(|_| "the MQTT broker connection stopped".to_string())?
    }

    /// Subscribes to `topics` and waits up to `wait` for a message on one
    /// of them. `Ok(Some(topic))`: heard; `Ok(None)`: nothing in time.
    pub async fn probe(&self, topics: Vec<String>, wait: Duration) -> Result<Option<String>, String> {
        let id = NEXT_PROBE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (reply, rx) = oneshot::channel();
        self.tx
            .try_send(BrokerReq::Probe { id, topics, reply })
            .map_err(|_| "the MQTT broker connection is busy".to_string())?;
        let heard = tokio::time::timeout(wait, rx).await;
        let _ = self.tx.try_send(BrokerReq::ProbeEnd { id });
        match heard {
            Err(_) => Ok(None),
            Ok(Err(_)) => Err("the MQTT broker connection stopped".into()),
            Ok(Ok(r)) => r.map(Some),
        }
    }

    /// Subscribes to `topics` and passes on each message on them, up to
    /// `limits::LISTEN_MESSAGES` waiting, while the listener is kept.
    pub async fn listen(&self, topics: Vec<String>) -> Result<Listener, String> {
        let id = NEXT_PROBE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (messages, rx) = mpsc::channel(limits::LISTEN_MESSAGES);
        let (reply, answer) = oneshot::channel();
        self.tx
            .try_send(BrokerReq::Listen {
                id,
                topics,
                messages,
                reply,
            })
            .map_err(|_| "the MQTT broker connection is busy".to_string())?;
        let listener = Listener {
            id,
            messages: rx,
            tx: self.tx.clone(),
        };
        answer
            .await
            .map_err(|_| "the MQTT broker connection stopped".to_string())??;
        Ok(listener)
    }

    pub fn place(&self) -> &str {
        &self.place
    }
}

/// The broker as it stands in a sentence.
pub fn place_of(cfg: &Broker) -> String {
    if cfg.home {
        "HomeSM's MQTT broker".into()
    } else {
        format!("the broker at {}:{}", cfg.host, cfg.port)
    }
}

fn options(
    cfg: &Broker,
    socket: Option<&std::path::Path>,
    client_id: String,
    connect_timeout: Duration,
) -> Options {
    let address = if cfg.home {
        Address::Unix(socket.map(std::path::Path::to_path_buf).unwrap_or_default())
    } else {
        Address::Tcp {
            host: cfg.host.clone(),
            port: cfg.port,
        }
    };
    let mut o = Options::new(client_id, address);
    if !cfg.home {
        o = o.credentials(&cfg.user, &cfg.password);
    }
    o.keep_alive = Duration::from_secs(30);
    o.max_packet = limits::MQTT_PACKET;
    o.connect_timeout = connect_timeout;
    o
}

/// Tries a broker before it is saved: connects and waits for its answer.
pub async fn test(cfg: &Broker, socket: Option<&std::path::Path>) -> Result<(), String> {
    let place = place_of(cfg);
    if cfg.home && socket.is_none() {
        return Err("HomeSM's MQTT broker is not on this machine".into());
    }
    let id = format!("homesm-described-test-{}", homesm_base::ids::random(6));
    let o = options(cfg, socket, id, Duration::from_secs(4));
    match tokio::time::timeout(Duration::from_secs(4), client::try_connect(&o)).await {
        Ok(r) => r.map_err(|e| e.plain(&place)),
        Err(_) => Err(format!("{place} did not answer within 4 s")),
    }
}

/// Starts the broker task. Its state changes go to `state` with
/// `generation`, so that the module can tell an old broker's from a new
/// one's.
pub fn start(
    cfg: Broker,
    socket: Option<std::path::PathBuf>,
    generation: u64,
    state: mpsc::Sender<(u64, BrokerState)>,
) -> (BrokerHandle, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(limits::BROKER_QUEUE);
    let place = place_of(&cfg);
    let task = tokio::spawn(run(cfg, socket, generation, rx, state));
    (BrokerHandle { tx, place }, task)
}

struct Registration {
    topics: Vec<String>,
    inbox: mpsc::Sender<DeviceMsg>,
    limit: Option<Limit>,
}

/// An MQTT topic's rate, and what it dropped.
struct Limit {
    bucket: topic::Bucket,
    dropped: u64,
    tell: watch::Sender<u64>,
}

impl Limit {
    fn drop_one(&mut self) {
        self.dropped += 1;
        self.tell.send_replace(self.dropped);
    }
}

struct Probe {
    id: u64,
    topics: Vec<String>,
    reply: Option<oneshot::Sender<Result<String, String>>>,
    messages: Option<mpsc::Sender<(String, Bytes)>>,
}

/// The message before, while copies of it may follow: a broker may send a
/// message once for each of the module's subscriptions it matches (topics
/// with `+` or `#` that overlap others), one copy right after the other.
struct Copies {
    topic: String,
    payload: Bytes,
    retain: bool,
    left: usize,
    until: Instant,
}

impl Copies {
    /// Whether `p` is a copy of the message before; it is then counted.
    fn take(copies: &mut Option<Copies>, p: &client::Message, now: Instant) -> bool {
        let copy = copies.as_ref().is_some_and(|c| {
            c.left > 0
                && now <= c.until
                && c.retain == p.retain
                && c.topic == p.topic
                && c.payload[..] == p.payload[..]
        });
        match copies.as_mut() {
            Some(c) if copy => c.left -= 1,
            _ => *copies = None,
        }
        copy
    }
}

/// The distinct subscriptions among `filters` that `topic` matches.
fn subscriptions_matched<'a>(filters: impl Iterator<Item = &'a String>, topic: &str) -> usize {
    let mut seen: Vec<&str> = Vec::new();
    for f in filters {
        if topic::matches(f, topic) && !seen.contains(&f.as_str()) {
            seen.push(f);
        }
    }
    seen.len()
}

async fn run(
    cfg: Broker,
    socket: Option<std::path::PathBuf>,
    generation: u64,
    mut rx: mpsc::Receiver<BrokerReq>,
    state: mpsc::Sender<(u64, BrokerState)>,
) {
    let place = place_of(&cfg);
    let id = format!("homesm-described-{}", homesm_base::ids::random(8));
    let (client, mut events) = client::start(
        options(&cfg, socket.as_deref(), id, Duration::from_secs(5)),
        limits::BROKER_QUEUE,
    );
    let mut devices: HashMap<String, Registration> = HashMap::new();
    let mut probes: Vec<Probe> = Vec::new();
    let mut connected = false;
    let mut copies: Option<Copies> = None;
    // Topics waiting for room in the client's queue.
    let mut to_subscribe: VecDeque<String> = VecDeque::new();
    let tell = |devices: &HashMap<String, Registration>, up: bool| {
        for r in devices.values() {
            let _ = r.inbox.try_send(DeviceMsg::Broker(up));
        }
    };
    // Subscriptions the client's queue had no room for are sent again, also
    // while nothing else happens.
    let mut retry = tokio::time::interval(Duration::from_secs(1));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = retry.tick(), if connected && !to_subscribe.is_empty() => {}
            ev = events.recv() => match ev {
                Some(Event::Connected) => {
                    tracing::info!("connected to {place}");
                    connected = true;
                    let mut all: Vec<String> = devices
                        .values()
                        .flat_map(|r| r.topics.iter().cloned())
                        .chain(probes.iter().flat_map(|p| p.topics.iter().cloned()))
                        .collect();
                    all.sort();
                    all.dedup();
                    to_subscribe = all.into();
                    tell(&devices, true);
                    let _ = state.try_send((generation, Ok(())));
                }
                Some(Event::Message(p)) => {
                    if p.payload.len() > limits::MQTT_PAYLOAD {
                        tracing::debug!("{}: a message larger than 64 KiB is ignored", p.topic);
                        continue;
                    }
                    let now = Instant::now();
                    if Copies::take(&mut copies, &p, now) {
                        tracing::trace!("{}: a copy of the message before is dropped", p.topic);
                        continue;
                    }
                    let all = devices
                        .values()
                        .flat_map(|r| r.topics.iter())
                        .chain(probes.iter().flat_map(|p| p.topics.iter()));
                    let matched = subscriptions_matched(all, &p.topic);
                    let payload = Bytes::from(p.payload);
                    if matched > 1 {
                        copies = Some(Copies {
                            topic: p.topic.clone(),
                            payload: payload.clone(),
                            retain: p.retain,
                            left: matched - 1,
                            until: now + limits::MQTT_COPIES,
                        });
                    }
                    for r in devices.values_mut() {
                        if !r.topics.iter().any(|f| topic::matches(f, &p.topic)) {
                            continue;
                        }
                        if let Some(l) = &mut r.limit
                            && !l.bucket.take(now)
                        {
                            l.drop_one();
                            continue;
                        }
                        let msg = DeviceMsg::Mqtt {
                            topic: p.topic.clone(),
                            payload: payload.clone(),
                            retained: p.retain,
                        };
                        if r.inbox.try_send(msg).is_err() {
                            match &mut r.limit {
                                Some(l) => l.drop_one(),
                                None => tracing::debug!("{}: a device is behind; a message is dropped", p.topic),
                            }
                        }
                    }
                    for probe in probes.iter_mut() {
                        if !probe.topics.iter().any(|f| topic::matches(f, &p.topic)) {
                            continue;
                        }
                        if let Some(reply) = probe.reply.take() {
                            let _ = reply.send(Ok(p.topic.clone()));
                        }
                        if let Some(m) = &probe.messages {
                            let _ = m.try_send((p.topic.clone(), payload.clone()));
                        }
                    }
                }
                Some(Event::Lost(e)) => {
                    let why = e.plain(&place);
                    if connected {
                        tracing::warn!("{why}");
                        tell(&devices, false);
                    }
                    connected = false;
                    to_subscribe.clear();
                    copies = None;
                    let _ = state.try_send((generation, Err(why)));
                }
                None => break,
            },
            req = rx.recv() => match req {
                None => break,
                Some(BrokerReq::Register { device, topics, inbox, dropped }) => {
                    let _ = inbox.try_send(DeviceMsg::Broker(connected));
                    if connected {
                        to_subscribe.extend(topics.iter().cloned());
                    }
                    let limit = dropped.map(|tell| Limit {
                        bucket: topic::Bucket::new(Instant::now()),
                        dropped: 0,
                        tell,
                    });
                    devices.insert(device, Registration { topics, inbox, limit });
                }
                Some(BrokerReq::Unregister { device }) => {
                    if let Some(r) = devices.remove(&device) {
                        unsubscribe_unused(&client, connected, r.topics, &devices, &probes);
                    }
                }
                Some(BrokerReq::Publish { topic, payload, retain, reply }) => {
                    let r = if !connected {
                        Err(format!("{place} is not connected"))
                    } else {
                        client
                            .try_publish(topic, payload, retain)
                            .map_err(|_| "the MQTT connection is busy".to_string())
                    };
                    let _ = reply.send(r);
                }
                Some(BrokerReq::Probe { id, topics, reply }) => {
                    if !connected {
                        let _ = reply.send(Err(format!("{place} is not connected")));
                    } else if probes.len() >= limits::FLOWS {
                        let _ = reply.send(Err("too many devices are being tried at once".into()));
                    } else {
                        to_subscribe.extend(topics.iter().cloned());
                        probes.push(Probe { id, topics, reply: Some(reply), messages: None });
                    }
                }
                Some(BrokerReq::Listen { id, topics, messages, reply }) => {
                    if !connected {
                        let _ = reply.send(Err(format!("{place} is not connected")));
                    } else if probes.len() >= limits::FLOWS {
                        let _ = reply.send(Err("too many devices are being tried at once".into()));
                    } else {
                        to_subscribe.extend(topics.iter().cloned());
                        probes.push(Probe { id, topics, reply: None, messages: Some(messages) });
                        let _ = reply.send(Ok(()));
                    }
                }
                Some(BrokerReq::ProbeEnd { id }) => {
                    if let Some(k) = probes.iter().position(|p| p.id == id) {
                        let p = probes.remove(k);
                        unsubscribe_unused(&client, connected, p.topics, &devices, &probes);
                    }
                }
            },
        }
        // Subscriptions go out as the client's queue has room; the event
        // loop empties it while it runs.
        while connected && !to_subscribe.is_empty() {
            let n = to_subscribe.len().min(16);
            let batch: Vec<String> = to_subscribe.iter().take(n).cloned().collect();
            if client.try_subscribe_many(batch).is_err() {
                break;
            }
            to_subscribe.drain(..n);
        }
    }
    let _ = client.try_disconnect();
}

fn unsubscribe_unused(
    client: &client::Client,
    connected: bool,
    topics: Vec<String>,
    devices: &HashMap<String, Registration>,
    probes: &[Probe],
) {
    if !connected {
        return;
    }
    let used: HashSet<&String> = devices
        .values()
        .flat_map(|r| r.topics.iter())
        .chain(probes.iter().flat_map(|p| p.topics.iter()))
        .collect();
    for t in topics {
        if !used.contains(&t) {
            let _ = client.try_unsubscribe(t);
        }
    }
}

// ---------------------------------------------------------------- driver

/// The topics a device listens on: its values, its availability, its
/// events; each full, with its placeholders filled.
pub fn topics(inst: &Instance) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let m = &inst.model;
    if let Some(a) = m
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.mqtt.as_ref())
        .and_then(|c| c.availability.as_ref())
    {
        out.push(inst.topic(&a.topic)?);
    }
    for b in &m.values {
        if let Source::Mqtt { topic, .. } = &b.source {
            out.push(inst.topic(topic)?);
        }
    }
    for e in &m.events {
        out.push(inst.topic(&e.topic)?);
    }
    for t in &out {
        if t.is_empty() || t.contains(['+', '#', '\0']) || t.len() > 256 {
            return Err(format!("{t} is not a topic a device can be heard on"));
        }
    }
    out.sort();
    out.dedup();
    if out.len() > limits::MQTT_TOPICS_PER_DEVICE {
        return Err("the device listens on more than 32 topics".into());
    }
    Ok(out)
}

pub struct MqttDriver {
    broker: Option<BrokerHandle>,
    inbox: mpsc::Sender<DeviceMsg>,
    topics: Vec<String>,
    /// The full topic of each value binding, by index.
    reads: Vec<(String, usize)>,
    availability: Option<(String, Transform, Option<String>)>,
    /// The full topic of each event binding, by index.
    events: Vec<(String, usize)>,
}

impl MqttDriver {
    pub fn new(
        inst: &Instance,
        broker: Option<BrokerHandle>,
        inbox: mpsc::Sender<DeviceMsg>,
    ) -> Result<MqttDriver, String> {
        let m = &inst.model;
        let mut reads = Vec::new();
        for (i, b) in m.values.iter().enumerate() {
            if let Source::Mqtt { topic, .. } = &b.source {
                reads.push((inst.topic(topic)?, i));
            }
        }
        let availability = match m
            .desc
            .connection
            .as_ref()
            .and_then(|c| c.mqtt.as_ref())
            .and_then(|c| c.availability.as_ref())
        {
            Some(a) => Some((
                inst.topic(&a.topic)?,
                Transform {
                    scale: a.scale,
                    offset: a.offset,
                    map: a.map.clone().unwrap_or_default(),
                    bit: a.bit,
                    mireds: false,
                },
                a.pointer.clone(),
            )),
            None => None,
        };
        let mut events = Vec::new();
        for (i, e) in m.events.iter().enumerate() {
            events.push((inst.topic(&e.topic)?, i));
        }
        Ok(MqttDriver {
            broker,
            inbox,
            topics: topics(inst)?,
            reads,
            availability,
            events,
        })
    }

    pub fn start(&mut self, ctx: &mut Ctx) {
        match &self.broker {
            Some(b) => b.register(ctx.id(), self.topics.clone(), self.inbox.clone()),
            None => ctx.set_online(false),
        }
    }

    pub fn on_broker(&mut self, ctx: &mut Ctx, up: bool) {
        if !up {
            ctx.set_online(false);
        } else if self.availability.is_none() {
            ctx.set_online(true);
        }
        // With an availability topic, its (retained) message decides.
    }

    pub fn on_message(&mut self, ctx: &mut Ctx, topic: &str, payload: &Bytes) {
        let body = convert::parse_payload(payload);
        if let Some((t, transform, pointer)) = &self.availability
            && t == topic
        {
            let state = convert::pointer(&body, pointer.as_deref())
                .and_then(|raw| transform.map.iter().find(|e| same_scalar(&e.device, raw)))
                .and_then(|e| e.value.as_bool());
            match state {
                Some(online) => ctx.set_online(online),
                None => tracing::debug!("{}: {topic}: unknown availability {body}", ctx.id()),
            }
        }
        let model = ctx.inst.model.clone();
        let mut heard = false;
        for (t, idx) in &self.reads {
            if t != topic {
                continue;
            }
            let pointer = match &model.values[*idx].source {
                Source::Mqtt { pointer, .. } => pointer.as_deref(),
                _ => None,
            };
            if let Some(raw) = convert::pointer(&body, pointer) {
                heard |= ctx.read(*idx, raw);
            }
        }
        if heard && self.availability.is_none() {
            ctx.set_online(true);
        }
        for (t, idx) in &self.events {
            if t != topic {
                continue;
            }
            let e = &model.events[*idx];
            let Some(raw) = convert::pointer(&body, e.pointer.as_deref()) else {
                continue;
            };
            if e.equals.as_ref().is_none_or(|want| same_scalar(want, raw)) {
                ctx.notifier
                    .event(ctx.id(), &e.part, &e.capability, &e.event, None);
            }
        }
    }

    pub async fn send(
        &mut self,
        ctx: &mut Ctx,
        cmd: &CommandBinding,
        args: &BTreeMap<String, Data>,
    ) -> Result<Ack, String> {
        let Sink::Mqtt(w) = &cmd.sink else {
            return Err("not an MQTT command".into());
        };
        let broker = self.broker.as_ref().ok_or("no MQTT broker is set")?;
        let topic = ctx.inst.topic(&w.topic)?;
        let payload = convert::render(&w.payload, args, &cmd.def.args)?.unwrap_or(Value::Null);
        broker
            .publish(
                topic.clone(),
                convert::payload_bytes(&payload),
                w.retain.unwrap_or(false),
            )
            .await?;
        Ok(Ack::Published(format!(
            "published to {topic}; the device does not confirm it"
        )))
    }
}

fn same_scalar(a: &Value, b: &Value) -> bool {
    a == b
        || match (a, b) {
            (Value::String(s), Value::Number(n)) | (Value::Number(n), Value::String(s)) => {
                s.trim().parse::<f64>().ok() == n.as_f64()
            }
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publish(topic: &str, payload: &'static str, retain: bool) -> client::Message {
        client::Message {
            topic: topic.into(),
            payload: payload.as_bytes().to_vec(),
            retain,
        }
    }

    #[test]
    fn subscriptions_a_message_matches() {
        let filters: Vec<String> = ["home/#", "home/door", "home/door", "garden/+"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(subscriptions_matched(filters.iter(), "home/door"), 2);
        assert_eq!(subscriptions_matched(filters.iter(), "home/window"), 1);
        assert_eq!(subscriptions_matched(filters.iter(), "garden/pond"), 1);
        assert_eq!(subscriptions_matched(filters.iter(), "attic"), 0);
    }

    #[test]
    fn copies_of_a_message_are_dropped() {
        let t0 = Instant::now();
        let copies_of = |payload: &'static str, left: usize| {
            Some(Copies {
                topic: "home/door".into(),
                payload: Bytes::from_static(payload.as_bytes()),
                retain: false,
                left,
                until: t0 + limits::MQTT_COPIES,
            })
        };
        let open = publish("home/door", "open", false);
        // As many copies as the other subscriptions it matched, no more.
        let mut copies = copies_of("open", 2);
        assert!(Copies::take(&mut copies, &open, t0));
        assert!(Copies::take(&mut copies, &open, t0));
        assert!(!Copies::take(&mut copies, &open, t0));
        assert!(copies.is_none());
        // Another message, another topic, the broker's kept one, too late:
        // not a copy, and none is expected after it.
        for (p, at) in [
            (publish("home/door", "closed", false), t0),
            (publish("home/doors", "open", false), t0),
            (publish("home/door", "open", true), t0),
            (open.clone(), t0 + limits::MQTT_COPIES + Duration::from_millis(1)),
        ] {
            let mut copies = copies_of("open", 1);
            assert!(!Copies::take(&mut copies, &p, at), "{p:?}");
            assert!(copies.is_none());
        }
        assert!(!Copies::take(&mut None, &open, t0));
    }
}
