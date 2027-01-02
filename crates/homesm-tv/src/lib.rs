//! homesm-tv: the TV module (id `tv`): LG webOS TVs, Samsung Tizen TVs and
//! Android TV and Google TV devices (`docs/modules/tv.md`).
//!
//! TVs are found with SSDP (LG, Samsung) and mDNS (Android) or added by
//! address, and paired in the set-up flow `add`, the TV showing a prompt
//! (LG, Samsung) or a code (Android). Each TV gets a task (`tv.rs`) that
//! keeps its connection open and turns what the TV pushes into readings;
//! one socket on port 1900 hears LG and Samsung TVs announce themselves,
//! so that one that comes on or moves is connected at once. What is kept
//! is in `store.rs`.

mod android;
#[cfg(test)]
mod broken_tests;
mod caps;
mod der;
mod http;
pub mod identity;
mod keys;
mod link;
pub mod proto;
mod samsung;
mod store;
mod tls;
mod tv;
mod webos;
mod wol;
mod ws;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};
use homesm_modkit::{Args, Notifier, Reply, Request, ssdp};
use homesm_protocol::{
    Choice, CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::identity::Identity;
use crate::store::{App, Family, KeptIdentity, Key, Secrets, Store, Stored};
use crate::tls::Expect;
use crate::tv::{FromTv, Shared, ToTv, Tv};

/// TVs at most.
const MAX_TVS: usize = 16;
/// Notes from the TVs' tasks, searches and pairings, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// TVs one search lists, at most.
const MAX_FOUND: usize = 32;
/// The longest address taken.
const MAX_ADDRESS: usize = 253;
/// How long the person has to accept on an LG TV, and on a Samsung TV.
const PROMPT_LG: Duration = Duration::from_secs(60);
const PROMPT_SAMSUNG: Duration = Duration::from_secs(30);
/// How long the end of an Android TV's pairing may take: the secret, then
/// the first connection to its remote.
const CODE_WAIT: Duration = Duration::from_secs(60);
/// The time each port is tried when an address is probed.
const PROBE: Duration = Duration::from_secs(2);
/// The name this module pairs with.
const CLIENT_NAME: &str = "HomeSM";
/// What a search asks for.
const LG_TARGET: &str = "urn:lge-com:service:webos-second-screen:1";
const SAMSUNG_TARGET: &str = "urn:samsung.com:device:RemoteControlReceiver:1";
const ANDROID_SERVICE: &str = "_androidtvremote2._tcp.local";
/// The largest UPnP description read for a TV's name.
const MAX_DESCRIPTION: usize = 32 * 1024;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("tv", "TVs", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![SetupFlow::new("add", "Add a TV").purpose(purpose::ADD)])
        .connects(&[connects::LAN])
        .brands(&[
            "LG",
            "Samsung",
            "Android TV",
            "Google TV",
            "Sony",
            "Philips",
            "TCL",
            "Nvidia Shield",
        ])
}

/// The module's own options, after the kit's.
#[derive(Debug, Clone)]
struct Options {
    discovery: Duration,
    ssdp_to: SocketAddr,
    ssdp_port: u16,
    wol_to: SocketAddr,
    webos: webos::Ports,
    samsung: samsung::Ports,
    android: android::Ports,
    samsung_every: Duration,
}

/// How often a Samsung TV's power state is read: it does not push it.
const SAMSUNG_EVERY: Duration = Duration::from_secs(15);

fn ports(v: Option<String>) -> Option<(u16, u16)> {
    let (a, b) = v?
        .split_once(',')
        .map(|(a, b)| (a.trim().parse().ok(), b.trim().parse().ok()))?;
    Some((a?, b?))
}

