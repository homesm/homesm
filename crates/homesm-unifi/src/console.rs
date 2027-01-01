//! One console: its session, what its Network application and Protect
//! report, the clients the person follows, and the commands sent to them.
//!
//! At start, and each time it is reached again, the console is read whole:
//! the site's devices (`stat/device`), its clients connected now
//! (`stat/sta`) and known (`rest/user`), and Protect's bootstrap. From then
//! on nothing is asked again: the Network application's event WebSocket
//! pushes clients and devices as they change, Protect's updates WebSocket
//! pushes cameras, lights, sensors and events. Each WebSocket is pinged
//! every [`PING`]; one that has said nothing for [`SILENT`] is closed and
//! the console read again. A console that cannot be reached is tried again
//! after [`RETRY`].

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{format_duration, format_rfc3339, now_ms};
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::Notifier;
use homesm_modkit::local::Method;
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::network::{self, ClientEvent, Known, MAIN};
use crate::protect::{self, Detections, Model, Nvr, RING};
use crate::session::{self, Fault, Session, Ws};
use crate::store::{self, Followed};
use homesm_modkit::pictures::{self, Pictures};

/// Pauses before the console is tried again, then the last one again.
pub const RETRY: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
/// How often each WebSocket is pinged.
pub const PING: Duration = Duration::from_secs(60);
/// A WebSocket that says nothing for this long, a pong included, is closed.
pub const SILENT: Duration = Duration::from_secs(150);
/// Devices of the Network application kept per console, at most.
pub const MAX_NETWORK: usize = 128;
/// Cameras, lights and sensors kept per console, at most.
pub const MAX_PROTECT: usize = 64;
/// Clients listed to follow from, at most.
pub const MAX_LISTED: usize = 100;
/// Smart detections under way kept, at most; one that the console does not
/// end is ended after [`MAX_DETECTION`].
const MAX_SMART: usize = 64;
const MAX_DETECTION: Duration = Duration::from_secs(120);
/// A device's start is the same when it moves by less than this.
const SAME_START_MS: i64 = 30_000;

/// What the module asks of a console's task.
#[derive(Debug)]
pub enum ToConsole {
    Command(Box<CommandParams>),
    /// The clients to follow from.
    Clients(oneshot::Sender<Result<Vec<Known>, String>>),
    /// The clients followed now.
    Followed(Vec<Followed>),
    /// The devices removed in HomeSM now.
    Removed(Vec<String>),
    Stop,
}

/// What a console's task tells the module.
#[derive(Debug)]
pub enum FromConsole {
    /// Its devices as described now: kept, so that they are described the
    /// same while it cannot be reached.
    Known { console: String, devices: Vec<Device> },
    /// What keeps it from working, if anything, and whether it shows
    /// another certificate than the one pinned.
    Health {
        console: String,
        problem: Option<String>,
        untrusted: bool,
    },
}

/// A followed client's presence.
#[derive(Debug, Clone)]
struct Presence {
    name: String,
    connected: bool,
    present: Option<bool>,
    /// When it counts as away, while it is not connected.
    away_at: Option<Instant>,
    allowed: Option<bool>,
}

/// A smart detection under way.
#[derive(Debug)]
struct Smart {
    event: String,
    camera: String,
    kinds: Vec<&'static str>,
    until: Instant,
}

enum Ending {
    Stop,
    Lost(String),
}

