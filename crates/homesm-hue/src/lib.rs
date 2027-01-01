//! homesm-hue: the Philips Hue module (id `hue`).
//!
//! It speaks the Hue Bridge's local API v2 over HTTPS: bridges are found
//! with an mDNS question for `_hue._tcp.local` or added by address, and
//! paired with the bridge's link button. Each bridge gets a task that keeps
//! its event stream open (`bridge.rs`); its lights, sensors, switches,
//! rooms, zones and scenes become devices (`model.rs`). What is kept is in
//! `store.rs`, how the bridge's certificate is checked in `tls.rs`
//! (`docs/modules/hue.md`).

mod bridge;
#[cfg(test)]
mod broken_tests;
mod checks;
mod http;
mod model;
mod sse;
mod store;
mod tls;

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Choice, Health, HealthState, ModuleInfo, Network, NetworkState, RpcError, SetupFlow, SetupStartParams,
    SetupStep, SetupStepParams, Step, code, connects, purpose,
};
use hyper::Method;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::bridge::{Bridge, FromBridge, Link, Routes, ToBridge};
use crate::http::{Client, Target};
use crate::store::{AppKey, Secrets, Store, Stored};
pub use crate::tls::Trust;
use crate::tls::{Expect, Seen};

/// Bridges at most.
const MAX_BRIDGES: usize = 8;
/// Commands queued for one bridge's task, at most.
const BRIDGE_QUEUE: usize = 32;
/// Notes from the bridges' tasks and searches, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for bridges that went missing, at most this often.
const SEARCH_EVERY: Duration = Duration::from_secs(300);
/// The service Hue Bridges announce.
const SERVICE: &str = "_hue._tcp.local";
/// The largest answer read for the bridge's configuration and for pairing.
const SMALL_LIMIT: usize = 16 * 1024;
/// The longest address taken.
const MAX_ADDRESS: usize = 253;
/// The name this module gives itself on a bridge (`devicetype`).
const DEVICE_TYPE: &str = "homesm#home";
/// Bridge software from this version on has the API v2.
const FIRST_V2_SOFTWARE: u64 = 1_948_086_000;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("hue", "Philips Hue", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Hue Bridge").purpose(purpose::ADD),
            SetupFlow::new("forget", "Forget a Hue Bridge"),
        ])
        .connects(&[connects::LAN])
        .brands(&["Philips Hue"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    run_with(args, Trust::signify()).await
}

/// Runs the module with other roots for the bridges' certificates: for
/// tests against a bridge of their own.
pub async fn run_with(args: Args, trust: Trust) -> std::io::Result<()> {
    homesm_modkit::init_logging("hue");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = args
        .rest
        .iter()
        .position(|a| a == "--discovery-ms")
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery, trust);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// A bridge that answered the mDNS question.
#[derive(Debug, Clone)]
struct Found {
    /// From its TXT record.
    id: Option<String>,
    host: String,
    model: Option<String>,
    /// Its instance name, such as "Hue Bridge - 1A2B3C".
    name: String,
}

impl Found {
    fn key(&self) -> String {
        self.id.clone().unwrap_or_else(|| format!("at_{}", self.host))
    }
}

/// What a bridge said before pairing.
#[derive(Debug, Clone)]
struct Probed {
    id: String,
    host: String,
    model: String,
    /// Its own name (only shown while pairing).
    name: String,
    /// The certificate's SHA-256, for a bridge that signs its own.
    pin: Option<String>,
}

enum PairError {
    NotPressed,
    Other(String),
}

enum Event {
    Found {
        flow: Option<String>,
        bridges: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Result<Probed, String>,
    },
    Paired {
        flow: String,
        probed: Probed,
        result: Result<AppKey, PairError>,
    },
}

#[derive(Debug, Clone)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Probing,
    Press(Probed),
    Pairing,
    Forget,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToBridge>,
    task: JoinHandle<()>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    trust: Trust,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    /// At most [`MAX_BRIDGES`].
    bridges: HashMap<String, Handle>,
    links: BTreeMap<String, Link>,
    routes: Routes,
    up_tx: mpsc::Sender<FromBridge>,
    up_rx: mpsc::Receiver<FromBridge>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    last_search: Option<Instant>,
    last_health: Option<Health>,
}