impl Options {
    fn parse(rest: &[String]) -> Options {
        let val = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        let ms = |name: &str| {
            val(name)
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_millis)
        };
        let w = ports(val("--webos-ports"));
        let s = ports(val("--samsung-ports"));
        let a = ports(val("--android-ports"));
        Options {
            discovery: ms("--discovery-ms").unwrap_or(DISCOVERY),
            ssdp_to: val("--ssdp-to")
                .and_then(|v| v.parse().ok())
                .unwrap_or(SocketAddr::V4(ssdp::GROUP)),
            ssdp_port: val("--ssdp-port")
                .and_then(|v| v.parse().ok())
                .unwrap_or(ssdp::PORT),
            wol_to: val("--wol-to")
                .and_then(|v| v.parse().ok())
                .unwrap_or(wol::BROADCAST),
            webos: w.map_or_else(webos::Ports::default, |(plain, tls)| webos::Ports { plain, tls }),
            samsung: s.map_or_else(samsung::Ports::default, |(rest, tls)| samsung::Ports {
                rest,
                tls,
            }),
            android: a.map_or_else(android::Ports::default, |(remote, pairing)| android::Ports {
                remote,
                pairing,
            }),
            samsung_every: ms("--samsung-read-ms")
                .filter(|d| *d >= Duration::from_millis(100))
                .unwrap_or(SAMSUNG_EVERY),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("tv");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::parse(&args.rest);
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

/// A TV someone can pick.
#[derive(Debug, Clone)]
struct Found {
    family: Family,
    host: String,
    /// Its own name.
    name: String,
    model: String,
    udn: Option<String>,
}

impl Found {
    fn key(&self) -> String {
        format!("{}_{}", self.family.prefix(), self.host)
    }
    fn title(&self) -> String {
        if self.name.is_empty() {
            self.family.title().into()
        } else {
            self.name.clone()
        }
    }
}

/// A TV paired and ready to keep.
struct Paired {
    rec: Stored,
    key: Option<Key>,
    /// Its own name, for the core's name of it.
    name: String,
}

enum Event {
    Found {
        flow: String,
        found: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Result<Found, String>,
    },
    Paired {
        flow: String,
        result: Result<Paired, String>,
    },
    /// An Android TV shows its code.
    Code {
        flow: String,
        result: Result<Box<(android::Pairing, android::PairInfo, Found)>, String>,
    },
    Identity(Result<Identity, String>, String, Found),
    Ssdp(ssdp::Message),
}

enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Probing,
    /// Waiting for the TV and the person: a prompt, or connecting.
    Pairing,
    /// An Android TV shows its code.
    Code(Box<(android::Pairing, android::PairInfo, Found)>),
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToTv>,
    stop: Arc<Notify>,
    task: JoinHandle<()>,
    connected: Arc<AtomicBool>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    hearing_failed: Option<String>,
    listener: Option<JoinHandle<()>>,
    tvs: HashMap<String, Handle>,
    /// TVs that must be added again, and why.
    refused: HashMap<String, String>,
    identity: Option<Arc<Identity>>,
    up_tx: mpsc::Sender<FromTv>,
    up_rx: mpsc::Receiver<FromTv>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    last_health: Option<Health>,
}

/// The id a person picked: `{"choice": id}`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

fn waiting(title: &str, text: String) -> Step {
    let mut s = Step::progress(title, Some(text), 0.0);
    s.progress = None;
    s
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The TV's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address, as the TV shows it in its network settings, or as the router lists it.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.30"
                }
            }
        }),
    )
}

fn code_step(f: &Found, text: Option<&str>) -> Step {
    Step::form(
        "The code on the TV",
        Some(text.map(str::to_owned).unwrap_or_else(|| {
            format!(
                "{} shows a code of six letters and digits. Type it here.",
                f.title()
            )
        })),
        json!({
            "type": "object",
            "required": ["code"],
            "properties": {
                "code": {
                    "type": "string", "title": "Code", "minLength": 6, "maxLength": 6,
                    "pattern": "^[0-9A-Fa-f]{6}$", "description": "Such as 4A7C21"
                }
            }
        }),
    )
}

/// The TVs that answer a search.
async fn search(opts: Options) -> Vec<Found> {
    let ssdp_part = async {
        let answers = match ssdp::search(&[LG_TARGET, SAMSUNG_TARGET], opts.ssdp_to, opts.discovery).await {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!("the SSDP search failed: {e}");
                Vec::new()
            }
        };
        let mut seen = Vec::new();
        let mut reads = Vec::new();
        for a in answers {
            let Some((host, port, path)) = a.location.as_deref().and_then(http::split) else {
                continue;
            };
            let family = if a.target == LG_TARGET {
                Family::WebOs
            } else {
                Family::Samsung
            };
            if seen.contains(&(family, host.clone())) || seen.len() >= MAX_FOUND {
                continue;
            }
            seen.push((family, host.clone()));
            let udn = Some(a.udn().to_owned()).filter(|u| u.starts_with("uuid:"));
            let opts = opts.clone();
            reads.push(async move { describe(family, host, port, path, udn, &opts).await });
        }
        futures_util::future::join_all(reads).await
    };
    let mdns_part = async {
        match mdns::discover(&[ANDROID_SERVICE], opts.discovery, pick_android).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("the mDNS search failed: {e}");
                Vec::new()
            }
        }
    };
    let (mut found, android) = tokio::join!(ssdp_part, mdns_part);
    found.extend(android);
    found.truncate(MAX_FOUND);
    found
}