/// What a command led to.
enum Outcome {
    Confirmed(String, Option<(&'static str, Data)>),
    Sent(String),
}

pub struct Console {
    conf: store::Console,
    notifier: Notifier,
    up: mpsc::Sender<FromConsole>,
    pictures: Pictures,
    session: Session,
    /// The Network application's devices as the console sent them, by MAC.
    net: BTreeMap<String, Value>,
    /// Protect's cameras, lights and sensors, by Protect's id.
    things: BTreeMap<String, (Model, Value)>,
    nvr: Nvr,
    last_update: Option<String>,
    detections: HashMap<String, Detections>,
    smart: VecDeque<Smart>,
    /// The last ring of each doorbell, by Protect's id.
    rings: HashMap<String, i64>,
    clients: BTreeMap<String, Presence>,
    /// Each device as last announced.
    announced: BTreeMap<String, Device>,
    /// When each device last started, as worked out from its running time.
    since: HashMap<String, i64>,
    /// The console is connected and its events open.
    live: bool,
}

async fn next_ws(ws: &mut Option<Ws>) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    match ws {
        Some(w) => w.next().await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// A device with its availability set aside, to tell a new description
/// from a change of availability alone.
fn same_shape(a: &Device, b: &Device) -> bool {
    let mut a = a.clone();
    a.availability = b.availability;
    a == *b
}

impl Console {
    pub fn new(
        conf: store::Console,
        login: store::Login,
        notifier: Notifier,
        up: mpsc::Sender<FromConsole>,
        pictures: Pictures,
    ) -> Console {
        let target = homesm_modkit::local::Target::secure(
            conf.host.clone(),
            conf.port,
            homesm_modkit::local::Trust::Pin(conf.pin.clone()),
        );
        let session = Session::new(target, conf.os, &conf.site, login);
        let nvr = Nvr {
            host: conf.host.clone(),
            rtsp: 7447,
        };
        Console {
            conf,
            notifier,
            up,
            pictures,
            session,
            net: BTreeMap::new(),
            things: BTreeMap::new(),
            nvr,
            last_update: None,
            detections: HashMap::new(),
            smart: VecDeque::new(),
            rings: HashMap::new(),
            clients: BTreeMap::new(),
            announced: BTreeMap::new(),
            since: HashMap::new(),
            live: false,
        }
    }

    /// Serves the console until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToConsole>) {
        // What was known is described at once, its availability not known
        // until the console answers.
        for mut d in std::mem::take(&mut self.conf.known) {
            if self.conf.removed.contains(&d.device) {
                continue;
            }
            d.availability = Availability::Unknown;
            self.notifier.device(d.clone());
            self.announced.insert(d.device.clone(), d);
        }
        self.follow(self.conf.followed.clone());
        let mut tries = 0usize;
        loop {
            let ending = match self.connect().await {
                Ok(()) => {
                    tries = 0;
                    self.health(None, false);
                    self.serve(&mut rx).await
                }
                Err(f) => {
                    let untrusted = f == Fault::Untrusted;
                    self.health(Some(format!("{}: {f}", self.title())), untrusted);
                    Ending::Lost(f.to_string())
                }
            };
            match ending {
                Ending::Stop => return,
                Ending::Lost(why) => {
                    tracing::info!("{}: {why}", self.conf.host);
                    self.all_offline();
                }
            }
            let wait = RETRY[tries.min(RETRY.len() - 1)];
            tries += 1;
            if !self.wait(wait, &mut rx).await {
                return;
            }
        }
    }

    fn title(&self) -> String {
        if self.conf.name.is_empty() {
            format!("the UniFi console at {}", self.conf.host)
        } else {
            self.conf.name.clone()
        }
    }

    fn health(&self, problem: Option<String>, untrusted: bool) {
        let _ = self.up.try_send(FromConsole::Health {
            console: self.conf.id.clone(),
            problem,
            untrusted,
        });
    }

    /// Waits before the next attempt, answering what the module asks.
    /// Returns false when stopped.
    async fn wait(&mut self, wait: Duration, rx: &mut mpsc::Receiver<ToConsole>) -> bool {
        let until = Instant::now() + wait;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => return true,
                m = rx.recv() => match m {
                    None | Some(ToConsole::Stop) => return false,
                    Some(ToConsole::Command(p)) => self.notifier.operation(
                        Operation::new(&p.op, OpState::Failed).error("the UniFi console cannot be reached"),
                    ),
                    Some(ToConsole::Clients(reply)) => {
                        let _ = reply.send(Err(format!("{} cannot be reached now.", self.title())));
                    }
                    Some(ToConsole::Followed(f)) => self.follow(f),
                    Some(ToConsole::Removed(r)) => self.removed(r),
                },
            }
        }
    }

    fn all_offline(&mut self) {
        for (id, d) in self.announced.iter_mut() {
            if d.availability != Availability::Offline {
                d.availability = Availability::Offline;
                self.notifier.availability(id, Availability::Offline);
            }
        }
    }

    /// Signs in and reads the console whole.
    async fn connect(&mut self) -> Result<(), Fault> {
        self.session.sign_in().await?;
        let devices = self.session.network(Method::GET, "stat/device", None).await?;
        let sta = self.session.network(Method::GET, "stat/sta", None).await?;
        let users = self.session.network(Method::GET, "rest/user", None).await?;
        self.net.clear();
        for d in devices.as_array().into_iter().flatten() {
            if self.net.len() >= MAX_NETWORK {
                break;
            }
            if d["adopted"].as_bool() == Some(false) {
                continue;
            }
            if let Some(mac) = d["mac"].as_str().and_then(network::mac) {
                self.net.insert(mac, d.clone());
            }
        }
        let gone: Vec<String> = self
            .announced
            .keys()
            .filter(|id| !id.starts_with("unifi_client_"))
            .cloned()
            .collect();
        self.things.clear();
        if self.conf.protect {
            let b = self.session.protect(Method::GET, "bootstrap", None).await?;
            self.load_bootstrap(&b);
        }
        // What the console no longer has leaves.
        for id in gone {
            let still = self.net.keys().any(|m| network::device_id(m) == id)
                || self
                    .things
                    .values()
                    .any(|(_, raw)| protect::device_id(raw).as_deref() == Some(id.as_str()));
            if !still {
                self.announced.remove(&id);
                self.notifier.removed(&id);
            }
        }
        let macs: Vec<String> = self.net.keys().cloned().collect();
        for mac in macs {
            self.publish_network(&mac, None);
        }
        let ids: Vec<String> = self.things.keys().cloned().collect();
        for id in ids {
            self.publish_thing(&id);
        }
        // The followed clients are reported again whole.
        let followed: Vec<(String, String)> = self
            .clients
            .iter()
            .map(|(m, p)| (m.clone(), p.name.clone()))
            .collect();
        for (mac, name) in followed {
            if let Some(p) = self.clients.get_mut(&mac) {
                p.present = None;
                p.allowed = None;
                p.away_at = None;
            }
            self.client_online(&mac, &name, Availability::Online);
        }
        self.read_clients(&sta, &users);
        self.keep_known();
        Ok(())
    }