fn pick(from: IpAddr, a: &Answer) -> Option<(String, Found)> {
    let i = a.first(SERVICE)?;
    let ip = a.ipv4(from)?;
    let host = match i.port {
        Some(443) | None => ip.to_string(),
        Some(p) => format!("{ip}:{p}"),
    };
    let id = i
        .txt
        .get("bridgeid")
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| valid_id(s));
    let f = Found {
        id,
        host,
        model: i.txt.get("modelid").cloned(),
        name: i.name.chars().take(60).collect(),
    };
    Some((f.key(), f))
}

/// Finds bridges with mDNS.
async fn search(wait: Duration) -> Vec<Found> {
    match mdns::discover(&[SERVICE], wait, pick).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Asks a bridge what it is, and looks at its certificate. Nothing secret
/// travels on this connection.
async fn probe(trust: Trust, host: String, expected: Option<String>) -> Result<Probed, String> {
    let seen = Arc::new(Mutex::new(None::<Seen>));
    let tls = tls::client_config(&trust, Expect::Learn(seen.clone())).map_err(|e| e.to_string())?;
    let target = Target {
        name: tls::server_name(expected.as_deref(), &host),
        host: host.clone(),
        tls,
    };
    let mut c = Client::new(target, None);
    let v = c
        .call(Method::GET, "/api/config", None, SMALL_LIMIT, http::REQUEST)
        .await
        .map_err(|f| format!("No Hue Bridge answered at {host}. {f}"))?;
    let id = v["bridgeid"]
        .as_str()
        .map(str::to_ascii_lowercase)
        .filter(|i| valid_id(i))
        .ok_or_else(|| format!("{host} answered, but not as a Hue Bridge."))?;
    if let Some(e) = &expected
        && *e != id
    {
        return Err(format!("{host} is the bridge {id} now, not {e}."));
    }
    let model = v["modelid"].as_str().unwrap_or_default().to_owned();
    if model == "BSB001" {
        return Err("This is the first, round Hue Bridge: it does not have the API this module uses.".into());
    }
    let software: u64 = v["swversion"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
    if software < FIRST_V2_SOFTWARE {
        return Err(
            "The bridge's software is too old for this module: update it in the Hue app first.".into(),
        );
    }
    let seen = seen
        .lock()
        .ok()
        .and_then(|s| s.clone())
        .ok_or_else(|| "The bridge showed no certificate.".to_owned())?;
    if !seen.cn.as_deref().is_some_and(|cn| cn.eq_ignore_ascii_case(&id)) {
        return Err(format!(
            "The bridge's certificate names {}, not the bridge {id}: it is not accepted.",
            seen.cn.as_deref().unwrap_or("nothing")
        ));
    }
    Ok(Probed {
        id,
        host,
        model,
        name: v["name"]
            .as_str()
            .unwrap_or("Hue Bridge")
            .chars()
            .take(60)
            .collect(),
        pin: (!seen.signed).then_some(seen.sha256),
    })
}

/// Asks the bridge for an application key; it gives one in the 30 seconds
/// after its link button was pressed.
async fn pair(trust: Trust, p: Probed) -> (Probed, Result<AppKey, PairError>) {
    let tls = match tls::client_config(
        &trust,
        Expect::Bridge {
            id: p.id.clone(),
            pin: p.pin.clone(),
        },
    ) {
        Ok(t) => t,
        Err(e) => return (p, Err(PairError::Other(e.to_string()))),
    };
    let target = Target {
        name: tls::server_name(Some(&p.id), &p.host),
        host: p.host.clone(),
        tls,
    };
    let mut c = Client::new(target, None);
    let body = json!({ "devicetype": DEVICE_TYPE });
    let r = c
        .call(Method::POST, "/api", Some(&body), SMALL_LIMIT, http::REQUEST)
        .await;
    let result = match r {
        Err(f) => Err(PairError::Other(f.to_string())),
        Ok(v) => match v[0]["success"]["username"].as_str() {
            Some(k) if !k.is_empty() && k.len() <= 128 => Ok(AppKey::new(k.to_owned())),
            _ if v[0]["error"]["type"].as_u64() == Some(101) => Err(PairError::NotPressed),
            _ => Err(PairError::Other(
                http::first_error(&v).unwrap_or_else(|| "the bridge gave no key".into()),
            )),
        },
    };
    (p, result)
}

fn waiting(title: &str, text: String) -> Step {
    let mut s = Step::progress(title, Some(text), 0.0);
    s.progress = None;
    s
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The bridge's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address, as the Hue app shows it under Settings, Hue Bridges.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.20"
                }
            }
        }),
    )
}