/// A TV that answered a search: its name from its description (LG) or its
/// device information (Samsung).
async fn describe(
    family: Family,
    host: String,
    port: u16,
    path: String,
    udn: Option<String>,
    opts: &Options,
) -> Found {
    let mut f = Found {
        family,
        host,
        name: String::new(),
        model: String::new(),
        udn,
    };
    match family {
        Family::Samsung => {
            if let Ok(i) = samsung::info(&f.host, opts.samsung).await {
                f.name = i.name;
                f.model = i.model;
                f.udn = i.udn.or(f.udn);
            }
        }
        _ => {
            if let Ok(body) = http::get(&f.host, port, &path, MAX_DESCRIPTION).await {
                let text = String::from_utf8_lossy(&body);
                f.name = http::xml_text(&text, "friendlyName")
                    .map(|n| store::name(&n))
                    .unwrap_or_default();
                f.model = http::xml_text(&text, "modelName")
                    .map(|n| store::name(&n))
                    .unwrap_or_default();
            }
        }
    }
    f
}

fn pick_android(from: IpAddr, a: &Answer) -> Option<(String, Found)> {
    let i = a.first(ANDROID_SERVICE)?;
    let ip = a.ipv4(from)?.to_string();
    let f = Found {
        family: Family::Android,
        host: ip,
        name: store::name(&i.name),
        model: String::new(),
        udn: None,
    };
    Some((f.key(), f))
}

/// What answers at an address: a Samsung TV's device information, an
/// Android TV's pairing port, an LG TV's ports, in that order.
async fn probe(host: String, opts: Options) -> Result<Found, String> {
    let open = |port: u16| {
        let host = host.clone();
        async move { tls::tcp(&host, port, PROBE).await.is_ok() }
    };
    let (samsung, android, lg_tls, lg) = tokio::join!(
        samsung::info(&host, opts.samsung),
        open(opts.android.pairing),
        open(opts.webos.tls),
        open(opts.webos.plain)
    );
    let mut f = Found {
        family: Family::WebOs,
        host: host.clone(),
        name: String::new(),
        model: String::new(),
        udn: None,
    };
    if let Ok(i) = samsung {
        f.family = Family::Samsung;
        f.name = i.name;
        f.model = i.model;
        f.udn = i.udn;
    } else if android {
        f.family = Family::Android;
    } else if !(lg_tls || lg) {
        return Err(format!("No LG, Samsung or Android TV answered at {host}."));
    }
    Ok(f)
}

/// The id of a TV: its family and its network address, else another
/// stable mark of it.
fn tv_id(family: Family, macs: &[String], other: &str) -> String {
    let mark: String = match macs.first() {
        Some(m) => m.replace(':', ""),
        None => other
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(32)
            .collect::<String>()
            .to_ascii_lowercase(),
    };
    format!("{}_{mark}", family.prefix())
}

fn new_rec(f: &Found) -> Stored {
    Stored {
        id: String::new(),
        family: f.family,
        host: f.host.clone(),
        udn: f.udn.clone(),
        macs: Vec::new(),
        maker: String::new(),
        model: f.model.clone(),
        software: String::new(),
        pin: None,
        secure: false,
        frame: false,
        apps: Vec::new(),
        inputs: Vec::new(),
        refused: None,
    }
}

/// Pairs with an LG TV: the person accepts the prompt on it.
async fn pair_lg(f: Found, opts: Options) -> Result<Paired, String> {
    let (expect, slot) = Expect::learn();
    let (mut ws, secure) = webos::open(&f.host, opts.webos, None, expect)
        .await
        .map_err(|e| format!("No LG TV answered at {}: {e}", f.host))?;
    let hello = webos::hello(&mut ws).await.unwrap_or(Value::Null);
    let key = match webos::register(&mut ws, None, PROMPT_LG).await {
        Ok(k) => k,
        Err(webos::RegError::Denied(e)) => return Err(format!("The TV declined ({e}).")),
        Err(webos::RegError::Prompted) | Err(webos::RegError::Fail(_)) => {
            return Err("Nobody accepted on the TV in time.".into());
        }
    };
    let pin = if secure {
        tls::seen(&slot).map(|s| s.sha256)
    } else {
        None
    };
    let (link, info) = webos::Link::start(ws, pin.clone()).await?;
    link.close().await;
    let mut rec = new_rec(&f);
    rec.pin = pin;
    rec.secure = secure;
    rec.maker = info.maker.unwrap_or_default();
    rec.model = info.model.unwrap_or(rec.model);
    rec.software = info.software.unwrap_or_default();
    rec.macs = info.macs;
    if rec.macs.is_empty()
        && let Some(m) = wol::neighbour(&f.host)
    {
        rec.macs.push(m);
    }
    let other = f
        .udn
        .clone()
        .or_else(|| hello["deviceUUID"].as_str().map(str::to_owned))
        .unwrap_or_else(|| f.host.clone());
    rec.id = tv_id(Family::WebOs, &rec.macs, &other);
    Ok(Paired {
        rec,
        key: Some(key),
        name: f.name,
    })
}