    fn load_bootstrap(&mut self, b: &Value) {
        self.nvr = Nvr::from(&b["nvr"], &self.conf.host);
        self.last_update = b["lastUpdateId"].as_str().map(str::to_owned);
        for model in [Model::Camera, Model::Light, Model::Sensor] {
            for raw in b[model.list()].as_array().into_iter().flatten() {
                if self.things.len() >= MAX_PROTECT {
                    break;
                }
                if raw["isAdopted"].as_bool() == Some(false) {
                    continue;
                }
                let Some(id) = raw["id"].as_str() else { continue };
                if let Some(r) = raw["lastRing"].as_i64() {
                    self.rings.insert(id.to_owned(), r);
                }
                self.things.insert(id.to_owned(), (model, raw.clone()));
            }
        }
    }

    /// Tells the module the devices as described now.
    fn keep_known(&self) {
        let devices: Vec<Device> = self
            .announced
            .values()
            .filter(|d| !d.device.starts_with("unifi_client_"))
            .cloned()
            .collect();
        let _ = self.up.try_send(FromConsole::Known {
            console: self.conf.id.clone(),
            devices,
        });
    }

    /// Announces a device, or its availability alone when only that
    /// changed. Returns whether its description changed.
    fn announce(&mut self, d: Device) -> bool {
        if self.conf.removed.contains(&d.device) {
            return false;
        }
        match self.announced.get(&d.device) {
            Some(old) if *old == d => false,
            Some(old) if same_shape(old, &d) => {
                self.notifier.availability(&d.device, d.availability);
                self.announced.insert(d.device.clone(), d);
                false
            }
            _ => {
                self.notifier.device(d.clone());
                self.announced.insert(d.device.clone(), d);
                true
            }
        }
    }

    fn send_readings(
        &self,
        id: &str,
        list: Vec<(String, &'static str, &'static str, Data)>,
        cause: Option<&Cause>,
    ) {
        if self.conf.removed.iter().any(|r| r == id) {
            return;
        }
        let at = now_ms();
        for (part, cap, value, data) in list {
            let quality = if data.is_null() {
                Quality::Unavailable
            } else {
                Quality::Fresh
            };
            self.notifier.reading(
                Reading::new(id, part, cap, value, data)
                    .at(at)
                    .quality(quality)
                    .cause(cause.cloned()),
            );
        }
    }

    fn publish_network(&mut self, mac: &str, cause: Option<&Cause>) {
        let Some(raw) = self.net.get(mac) else { return };
        let Some(d) = network::describe(raw) else { return };
        let id = d.device.clone();
        let mut list = network::readings(raw);
        if let Some(up) = network::uptime_s(raw) {
            let candidate = now_ms() - (up * 1000.0) as i64;
            let since = match self.since.get(&id) {
                Some(s) if (candidate - s).abs() < SAME_START_MS => *s,
                _ => candidate / 1000 * 1000,
            };
            self.since.insert(id.clone(), since);
            list.push((
                MAIN.to_owned(),
                "uptime",
                "since",
                Data::Text(format_rfc3339(since)),
            ));
        }
        let online = d.availability == Availability::Online;
        if self.announce(d) {
            self.keep_known();
        }
        if online {
            self.send_readings(&id, list, cause);
        }
    }

    fn publish_thing(&mut self, pid: &str) {
        let Some((model, raw)) = self.things.get(pid) else {
            return;
        };
        let model = *model;
        let Some(d) = protect::describe(model, raw, &self.nvr) else {
            return;
        };
        let det = self.detections.get(pid).copied().unwrap_or_default();
        let list = protect::readings(model, raw, &self.nvr, &det);
        let id = d.device.clone();
        let online = d.availability == Availability::Online;
        if self.announce(d) {
            self.keep_known();
        }
        if online {
            self.send_readings(&id, list, None);
        }
    }

    // ------------------------------------------------------------ clients

    fn away_after(&self) -> Duration {
        Duration::from_secs(self.conf.away_after_s)
    }