fn press_step(p: &Probed, text: Option<&str>) -> Step {
    let text = text.map(str::to_owned).unwrap_or_else(|| {
        format!(
            "Press the round link button on top of {} ({}), then choose Pair within 30 seconds.",
            p.name, p.host
        )
    });
    Step::choice(
        "Press the button on the bridge",
        Some(text),
        vec![Choice::new("pair", "Pair").text("After pressing the button")],
    )
}

/// The id a person picked: `{"choice": id}`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration, trust: Trust) -> Module {
        let loaded = store::load(&dir).and_then(|s| Ok((s, store::load_secrets(&dir)?)));
        let (store, secrets, broken) = match loaded {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            trust,
            store,
            secrets,
            broken,
            bridges: HashMap::new(),
            links: BTreeMap::new(),
            routes: Arc::new(Mutex::new(HashMap::new())),
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            last_search: None,
            last_health: None,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for s in self.store.bridges.clone() {
            self.spawn(&s);
        }
        tracing::info!("{} Hue Bridges", self.bridges.len());
        self.health();
    }

    fn spawn(&mut self, s: &Stored) {
        let Some(key) = self.secrets.keys.get(&s.id).cloned() else {
            tracing::warn!("bridge {}: no application key kept; pair it again", s.id);
            self.links.insert(
                s.id.clone(),
                Link::Refused {
                    why: "No application key is kept for it.".into(),
                },
            );
            return;
        };
        let (tx, rx) = mpsc::channel(BRIDGE_QUEUE);
        let b = Bridge {
            id: s.id.clone(),
            host: s.host.clone(),
            key,
            pin: s.pin.clone(),
            trust: self.trust.clone(),
            notifier: self.notifier.clone(),
            up: self.up_tx.clone(),
            routes: self.routes.clone(),
        };
        let task = tokio::spawn(b.run(rx));
        self.links.insert(s.id.clone(), Link::Connecting);
        self.bridges.insert(s.id.clone(), Handle { tx, task });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save_secrets(&self.dir, &self.secrets) {
            tracing::warn!("writing {} failed: {e}", store::SECRETS);
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    /// Reports the module's health when it changed: one network per bridge.
    fn health(&mut self) {
        let mut networks = Vec::new();
        let mut trouble = None;
        for (id, link) in &self.links {
            let (state, detail) = match link {
                Link::Connecting => (NetworkState::Starting, Some("Connecting".to_owned())),
                Link::Connected { host } => (NetworkState::Running, Some(format!("Connected at {host}"))),
                Link::Down { why, retry_s } => {
                    trouble.get_or_insert_with(|| format!("The Hue Bridge {id} cannot be reached."));
                    (
                        NetworkState::Failed,
                        Some(format!("{why} Next try in {retry_s} s.")),
                    )
                }
                Link::Refused { why } => {
                    trouble.get_or_insert_with(|| {
                        format!("The Hue Bridge {id} must be paired again (Add a Hue Bridge): {why}")
                    });
                    (NetworkState::Failed, Some(why.clone()))
                }
            };
            networks.push(Network::new(format!("hue_bridge_{id}"), state).detail(detail));
        }
        let h = match (&self.broken, trouble) {
            (Some(why), _) => Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module"))
                .networks(networks),
            (None, Some(t)) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            (None, None) => Health::ok().networks(networks),
        };
        if self.last_health.as_ref() != Some(&h) {
            self.notifier.health(h.clone());
            self.last_health = Some(h);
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
                Some(e) = self.up_rx.recv() => self.on_bridge(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.bridges.values() {
            let _ = h.tx.try_send(ToBridge::Stop);
        }
        for (_, h) in self.bridges.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        tracing::info!("stopped");
    }

    fn route(&self, device: &str) -> Option<&Handle> {
        let bridge = self.routes.lock().ok()?.get(device).cloned()?;
        self.bridges.get(&bridge)
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => match self.route(&params.device) {
                None => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        format!("no device {}", params.device),
                    )));
                }
                Some(h) => {
                    if let Err(e) = h.tx.try_send(ToBridge::Command { params, reply })
                        && let ToBridge::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the bridge is busy")));
                    }
                }
            },
            Request::RemoveDevice { device, reply } => match self.route(&device) {
                None => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        format!("no device {device}"),
                    )));
                }
                Some(h) => {
                    if let Err(e) = h.tx.try_send(ToBridge::Remove { device, reply })
                        && let ToBridge::Remove { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the bridge is busy")));
                    }
                }
            },
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the Hue module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => self.setup_step(params, reply),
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

    fn on_bridge(&mut self, e: FromBridge) {
        match e {
            FromBridge::Link { bridge, link } => {
                if self.bridges.contains_key(&bridge) {
                    self.links.insert(bridge, link);
                    self.health();
                }
            }
            FromBridge::Lost { bridge } => {
                let due = self.last_search.is_none_or(|t| t.elapsed() >= SEARCH_EVERY);
                if due {
                    tracing::info!("bridge {bridge} is away: looking for it on the network");
                    self.last_search = Some(Instant::now());
                    let tx = self.events_tx.clone();
                    let wait = self.discovery;
                    tokio::spawn(async move {
                        let bridges = search(wait).await;
                        let _ = tx.send(Event::Found { flow: None, bridges }).await;
                    });
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow: None, bridges } => {
                let mut moved = false;
                for f in bridges {
                    let Some(id) = &f.id else { continue };
                    if let Some(s) = self.store.bridges.iter_mut().find(|s| s.id == *id)
                        && s.host != f.host
                    {
                        tracing::info!("bridge {id} is at {} now", f.host);
                        s.host = f.host.clone();
                        moved = true;
                        if let Some(h) = self.bridges.get(id) {
                            let _ = h.tx.try_send(ToBridge::Host(f.host.clone()));
                        }
                    }
                }
                if moved {
                    self.save();
                }
            }
            Event::Found {
                flow: Some(flow_id),
                bridges,
            } => {
                if !matches!(
                    self.flows.get(&flow_id).map(|f| &f.state),
                    Some(FlowState::Searching)
                ) {
                    return;
                }
                let step = self.pick_step(&bridges, None);
                self.set_state(&flow_id, FlowState::Pick(bridges));
                self.notifier.setup_updated(SetupStep::new(flow_id, step));
            }
            Event::Probed { flow, result } => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Probing)) {
                    return;
                }
                let step = match result {
                    Ok(p) => self.probed(&flow, p),
                    Err(why) => {
                        self.set_state(&flow, FlowState::Address);
                        address_step(Some(why))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Paired { flow, probed, result } => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Pairing)) {
                    return;
                }
                let step = match result {
                    Ok(key) => {
                        self.flows.remove(&flow);
                        self.add(probed, key)
                    }
                    Err(PairError::NotPressed) => {
                        let step = press_step(
                            &probed,
                            Some(
                                "The bridge says its button was not pressed. Press the round button on top of it, then choose Pair within 30 seconds.",
                            ),
                        );
                        self.set_state(&flow, FlowState::Press(probed));
                        step
                    }
                    Err(PairError::Other(why)) => {
                        let step = press_step(
                            &probed,
                            Some(&format!(
                                "Pairing did not work. {why} Try again: press the button, then choose Pair."
                            )),
                        );
                        self.set_state(&flow, FlowState::Press(probed));
                        step
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// The next step after a bridge answered: done for a bridge already
    /// here (with its new address), else the link button.
    fn probed(&mut self, flow: &str, p: Probed) -> Step {
        let refused = matches!(self.links.get(&p.id), Some(Link::Refused { .. }));
        if let Some(s) = self.store.bridges.iter_mut().find(|s| s.id == p.id)
            && !refused
            && (p.pin.is_none() || s.pin == p.pin)
        {
            if s.host != p.host || s.pin != p.pin {
                // A bridge that has a certificate signed by Signify now
                // needs no pin any more.
                s.pin = p.pin.clone();
                s.host = p.host.clone();
                if let Some(h) = self.bridges.get(&p.id) {
                    let _ = h.tx.try_send(ToBridge::Host(p.host.clone()));
                }
                self.save();
            }
            self.flows.remove(flow);
            return Step::done(
                format!("{} is already here", p.name),
                Some(format!("Its address is {} now.", p.host)),
            );
        }
        if !self.store.bridges.iter().any(|s| s.id == p.id) && self.store.bridges.len() >= MAX_BRIDGES {
            self.flows.remove(flow);
            return Step::error(
                "No more bridges",
                Some(format!("This module serves at most {MAX_BRIDGES} Hue Bridges.")),
            );
        }
        let step = press_step(&p, None);
        self.set_state(flow, FlowState::Press(p));
        step
    }

    /// Keeps a paired bridge and starts its task (again).
    fn add(&mut self, p: Probed, key: AppKey) -> Step {
        if let Some(h) = self.bridges.remove(&p.id) {
            let _ = h.tx.try_send(ToBridge::Stop);
            h.task.abort();
        }
        let stored = Stored {
            id: p.id.clone(),
            host: p.host.clone(),
            model: p.model.clone(),
            pin: p.pin.clone(),
        };
        self.store.bridges.retain(|s| s.id != p.id);
        self.store.bridges.push(stored.clone());
        self.secrets.keys.insert(p.id.clone(), key);
        self.save();
        self.spawn(&stored);
        self.health();
        tracing::info!(
            "paired bridge {} at {}{}",
            p.id,
            p.host,
            if p.pin.is_some() {
                " (its own certificate, pinned)"
            } else {
                ""
            }
        );
        Step::done(
            format!("Added {}", p.name),
            Some("Its lights, sensors, switches, rooms and scenes appear in a moment.".into()),
        )
    }

    /// Forgets a bridge: its task, its key, its devices.
    fn forget(&mut self, id: &str) -> Step {
        if let Some(h) = self.bridges.remove(id) {
            let _ = h.tx.try_send(ToBridge::Stop);
            h.task.abort();
        }
        let gone: Vec<String> = match self.routes.lock() {
            Ok(mut routes) => {
                let gone = routes
                    .iter()
                    .filter(|(_, b)| *b == id)
                    .map(|(d, _)| d.clone())
                    .collect();
                routes.retain(|_, b| b != id);
                gone
            }
            Err(_) => Vec::new(),
        };
        for d in &gone {
            self.notifier.removed(d);
        }
        self.store.bridges.retain(|s| s.id != id);
        self.secrets.keys.remove(id);
        self.links.remove(id);
        self.save();
        self.health();
        tracing::info!("forgot bridge {id} and its {} devices", gone.len());
        Step::done(
            "The bridge is forgotten",
            Some(format!(
                "Its {} devices left HomeSM; the bridge itself is unchanged.",
                gone.len()
            )),
        )
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let here = match &f.id {
                    Some(id) if self.store.bridges.iter().any(|s| s.id == *id) => ", already added",
                    _ => "",
                };
                Choice::new(
                    f.key(),
                    if f.name.is_empty() {
                        "Hue Bridge".into()
                    } else {
                        f.name.clone()
                    },
                )
                .text(match &f.model {
                    Some(m) => format!("{}, {m}{here}", f.host),
                    None => format!("{}{here}", f.host),
                })
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a bridge that was not found"));
        let text = text.map(str::to_owned).unwrap_or_else(|| match found.len() {
            0 => "No Hue Bridge answered on this network.".to_owned(),
            1 => "One Hue Bridge answered.".to_owned(),
            n => format!("{n} Hue Bridges answered."),
        });
        Step::choice("Which bridge?", Some(text), choices)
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

    fn forget_step(&self) -> Step {
        let choices = self
            .store
            .bridges
            .iter()
            .map(|s| {
                Choice::new(s.id.clone(), format!("Hue Bridge {}", s.id)).text(if s.model.is_empty() {
                    s.host.clone()
                } else {
                    format!("{}, {}", s.host, s.model)
                })
            })
            .collect();
        Step::choice(
            "Which bridge?",
            Some("Its devices leave HomeSM. The bridge and its lights stay as they are.".into()),
            choices,
        )
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" && p.flow != "forget" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add, forget", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of bridges cannot be read", Some(why.clone())),
            ));
        }
        if p.flow == "forget" {
            if self.store.bridges.is_empty() {
                return Ok(SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    Step::done("No bridge to forget", Some("No Hue Bridge is paired.".into())),
                ));
            }
            let step = self.forget_step();
            let flow_id = self.open(FlowState::Forget);
            return Ok(SetupStep::new(flow_id, step));
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let id = flow_id.clone();
        tokio::spawn(async move {
            let bridges = search(wait).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(id),
                    bridges,
                })
                .await;
        });
        Ok(SetupStep::new(
            flow_id,
            waiting(
                "Looking for Hue Bridges",
                "Asking the network for a few seconds.".into(),
            ),
        ))
    }

    fn start_probe(&mut self, flow_id: &str, host: String, expected: Option<String>) -> Step {
        self.set_state(flow_id, FlowState::Probing);
        let tx = self.events_tx.clone();
        let trust = self.trust.clone();
        let flow = flow_id.to_owned();
        let text = format!("Asking the bridge at {host}.");
        tokio::spawn(async move {
            let result = probe(trust, host, expected).await;
            let _ = tx.send(Event::Probed { flow, result }).await;
        });
        waiting("Connecting", text)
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
            FlowState::Searching => waiting("Looking for Hue Bridges", "Still looking.".into()),
            FlowState::Probing => waiting("Connecting", "Still asking the bridge.".into()),
            FlowState::Pairing => waiting("Pairing", "Asking the bridge for a key.".into()),
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found.iter().find(|f| f.key() == c) {
                    Some(f) => {
                        let (host, id) = (f.host.clone(), f.id.clone());
                        self.start_probe(&flow_id, host, id)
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
                    .filter(|a| !a.is_empty() && a.len() <= MAX_ADDRESS && !a.contains(char::is_whitespace))
                    .map(str::to_owned);
                match address {
                    None => address_step(Some("An address such as 192.168.1.20 is needed.".into())),
                    Some(host) => self.start_probe(&flow_id, host, None),
                }
            }
            FlowState::Press(probed) => {
                if picked(&p.input).as_deref() == Some("pair") {
                    self.set_state(&flow_id, FlowState::Pairing);
                    let tx = self.events_tx.clone();
                    let trust = self.trust.clone();
                    let flow = flow_id.clone();
                    tokio::spawn(async move {
                        let (probed, result) = pair(trust, probed).await;
                        let _ = tx.send(Event::Paired { flow, probed, result }).await;
                    });
                    waiting("Pairing", "Asking the bridge for a key.".into())
                } else {
                    press_step(&probed, None)
                }
            }
            FlowState::Forget => match picked(&p.input) {
                Some(id) if self.store.bridges.iter().any(|s| s.id == id) => {
                    self.flows.remove(&flow_id);
                    self.forget(&id)
                }
                _ => self.forget_step(),
            },
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn info_offers_two_flows() {
        let i = info();
        assert_eq!(i.id, "hue");
        assert_eq!(i.setup.len(), 2);
    }

    #[test]
    fn a_bridge_is_picked_from_its_answer() {
        let p = mdns::build::answer(
            SERVICE,
            "Hue Bridge - 1A2B3C",
            443,
            &["bridgeid=001788FFFE1A2B3C", "modelid=BSB002"],
            [192, 168, 1, 20],
        );
        let a = mdns::parse(&p, &[SERVICE]).unwrap();
        let (key, f) = pick(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)), &a).unwrap();
        assert_eq!(key, "001788fffe1a2b3c");
        assert_eq!(f.host, "192.168.1.20");
        assert_eq!(f.model.as_deref(), Some("BSB002"));
        assert_eq!(f.name, "Hue Bridge - 1A2B3C");
        let p = mdns::build::answer(SERVICE, "Hue Bridge", 8443, &[], [192, 168, 1, 21]);
        let a = mdns::parse(&p, &[SERVICE]).unwrap();
        let (key, f) = pick(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 21)), &a).unwrap();
        assert_eq!(key, "at_192.168.1.21:8443");
        assert!(f.id.is_none());
    }
}