/// Pairs with a Samsung TV: the person allows the remote on it.
async fn pair_samsung(f: Found, opts: Options) -> Result<Paired, String> {
    let info = samsung::info(&f.host, opts.samsung)
        .await
        .map_err(|e| format!("No Samsung TV answered at {}: {e}", f.host))?;
    let (expect, slot) = Expect::learn();
    let (link, key) = match samsung::open(
        &f.host,
        opts.samsung,
        info.token_auth,
        None,
        expect,
        PROMPT_SAMSUNG,
    )
    .await
    {
        Ok(x) => x,
        Err(samsung::OpenError::Denied) => return Err("The TV declined.".into()),
        Err(samsung::OpenError::NoAnswer) => return Err("Nobody allowed it on the TV in time.".into()),
        Err(samsung::OpenError::Fail(e)) => return Err(format!("The TV's remote cannot be opened: {e}")),
    };
    link.close().await;
    if info.token_auth && key.is_none() {
        return Err("The TV gave no token.".into());
    }
    let mut rec = new_rec(&f);
    rec.maker = "Samsung".into();
    rec.model = info.model.clone();
    rec.secure = info.token_auth;
    rec.frame = info.frame;
    rec.udn = info.udn.clone().or(rec.udn);
    rec.pin = if info.token_auth {
        tls::seen(&slot).map(|s| s.sha256)
    } else {
        None
    };
    rec.macs = info.mac.into_iter().collect();
    if rec.macs.is_empty()
        && let Some(m) = wol::neighbour(&f.host)
    {
        rec.macs.push(m);
    }
    let other = rec.udn.clone().unwrap_or_else(|| f.host.clone());
    rec.id = tv_id(Family::Samsung, &rec.macs, &other);
    let name = if info.name.is_empty() { f.name } else { info.name };
    Ok(Paired { rec, key, name })
}