    /// Takes the clients followed now: new ones are described, the others
    /// forgotten (the module removes their devices).
    fn follow(&mut self, followed: Vec<Followed>) {
        self.clients
            .retain(|mac, _| followed.iter().any(|f| &f.mac == mac));
        for f in &followed {
            if self.clients.contains_key(&f.mac) {
                continue;
            }
            self.clients.insert(
                f.mac.clone(),
                Presence {
                    name: f.name.clone(),
                    connected: false,
                    present: None,
                    away_at: None,
                    allowed: None,
                },
            );
            let availability = if self.live {
                Availability::Online
            } else if self.announced.is_empty() {
                Availability::Unknown
            } else {
                Availability::Offline
            };
            self.client_online(&f.mac, &f.name, availability);
        }
        self.conf.followed = followed;
    }

    /// Describes a followed client with its hold.
    fn client_online(&mut self, mac: &str, name: &str, availability: Availability) {
        self.announce(network::describe_client(mac, name, availability));
        self.notifier.value(
            &network::client_id(mac),
            MAIN,
            "presence",
            "away_after",
            Data::Text(format_duration(
                i64::try_from(self.away_after().as_millis()).unwrap_or(i64::MAX),
            )),
        );
    }

    fn removed(&mut self, removed: Vec<String>) {
        for id in &removed {
            self.announced.remove(id);
        }
        self.conf.removed = removed;
        self.keep_known();
    }

    /// The followed clients from a full read: connected now, or away once
    /// they were last seen longer ago than `away_after`.
    fn read_clients(&mut self, sta: &Value, users: &Value) {
        let known = network::known_clients(sta, users, usize::MAX);
        let macs: Vec<String> = self.clients.keys().cloned().collect();
        for mac in macs {
            let k = known.iter().find(|k| k.mac == mac);
            match k {
                Some(k) if k.connected => self.seen(&mac, Some(!k.blocked)),
                // Not seen since an unknown time: away.
                Some(k) => {
                    let ago = k.last_seen_ms.map_or(u64::MAX, |s| (now_ms() - s).max(0) as u64);
                    self.left(&mac, Some(ago), Some(!k.blocked));
                }
                None => self.left(&mac, Some(u64::MAX), None),
            }
        }
    }

    fn present(&mut self, mac: &str, present: bool) {
        let Some(p) = self.clients.get_mut(mac) else {
            return;
        };
        if p.present != Some(present) {
            p.present = Some(present);
            self.notifier.value(
                &network::client_id(mac),
                MAIN,
                "presence",
                "present",
                Data::Bool(present),
            );
        }
    }

    fn allowed(&mut self, mac: &str, allowed: Option<bool>, cause: Option<&Cause>) {
        let Some(a) = allowed else { return };
        let Some(p) = self.clients.get_mut(mac) else {
            return;
        };
        if p.allowed != Some(a) {
            p.allowed = Some(a);
            self.notifier.reading(
                Reading::new(
                    network::client_id(mac),
                    MAIN,
                    "network_access",
                    "allowed",
                    Data::Bool(a),
                )
                .cause(cause.cloned()),
            );
        }
    }

    /// A followed client is connected.
    fn seen(&mut self, mac: &str, allowed: Option<bool>) {
        if let Some(p) = self.clients.get_mut(mac) {
            p.connected = true;
            p.away_at = None;
        } else {
            return;
        }
        self.present(mac, true);
        self.allowed(mac, allowed, None);
    }

    /// A followed client is no longer connected: away once `away_after`
    /// has passed since it was last seen (`ago` milliseconds ago; now when
    /// not known), unless it is seen again first.
    fn left(&mut self, mac: &str, ago: Option<u64>, allowed: Option<bool>) {
        let hold = self.away_after();
        let Some(p) = self.clients.get_mut(mac) else {
            return;
        };
        p.connected = false;
        let ago = Duration::from_millis(ago.unwrap_or(0));
        if ago >= hold {
            p.away_at = None;
            self.present(mac, false);
        } else {
            // Present until the hold has passed since it was last seen; a
            // timer already running keeps its time.
            if p.away_at.is_none() {
                p.away_at = Some(Instant::now() + (hold - ago));
            }
            if p.present.is_none() {
                self.present(mac, true);
            }
        }
        self.allowed(mac, allowed, None);
    }

    // ------------------------------------------------------------ pushes

    fn on_network(&mut self, msg: Message) {
        let Message::Text(t) = msg else { return };
        let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
            return;
        };
        let data = v["data"].as_array().cloned().unwrap_or_default();
        match v["meta"]["message"].as_str().unwrap_or_default() {
            "sta:sync" => {
                for c in &data {
                    if let Some(mac) = c["mac"].as_str().and_then(network::mac) {
                        let blocked = c["blocked"].as_bool().map(|b| !b);
                        self.seen(&mac, blocked);
                    }
                }
            }
            "user:sync" => {
                for c in &data {
                    if let Some(mac) = c["mac"].as_str().and_then(network::mac) {
                        let allowed = c["blocked"].as_bool().map(|b| !b);
                        self.allowed(&mac, allowed, None);
                    }
                }
            }
            "device:sync" => {
                for d in &data {
                    let Some(mac) = d["mac"].as_str().and_then(network::mac) else {
                        continue;
                    };
                    let room = self.net.len() < MAX_NETWORK;
                    match self.net.get_mut(&mac) {
                        Some(kept) => network::merge(kept, d),
                        None if room && d["adopted"].as_bool() != Some(false) => {
                            self.net.insert(mac.clone(), d.clone());
                        }
                        None => continue,
                    }
                    self.publish_network(&mac, None);
                }
            }
            "events" => {
                for e in &data {
                    match network::client_event(e) {
                        Some((mac, ClientEvent::Connected)) => self.seen(&mac, None),
                        Some((mac, ClientEvent::Disconnected)) => self.left(&mac, Some(0), None),
                        Some((mac, ClientEvent::Blocked)) => self.allowed(&mac, Some(false), None),
                        Some((mac, ClientEvent::Unblocked)) => self.allowed(&mac, Some(true), None),
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn on_protect(&mut self, msg: Message) {
        let Message::Binary(b) = msg else { return };
        let Some((action, data)) = protect::decode(&b) else {
            tracing::debug!("{}: a Protect packet that cannot be read", self.conf.host);
            return;
        };
        if let Some(u) = action["newUpdateId"].as_str() {
            self.last_update = Some(u.chars().take(64).collect());
        }
        let id = action["id"].as_str().unwrap_or_default().to_owned();
        let act = action["action"].as_str().unwrap_or_default();
        let key = action["modelKey"].as_str().unwrap_or_default();
        if key == "event" {
            self.on_event(act, &id, &data);
            return;
        }
        let Some(model) = Model::from_key(key) else { return };
        match act {
            "update" => {
                let Some((_, raw)) = self.things.get_mut(&id) else {
                    return;
                };
                network::merge(raw, &data);
                let ring = data["lastRing"].as_i64();
                self.publish_thing(&id);
                if let Some(r) = ring {
                    self.ring(&id, r);
                }
            }
            "add" => {
                if self.things.len() < MAX_PROTECT && !self.things.contains_key(&id) {
                    if let Some(r) = data["lastRing"].as_i64() {
                        self.rings.insert(id.clone(), r);
                    }
                    self.things.insert(id.clone(), (model, data));
                    self.publish_thing(&id);
                }
            }
            "remove" => {
                if let Some((_, raw)) = self.things.remove(&id)
                    && let Some(dev) = protect::device_id(&raw)
                {
                    self.announced.remove(&dev);
                    self.notifier.removed(&dev);
                    self.keep_known();
                }
            }
            _ => {}
        }
    }

    fn camera_device(&self, pid: &str) -> Option<String> {
        self.things.get(pid).and_then(|(_, raw)| protect::device_id(raw))
    }

    /// A doorbell rang at `at` (ms): once per ring, however the console
    /// tells it (its `lastRing`, a `ring` event).
    fn ring(&mut self, pid: &str, at: i64) {
        let last = self.rings.get(pid).copied().unwrap_or(0);
        if at <= last {
            return;
        }
        self.rings.insert(pid.to_owned(), at);
        if let Some(dev) = self.camera_device(pid)
            && !self.conf.removed.contains(&dev)
        {
            self.notifier.event(&dev, RING, "button", "pressed", None);
        }
    }

    fn set_detection(&mut self, pid: &str, kinds: &[&'static str], on: bool) {
        let det = self.detections.entry(pid.to_owned()).or_default();
        for k in kinds {
            det.set(k, on);
        }
        self.publish_thing(pid);
    }

    fn on_event(&mut self, act: &str, id: &str, data: &Value) {
        match act {
            "add" => {
                let camera = data["camera"].as_str().unwrap_or_default().to_owned();
                match data["type"].as_str().unwrap_or_default() {
                    "ring" => {
                        if let Some(at) = data["start"].as_i64() {
                            self.ring(&camera, at);
                        }
                    }
                    t if t.starts_with("smartDetect") => {
                        let kinds = kinds_of(data);
                        if kinds.is_empty() || !self.things.contains_key(&camera) {
                            return;
                        }
                        self.set_detection(&camera, &kinds, true);
                        if data["end"].is_null() {
                            while self.smart.len() >= MAX_SMART {
                                if let Some(old) = self.smart.pop_front() {
                                    self.end_smart(old);
                                }
                            }
                            self.smart.push_back(Smart {
                                event: id.to_owned(),
                                camera,
                                kinds,
                                until: Instant::now() + MAX_DETECTION,
                            });
                        } else {
                            // Over as soon as it was reported.
                            self.set_detection(&camera, &kinds, false);
                        }
                    }
                    _ => {}
                }
            }
            "update" => {
                let Some(i) = self.smart.iter().position(|s| s.event == id) else {
                    return;
                };
                let more: Vec<&'static str> = kinds_of(data)
                    .into_iter()
                    .filter(|k| !self.smart[i].kinds.contains(k))
                    .collect();
                if !more.is_empty() {
                    let camera = self.smart[i].camera.clone();
                    self.smart[i].kinds.extend(more.iter().copied());
                    self.set_detection(&camera, &more, true);
                }
                if !data["end"].is_null()
                    && let Some(s) = self.smart.remove(i)
                {
                    self.end_smart(s);
                }
            }
            _ => {}
        }
    }

    /// A smart detection ended: what no other detection under way on the
    /// same camera still sees is false.
    fn end_smart(&mut self, s: Smart) {
        let still: Vec<&'static str> = self
            .smart
            .iter()
            .filter(|o| o.camera == s.camera)
            .flat_map(|o| o.kinds.iter().copied())
            .collect();
        let off: Vec<&'static str> = s.kinds.into_iter().filter(|k| !still.contains(k)).collect();
        if !off.is_empty() {
            self.set_detection(&s.camera, &off, false);
        }
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Option<Instant> {
        let away = self.clients.values().filter_map(|p| p.away_at).min();
        let smart = self.smart.iter().map(|s| s.until).min();
        match (away, smart) {
            (Some(a), Some(s)) => Some(a.min(s)),
            (a, s) => a.or(s),
        }
    }

    fn timers(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .clients
            .iter()
            .filter(|(_, p)| p.away_at.is_some_and(|t| t <= now))
            .map(|(m, _)| m.clone())
            .collect();
        for mac in due {
            if let Some(p) = self.clients.get_mut(&mac) {
                p.away_at = None;
            }
            self.present(&mac, false);
        }
        while let Some(i) = self.smart.iter().position(|s| s.until <= now) {
            if let Some(s) = self.smart.remove(i) {
                self.end_smart(s);
            }
        }
    }

    // ------------------------------------------------------------ serving

    async fn serve(&mut self, rx: &mut mpsc::Receiver<ToConsole>) -> Ending {
        let os = self.session.os();
        let site = self.session.site().to_owned();
        let net = match self.session.websocket(&session::events_path(os, &site)).await {
            Ok(w) => Some(w),
            Err(e) => return Ending::Lost(format!("its events: {e}")),
        };
        let mut updates = None;
        if self.conf.protect {
            let path = format!(
                "/proxy/protect/ws/updates?lastUpdateId={}",
                homesm_modkit::https::encode_component(self.last_update.as_deref().unwrap_or_default())
            );
            match self.session.websocket(&path).await {
                Ok(w) => updates = Some(w),
                Err(e) => return Ending::Lost(format!("Protect's updates: {e}")),
            }
        }
        tracing::info!("{}: connected", self.conf.host);
        self.live = true;
        let ending = self.listen(rx, net, updates).await;
        self.live = false;
        ending
    }

    async fn listen(
        &mut self,
        rx: &mut mpsc::Receiver<ToConsole>,
        mut net: Option<Ws>,
        mut updates: Option<Ws>,
    ) -> Ending {
        let mut heard = [Instant::now(), Instant::now()];
        let mut ping = tokio::time::interval_at(Instant::now() + PING, PING);
        loop {
            tokio::select! {
                m = next_ws(&mut net) => match m {
                    Some(Ok(msg)) => {
                        heard[0] = Instant::now();
                        if matches!(msg, Message::Close(_)) {
                            return Ending::Lost("the console closed its events".into());
                        }
                        self.on_network(msg);
                    }
                    Some(Err(e)) => return Ending::Lost(format!("its events: {e}")),
                    None => return Ending::Lost("the console closed its events".into()),
                },
                m = next_ws(&mut updates) => match m {
                    Some(Ok(msg)) => {
                        heard[1] = Instant::now();
                        if matches!(msg, Message::Close(_)) {
                            return Ending::Lost("the console closed Protect's updates".into());
                        }
                        self.on_protect(msg);
                    }
                    Some(Err(e)) => return Ending::Lost(format!("Protect's updates: {e}")),
                    None => return Ending::Lost("the console closed Protect's updates".into()),
                },
                r = rx.recv() => match r {
                    None | Some(ToConsole::Stop) => return Ending::Stop,
                    Some(ToConsole::Command(p)) => self.command(*p).await,
                    Some(ToConsole::Clients(reply)) => {
                        let _ = reply.send(self.list_clients().await);
                    }
                    Some(ToConsole::Followed(f)) => {
                        self.follow(f);
                        self.refresh_clients().await;
                    }
                    Some(ToConsole::Removed(r)) => self.removed(r),
                },
                _ = sleep_opt(self.next_timer()) => self.timers(),
                _ = ping.tick() => {
                    let now = Instant::now();
                    if now - heard[0] > SILENT || (updates.is_some() && now - heard[1] > SILENT) {
                        return Ending::Lost("the console's events went quiet".into());
                    }
                    for w in [net.as_mut(), updates.as_mut()].into_iter().flatten() {
                        if w.send(Message::Ping(Vec::new().into())).await.is_err() {
                            return Ending::Lost("its events broke off".into());
                        }
                    }
                }
            }
        }
    }

    async fn list_clients(&mut self) -> Result<Vec<Known>, String> {
        let sta = self
            .session
            .network(Method::GET, "stat/sta", None)
            .await
            .map_err(|e| e.to_string())?;
        let users = self
            .session
            .network(Method::GET, "rest/user", None)
            .await
            .map_err(|e| e.to_string())?;
        Ok(network::known_clients(&sta, &users, MAX_LISTED))
    }

    /// Reads the clients again after the followed ones changed.
    async fn refresh_clients(&mut self) {
        let Ok(sta) = self.session.network(Method::GET, "stat/sta", None).await else {
            return;
        };
        let Ok(users) = self.session.network(Method::GET, "rest/user", None).await else {
            return;
        };
        self.read_clients(&sta, &users);
    }

    // ------------------------------------------------------------ commands

    async fn command(&mut self, p: CommandParams) {
        let op = p.op.clone();
        let o = match self.run_command(&p).await {
            Ok(Outcome::Confirmed(evidence, result)) => {
                let o = Operation::new(&op, OpState::Confirmed).evidence(evidence);
                match result {
                    Some((name, value)) => o.result(name, value),
                    None => o,
                }
            }
            Ok(Outcome::Sent(evidence)) => Operation::new(&op, OpState::Sent).evidence(evidence),
            Err(why) => Operation::new(&op, OpState::Failed).error(why),
        };
        self.notifier.operation(o);
    }

    async fn run_command(&mut self, p: &CommandParams) -> Result<Outcome, String> {
        let what = (p.capability.as_str(), p.command.as_str());
        // A followed client.
        if let Some(mac) = self
            .clients
            .keys()
            .find(|m| network::client_id(m) == p.device)
            .cloned()
        {
            let block = match what {
                ("network_access", "block") => true,
                ("network_access", "allow") => false,
                _ => return Err("a client takes no such command".into()),
            };
            let cmd = if block { "block-sta" } else { "unblock-sta" };
            self.session
                .network(Method::POST, "cmd/stamgr", Some(&json!({"cmd": cmd, "mac": mac})))
                .await
                .map_err(|e| e.to_string())?;
            self.allowed(&mac, Some(!block), Some(&p.cause));
            return Ok(Outcome::Confirmed(
                if block {
                    "The console blocked it from the network.".into()
                } else {
                    "The console allowed it on the network again.".into()
                },
                None,
            ));
        }
        // A device of the Network application.
        if let Some(mac) = self
            .net
            .keys()
            .find(|m| network::device_id(m) == p.device)
            .cloned()
        {
            return self.network_command(&mac, p).await;
        }
        // Something of Protect.
        if let Some(pid) = self
            .things
            .iter()
            .find(|(_, (_, raw))| protect::device_id(raw).as_deref() == Some(p.device.as_str()))
            .map(|(k, _)| k.clone())
        {
            return self.protect_command(&pid, p).await;
        }
        Err("the console no longer has this device".into())
    }

    async fn network_command(&mut self, mac: &str, p: &CommandParams) -> Result<Outcome, String> {
        let what = (p.capability.as_str(), p.command.as_str());
        if p.part == MAIN {
            if what != ("restart", "restart") {
                return Err("the device takes no such command".into());
            }
            self.session
                .network(
                    Method::POST,
                    "cmd/devmgr",
                    Some(&json!({"cmd": "restart", "mac": mac, "reboot_type": "soft"})),
                )
                .await
                .map_err(|e| e.to_string())?;
            return Ok(Outcome::Sent(
                "The console passed the restart on; the device is back when it reports again.".into(),
            ));
        }
        let idx = network::part_port(&p.part).ok_or("the device has no such part")?;
        let raw = self
            .net
            .get(mac)
            .cloned()
            .ok_or("the console no longer has this device")?;
        let port = network::poe_ports(&raw)
            .into_iter()
            .find(|x| x.idx == idx)
            .ok_or("the port gives no power over Ethernet")?;
        match what {
            ("restart", "restart") => {
                self.session
                    .network(
                        Method::POST,
                        "cmd/devmgr",
                        Some(&json!({"cmd": "power-cycle", "mac": mac, "port_idx": idx})),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Outcome::Sent(format!(
                    "The console cut the power of {} for a moment.",
                    port.name
                )))
            }
            ("onoff", cmd) => {
                let on = match cmd {
                    "turn_on" => true,
                    "turn_off" => false,
                    "toggle" => !port.on,
                    _ => return Err("the port takes no such command".into()),
                };
                let mode = if on { "auto" } else { "off" };
                let body = network::overrides(&raw, idx, mode);
                let dev = raw["_id"]
                    .as_str()
                    .or_else(|| raw["device_id"].as_str())
                    .ok_or("the console gave the device no id")?
                    .to_owned();
                if !dev
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err("the console gave the device an id that cannot be sent".into());
                }
                self.session
                    .network(Method::PUT, &format!("rest/device/{dev}"), Some(&body))
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(kept) = self.net.get_mut(mac) {
                    network::set_poe(kept, idx, mode, &body);
                }
                self.publish_network(mac, Some(&p.cause));
                Ok(Outcome::Confirmed(
                    format!(
                        "The console took {} PoE for {}.",
                        if on { "automatic" } else { "no" },
                        port.name
                    ),
                    None,
                ))
            }
            _ => Err("the port takes no such command".into()),
        }
    }

    async fn protect_command(&mut self, pid: &str, p: &CommandParams) -> Result<Outcome, String> {
        let (model, raw) = self
            .things
            .get(pid)
            .cloned()
            .ok_or("the console no longer has this device")?;
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("the console gave the device an id that cannot be sent".into());
        }
        match (model, p.capability.as_str(), p.command.as_str()) {
            (Model::Camera, "camera", "snapshot") => {
                let path = format!("cameras/{pid}/snapshot?ts={}&force=true", now_ms());
                let jpeg = self
                    .session
                    .protect_bytes(&path, pictures::MAX_PICTURE + 1)
                    .await
                    .map_err(|e| e.to_string())?;
                let kib = jpeg.len().div_ceil(1024);
                let address = self.pictures.keep(jpeg).await?;
                Ok(Outcome::Confirmed(
                    format!("The camera took a picture of {kib} KiB; it is kept for 10 minutes."),
                    Some(("picture", Data::Text(address))),
                ))
            }
            (Model::Light, "onoff", cmd) => {
                let on = match cmd {
                    "turn_on" => true,
                    "turn_off" => false,
                    "toggle" => raw["isLightOn"].as_bool() != Some(true),
                    _ => return Err("the light takes no such command".into()),
                };
                self.patch_light(pid, json!({"lightOnSettings": {"isLedForceOn": on}}))
                    .await?;
                Ok(Outcome::Confirmed(
                    format!("The console turned the light {}.", if on { "on" } else { "off" }),
                    None,
                ))
            }
            (Model::Light, "level", "set_level") => {
                let level = p
                    .args
                    .get("level")
                    .and_then(Data::as_f64)
                    .ok_or("a level of 0 to 100 is needed")?;
                if level <= 0.0 {
                    self.patch_light(pid, json!({"lightOnSettings": {"isLedForceOn": false}}))
                        .await?;
                    return Ok(Outcome::Confirmed(
                        "The console turned the light off.".into(),
                        None,
                    ));
                }
                let led = protect::level_to_led(level);
                self.patch_light(
                    pid,
                    json!({"lightOnSettings": {"isLedForceOn": true}, "lightDeviceSettings": {"ledLevel": led}}),
                )
                .await?;
                Ok(Outcome::Confirmed(
                    format!(
                        "The console set the light to level {led} of 6 ({} %).",
                        protect::led_to_level(led as f64)
                    ),
                    None,
                ))
            }
            _ => Err("the device takes no such command".into()),
        }
    }

    /// Changes a light's settings; what the console answers is kept.
    async fn patch_light(&mut self, pid: &str, body: Value) -> Result<(), String> {
        let answer = self
            .session
            .protect(Method::PATCH, &format!("lights/{pid}"), Some(&body))
            .await
            .map_err(|e| e.to_string())?;
        if let Some((_, raw)) = self.things.get_mut(pid) {
            if answer.is_object() {
                network::merge(raw, &answer);
            }
            if let Some(on) = body["lightOnSettings"]["isLedForceOn"].as_bool()
                && let Value::Object(o) = raw
            {
                o.insert("isLightOn".into(), Value::Bool(on));
            }
            if let Some(led) = body["lightDeviceSettings"]["ledLevel"].as_u64()
                && let Some(Value::Object(s)) = raw.get_mut("lightDeviceSettings")
            {
                s.insert("ledLevel".into(), json!(led));
            }
        }
        self.publish_thing(pid);
        Ok(())
    }
}

/// The detections an event names, as the catalogue names them.
fn kinds_of(data: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    for t in data["smartDetectTypes"].as_array().into_iter().flatten() {
        if let Some(k) = t.as_str().and_then(protect::detection)
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    out
}