/// Finishes an Android TV's pairing with the secret, then connects to its
/// remote once: to learn its certificate there and what it is.
async fn pair_android(
    pairing: android::Pairing,
    secret: [u8; 32],
    pi: android::PairInfo,
    f: Found,
    id: Arc<Identity>,
    opts: Options,
) -> Result<Paired, String> {
    pairing.finish(secret).await?;
    let (expect, slot) = Expect::learn();
    let mut link = android::open(&f.host, opts.android.remote, &id, expect)
        .await
        .map_err(|e| format!("The TV is paired, but its remote does not answer: {e}"))?;
    let pin = tls::seen(&slot).map(|s| s.sha256);
    let mut rec = new_rec(&f);
    rec.pin = pin;
    // What it is comes first; a few messages are read for it.
    let until = Instant::now() + Duration::from_secs(5);
    while let Ok(Ok(updates)) = tokio::time::timeout_at(until, link.next()).await {
        let mut info = false;
        for u in updates {
            if let link::Update::Info(i) = u {
                rec.maker = i.maker.unwrap_or_default();
                rec.model = i.model.unwrap_or(rec.model);
                info = true;
            }
        }
        if info {
            break;
        }
    }
    link.close().await;
    rec.macs = pi.mac.into_iter().collect();
    if rec.macs.is_empty()
        && let Some(m) = wol::neighbour(&f.host)
    {
        rec.macs.push(m);
    }
    rec.apps = android::KNOWN_APPS
        .iter()
        .map(|(id, name)| App {
            id: (*id).into(),
            name: (*name).into(),
            kind: None,
        })
        .collect();
    let other = rec.pin.clone().unwrap_or_else(|| f.host.clone());
    rec.id = tv_id(Family::Android, &rec.macs, other.get(..12).unwrap_or(&other));
    let name = if f.name.is_empty() {
        pi.name.unwrap_or_default()
    } else {
        f.name
    };
    Ok(Paired { rec, key: None, name })
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let loaded = store::load(&dir).and_then(|s| Ok((s, store::load_secrets(&dir)?)));
        let (store, secrets, broken) = match loaded {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let identity = secrets
            .android
            .as_ref()
            .and_then(KeptIdentity::identity)
            .map(Arc::new);
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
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
                        "TVs' announcements cannot be heard on port {} ({e}); a TV that comes on is \
                         connected on its schedule only",
                        opts.ssdp_port
                    ))
                }
            }
        }
        Module {
            notifier,
            dir,
            opts,
            store,
            secrets,
            broken,
            hearing_failed,
            listener,
            tvs: HashMap::new(),
            refused: HashMap::new(),
            identity,
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            last_health: None,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for s in self.store.tvs.clone() {
            if let Some(why) = &s.refused {
                self.refused.insert(s.id.clone(), why.clone());
            }
            self.spawn(s, None);
        }
        tracing::info!("{} TVs", self.tvs.len());
        self.health();
    }

    fn shared(&self) -> Shared {
        Shared {
            notifier: self.notifier.clone(),
            up: self.up_tx.clone(),
            webos: self.opts.webos,
            samsung: self.opts.samsung,
            android: self.opts.android,
            wol_to: self.opts.wol_to,
            samsung_every: self.opts.samsung_every,
        }
    }

    fn spawn(&mut self, s: Stored, name: Option<String>) {
        let (tx, rx) = mpsc::channel(tv::QUEUE);
        let connected = Arc::new(AtomicBool::new(false));
        let key = self.secrets.keys.get(&s.id).cloned();
        let identity = (s.family == Family::Android)
            .then(|| self.identity.clone())
            .flatten();
        let id = s.id.clone();
        let t = Tv::new(s, key, identity, self.shared(), connected.clone(), name);
        let stop = Arc::new(Notify::new());
        let task = tokio::spawn(t.run(rx, stop.clone()));
        self.tvs.insert(
            id,
            Handle {
                tx,
                stop,
                task,
                connected,
            },
        );
    }

    fn stop_tv(&mut self, id: &str) {
        if let Some(h) = self.tvs.remove(id) {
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
        }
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

    fn health(&mut self) {
        let h = if let Some(why) = &self.broken {
            Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module"))
        } else if let Some((id, why)) = self.refused.iter().next() {
            Health::new(HealthState::Degraded)
                .detail(format!("The TV {id} must be added again (Add a TV): {why}"))
        } else if let Some(e) = &self.hearing_failed {
            Health::new(HealthState::Degraded).detail(e.clone())
        } else {
            Health::ok()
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
                Some(u) = self.up_rx.recv() => self.on_tv(u),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.tvs.values() {
            let _ = h.tx.try_send(ToTv::Stop);
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        for (_, h) in self.tvs.drain() {
            if tokio::time::timeout_at(deadline, h.task).await.is_err() {
                tracing::debug!("a TV's task did not end in time");
            }
        }
        if let Some(l) = self.listener.take() {
            l.abort();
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
                    "the TV module has no long operations",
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

    /// Checks a command at once and hands it to the TV's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let rec = self
            .store
            .tvs
            .iter()
            .find(|t| t.id == p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let h = self
            .tvs
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        caps::check(rec, &p)?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let power = p.capability == "onoff";
        if !h.connected.load(Ordering::Relaxed) && !power {
            return Err(RpcError::new(
                code::NOT_READY,
                "the TV is off or cannot be reached; turn it on first",
            ));
        }
        if !h.connected.load(Ordering::Relaxed) && p.command != "turn_off" && rec.macs.is_empty() {
            return Err(RpcError::new(
                code::NOT_READY,
                "the TV cannot be reached, and it cannot be woken: its network address is not known yet",
            ));
        }
        h.tx.try_send(ToTv::Command {
            params: p,
            at: Instant::now(),
        })
        .map_err(|_| RpcError::new(code::BUSY, "the TV is busy; try again"))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if !self.tvs.contains_key(id) {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.stop_tv(id);
        self.store.tvs.retain(|t| t.id != id);
        self.secrets.keys.remove(id);
        self.refused.remove(id);
        self.save();
        self.notifier.removed(id);
        self.health();
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_tv(&mut self, u: FromTv) {
        match u {
            FromTv::Changed(rec) => {
                if let Some(s) = self.store.tvs.iter_mut().find(|t| t.id == rec.id)
                    && *s != *rec
                {
                    *s = *rec;
                    self.save();
                }
            }
            FromTv::Key { id, key } => {
                if self.tvs.contains_key(&id) {
                    self.secrets.keys.insert(id, key);
                    self.save();
                }
            }
            FromTv::Refused { id, why } => {
                if self.tvs.contains_key(&id) {
                    match why {
                        Some(w) => self.refused.insert(id, w),
                        None => self.refused.remove(&id),
                    };
                    self.health();
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Ssdp(m) => self.heard(m),
            Event::Found { flow, found } => {
                if !matches!(
                    self.flows.get(&flow).map(|f| &f.state),
                    Some(FlowState::Searching)
                ) {
                    return;
                }
                let step = self.pick_step(&found, None);
                self.set_state(&flow, FlowState::Pick(found));
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Probed { flow, result } => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Probing)) {
                    return;
                }
                let step = match result {
                    Ok(f) => self.pair(&flow, f),
                    Err(why) => {
                        self.set_state(&flow, FlowState::Address);
                        address_step(Some(why))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Identity(result, flow, f) => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Pairing)) {
                    return;
                }
                match result {
                    Ok(id) => {
                        self.secrets.android = Some(KeptIdentity::from(&id));
                        self.identity = Some(Arc::new(id));
                        self.save();
                        let step = self.pair(&flow, f);
                        self.notifier.setup_updated(SetupStep::new(flow, step));
                    }
                    Err(why) => {
                        self.flows.remove(&flow);
                        let step = Step::error("This module's certificate cannot be made", Some(why));
                        self.notifier.setup_updated(SetupStep::new(flow, step));
                    }
                }
            }
            Event::Code { flow, result } => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Pairing)) {
                    return;
                }
                let step = match result {
                    Ok(b) => {
                        let step = code_step(&b.2, None);
                        self.set_state(&flow, FlowState::Code(b));
                        step
                    }
                    Err(why) => {
                        self.flows.remove(&flow);
                        Step::error("Pairing did not start", Some(why))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Paired { flow, result } => {
                if !matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Pairing)) {
                    return;
                }
                self.flows.remove(&flow);
                let step = match result {
                    Ok(p) => self.add(p),
                    Err(why) => Step::error("The TV was not added", Some(why)),
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// An announcement: a TV that came on or moved.
    fn heard(&mut self, m: ssdp::Message) {
        if m.kind == ssdp::Kind::ByeBye {
            return;
        }
        let host = m.location.as_deref().and_then(http::split).map(|(h, _, _)| h);
        let udn = m.udn().to_owned();
        for t in &self.store.tvs {
            let same = t.udn.as_deref() == Some(udn.as_str())
                || (host.as_deref() == Some(t.host.as_str()) && t.family != Family::Android);
            if !same {
                continue;
            }
            // A TV that is away is tried at once; one at a new address is followed.
            if let (Some(h), Some(handle)) = (&host, self.tvs.get(&t.id))
                && (!handle.connected.load(Ordering::Relaxed) || *h != t.host)
            {
                let _ = handle.tx.try_send(ToTv::Seen { host: h.clone() });
            }
        }
    }

    /// Keeps a paired TV and starts its task (again).
    fn add(&mut self, p: Paired) -> Step {
        let id = p.rec.id.clone();
        let again = self.store.tvs.iter().any(|t| t.id == id);
        if !again && self.store.tvs.len() >= MAX_TVS {
            return Step::error(
                "No more TVs",
                Some(format!("This module serves at most {MAX_TVS} TVs.")),
            );
        }
        self.stop_tv(&id);
        let mut rec = p.rec;
        if let Some(old) = self.store.tvs.iter().find(|t| t.id == id) {
            // Kept from before: what it learned that pairing does not.
            for m in &old.macs {
                if !rec.macs.contains(m) {
                    rec.macs.push(m.clone());
                }
            }
            if rec.apps.is_empty() {
                rec.apps = old.apps.clone();
            }
        }
        self.store.tvs.retain(|t| t.id != id);
        self.store.tvs.push(rec.clone());
        match p.key {
            Some(k) => self.secrets.keys.insert(id.clone(), k),
            None => self.secrets.keys.remove(&id),
        };
        self.refused.remove(&id);
        self.save();
        let title = if p.name.is_empty() {
            rec.family.title().to_owned()
        } else {
            p.name.clone()
        };
        let suggested = (!again).then_some(p.name).filter(|n| !n.is_empty());
        tracing::info!("added {id} at {}", rec.host);
        self.spawn(rec, suggested);
        self.health();
        if again {
            Step::done(
                format!("{title} is added again"),
                Some("It is connected with what it said now.".into()),
            )
        } else {
            Step::done(
                format!("Added {title}"),
                Some("Its power, volume, apps and remote appear in a moment.".into()),
            )
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let here = if self
                    .store
                    .tvs
                    .iter()
                    .any(|t| t.host == f.host && t.family == f.family)
                {
                    ", already added"
                } else {
                    ""
                };
                let model = if f.model.is_empty() || f.model == f.name {
                    String::new()
                } else {
                    format!(", {}", f.model)
                };
                Choice::new(f.key(), f.title()).text(format!("{}{model}, {}{here}", f.family.title(), f.host))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a TV that was not found"));
        let text = text.map(str::to_owned).unwrap_or_else(|| match found.len() {
            0 => {
                "No TV answered on this network. A TV that is off is not found: turn it on first.".to_owned()
            }
            1 => "One TV answered.".to_owned(),
            n => format!("{n} TVs answered."),
        });
        Step::choice("Which TV?", Some(text), choices)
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
                Step::error("The list of TVs cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let (tx, opts, flow) = (self.events_tx.clone(), self.opts.clone(), flow_id.clone());
        tokio::spawn(async move {
            let found = search(opts).await;
            let _ = tx.send(Event::Found { flow, found }).await;
        });
        Ok(SetupStep::new(
            flow_id,
            waiting("Looking for TVs", "Asking the network for a few seconds.".into()),
        ))
    }

    /// Starts pairing with a TV: the next step says what the person does.
    fn pair(&mut self, flow: &str, f: Found) -> Step {
        let tx = self.events_tx.clone();
        let opts = self.opts.clone();
        let flow_id = flow.to_owned();
        self.set_state(flow, FlowState::Pairing);
        match f.family {
            Family::WebOs => {
                let text = format!(
                    "{} shows a request to allow HomeSM: accept it with the TV's remote.",
                    f.title()
                );
                tokio::spawn(async move {
                    let result = pair_lg(f, opts).await;
                    let _ = tx
                        .send(Event::Paired {
                            flow: flow_id,
                            result,
                        })
                        .await;
                });
                waiting("Accept on the TV", text)
            }
            Family::Samsung => {
                let text = format!(
                    "{} asks whether to allow HomeSM: choose Allow with the TV's remote.",
                    f.title()
                );
                tokio::spawn(async move {
                    let result = pair_samsung(f, opts).await;
                    let _ = tx
                        .send(Event::Paired {
                            flow: flow_id,
                            result,
                        })
                        .await;
                });
                waiting("Allow on the TV", text)
            }
            Family::Android => match self.identity.clone() {
                None => {
                    tokio::spawn(async move {
                        let r = tokio::task::spawn_blocking(|| identity::generate(CLIENT_NAME))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        let _ = tx.send(Event::Identity(r, flow_id, f)).await;
                    });
                    waiting(
                        "Getting ready",
                        "Making this module's certificate for Android TVs, once.".into(),
                    )
                }
                Some(id) => {
                    let text = format!("Asking {} to show a code.", f.title());
                    tokio::spawn(async move {
                        let r =
                            android::Pairing::start(&f.host, opts.android.pairing, &id, CLIENT_NAME).await;
                        let result = r.map(|(p, i)| Box::new((p, i, f)));
                        let _ = tx
                            .send(Event::Code {
                                flow: flow_id,
                                result,
                            })
                            .await;
                    });
                    waiting("Connecting", text)
                }
            },
        }
    }

    fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.remove(&flow_id) else {
            let _ = reply.send(Ok(SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            )));
            return;
        };
        // Back in its place; each state below replaces it or ends it.
        let state = flow.state;
        self.flows.insert(
            flow_id.clone(),
            Flow {
                at: Instant::now(),
                state: FlowState::Searching,
            },
        );
        let step = match state {
            FlowState::Searching => waiting("Looking for TVs", "Still looking.".into()),
            FlowState::Probing => {
                self.set_state(&flow_id, FlowState::Probing);
                waiting("Connecting", "Still asking at that address.".into())
            }
            FlowState::Pairing => {
                self.set_state(&flow_id, FlowState::Pairing);
                waiting("Pairing", "Still waiting for the TV.".into())
            }
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found.iter().find(|f| f.key() == c).cloned() {
                    Some(f) => self.pair(&flow_id, f),
                    None => {
                        let step = self.pick_step(&found, Some("Pick one of the list."));
                        self.set_state(&flow_id, FlowState::Pick(found));
                        step
                    }
                },
                None => {
                    let step = self.pick_step(&found, Some("Pick one of the list."));
                    self.set_state(&flow_id, FlowState::Pick(found));
                    step
                }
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
                    None => {
                        self.set_state(&flow_id, FlowState::Address);
                        address_step(Some("An address such as 192.168.1.30 is needed.".into()))
                    }
                    Some(host) => {
                        self.set_state(&flow_id, FlowState::Probing);
                        let (tx, opts, flow) = (self.events_tx.clone(), self.opts.clone(), flow_id.clone());
                        let text = format!("Asking at {host}.");
                        tokio::spawn(async move {
                            let result = probe(host, opts).await;
                            let _ = tx.send(Event::Probed { flow, result }).await;
                        });
                        waiting("Connecting", text)
                    }
                }
            }
            FlowState::Code(b) => {
                let code = p
                    .input
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match b.0.check(&code) {
                    Err(android::CodeError::Form) => {
                        let step = code_step(&b.2, Some("The code has six letters (A to F) and digits."));
                        self.set_state(&flow_id, FlowState::Code(b));
                        step
                    }
                    Err(android::CodeError::Mismatch) => {
                        let step = code_step(
                            &b.2,
                            Some("This is not the code the TV shows: check it, and type it again."),
                        );
                        self.set_state(&flow_id, FlowState::Code(b));
                        step
                    }
                    Ok(secret) => match self.identity.clone() {
                        None => {
                            self.flows.remove(&flow_id);
                            Step::error("This module's certificate is not kept", None)
                        }
                        Some(id) => {
                            self.set_state(&flow_id, FlowState::Pairing);
                            let (pairing, pi, f) = *b;
                            let (tx, opts, flow) =
                                (self.events_tx.clone(), self.opts.clone(), flow_id.clone());
                            tokio::spawn(async move {
                                let result = tokio::time::timeout(
                                    CODE_WAIT,
                                    pair_android(pairing, secret, pi, f, id, opts),
                                )
                                .await
                                .unwrap_or_else(|_| Err("The TV did not answer in time.".into()));
                                let _ = tx.send(Event::Paired { flow, result }).await;
                            });
                            waiting("Pairing", "Sending the code to the TV.".into())
                        }
                    },
                }
            }
        };
        if matches!(
            step.kind,
            homesm_protocol::StepKind::Done | homesm_protocol::StepKind::Error
        ) {
            self.flows.remove(&flow_id);
        }
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }
}

/// What the tests' fake TVs use of this module: the Android TV pairing
/// secret and the RSA key of a certificate.
#[doc(hidden)]
pub mod testing {
    pub use crate::android::secret;

    pub fn rsa_key(cert: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        crate::der::cert_info(cert)?.rsa
    }
}

impl Drop for Module {
    /// The listener and the TVs' tasks end with the module.
    fn drop(&mut self) {
        if let Some(l) = self.listener.take() {
            l.abort();
        }
        for h in self.tvs.values() {
            h.task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "tv");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn options_are_read() {
        let o = Options::parse(&[
            "--webos-ports".into(),
            "13000,13001".into(),
            "--android-ports".into(),
            "16466, 16467".into(),
            "--wol-to".into(),
            "127.0.0.1:9999".into(),
            "--samsung-read-ms".into(),
            "50".into(),
        ]);
        assert_eq!((o.webos.plain, o.webos.tls), (13000, 13001));
        assert_eq!((o.android.remote, o.android.pairing), (16466, 16467));
        assert_eq!(o.samsung.rest, 8001);
        assert_eq!(o.wol_to.port(), 9999);
        assert_eq!(o.samsung_every, SAMSUNG_EVERY, "too short is ignored");
        let d = Options::parse(&[]);
        assert_eq!(d.wol_to, wol::BROADCAST);
        assert_eq!(d.ssdp_port, 1900);
    }

    #[test]
    fn ids() {
        assert_eq!(
            tv_id(Family::WebOs, &["a8:23:7f:12:34:56".into()], "x"),
            "lg_a8237f123456"
        );
        assert_eq!(tv_id(Family::Samsung, &[], "uuid:2B0D-1C"), "samsung_uuid2b0d1c");
    }

    #[test]
    fn an_android_tv_is_picked_from_its_answer() {
        let p = mdns::build::answer(
            ANDROID_SERVICE,
            "Living room TV",
            6466,
            &["bt=F4:F5:D8:B2:A9:14"],
            [192, 168, 1, 40],
        );
        let a = mdns::parse(&p, &[ANDROID_SERVICE]).unwrap();
        let (key, f) = pick_android(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40)), &a).unwrap();
        assert_eq!(key, "android_192.168.1.40");
        assert_eq!(f.name, "Living room TV");
    }
}
