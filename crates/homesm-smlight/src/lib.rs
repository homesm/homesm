//! homesm-smlight: the SMLIGHT devices module (id `smlight`).
//!
//! SLZB devices are reached through SLZB-OS's API v3: each gets a task that
//! keeps its WebSocket open, merges what the device pushes and sends
//! readings for it, and sends commands and firmware updates over HTTP. A
//! device whose SLZB-OS has no API v3 is shown with `firmware_required` and
//! not used. Devices are found with an mDNS question or added by address,
//! and kept in `devices.json` under ids made from their hardware addresses
//! (`docs/modules/smlight.md`).

#[cfg(test)]
mod broken_tests;
mod checks;
mod http;
mod mdns;
mod slzb;
mod smhub;
mod store;
mod tls;
mod updates;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use homesm_modkit::https::{Client, Get};
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Choice, FirmwareCheckParams, FirmwareRequired, Health, HealthState, ModuleInfo, OpState, Operation,
    OperationKind, OperationStartParams, RpcError, SetupFlow, SetupStartParams, SetupStep, SetupStepParams,
    Step, code, connects, offer, purpose,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::http::Target;
use crate::mdns::Heard;
use crate::slzb::model::{self as slzb_model, Resources, Seen};
use crate::slzb::sign::{self, Key, Refused};
use crate::slzb::{Facts, FromSlzb, Slzb, Status, ToSlzb};
use crate::smhub::setup::{self as hub_setup, FoundHub, Given};
use crate::smhub::{FromHub, Hub, ToHub};
use crate::store::{Kind, Store, Stored, Token};
use crate::updates::Offer;

/// SLZB devices at most.
const MAX_SLZB: usize = 32;
/// SMHUBs at most.
const MAX_SMHUB: usize = 8;
/// The SMHUB API 2.0 of the hub HomeSM runs on (`--this-hub`).
pub const THIS_HUB: &str = "127.0.0.1:8000";
/// Commands and requests queued for one device's task, at most.
const DEVICE_QUEUE: usize = 16;
/// Notes from the devices' tasks and searches to the module, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for devices that went missing, at most this often.
const SEARCH_EVERY: Duration = Duration::from_secs(300);
/// Devices asked at once after a search.
const PROBES_AT_ONCE: usize = 8;
/// How long the `reconnect` conversation waits for the device before it asks.
const RECONNECT_WAIT: Duration = Duration::from_secs(20);
/// A list from the update server: its size and time, at most.
const LIST_LIMIT: usize = 256 * 1024;
const LIST_TIME: Duration = Duration::from_secs(10);
/// Where SMLIGHT's update lists are (`--updates`).
pub const UPDATE_SERVER: &str = "https://updates.smlight.tech/services/api/slzb-06x-ota.php";
const UPDATE_HOST: &str = "updates.smlight.tech";

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("smlight", "SMLIGHT devices", env!("CARGO_PKG_VERSION"))
        .offers(&[offer::SETUP, offer::REMOVE, offer::FIRMWARE])
        .setup(vec![
            SetupFlow::new("add", "Add an SLZB device or an SMHUB").purpose(purpose::ADD),
            SetupFlow::new("reconnect", "Reconnect an SMLIGHT device").purpose(purpose::RECONNECT),
        ])
        .connects(&[connects::LAN])
        .brands(&["SMLIGHT", "SLZB", "SMHUB"])
}

/// How the module is started: the defaults, or stand-ins for tests.
#[derive(Debug, Clone)]
struct Options {
    discovery: Duration,
    /// Where mDNS questions go (`--mdns`): the group, or a stand-in.
    mdns: SocketAddr,
    /// SMLIGHT's update lists (`--updates`).
    updates: String,
    /// The port of an SLZB's web page (`--slzb-port`): 80, or a stand-in.
    slzb_port: u16,
    /// Where this machine answers the SMHUB API 2.0 when it is an SMHUB.
    this_hub: String,
    /// The port another SMHUB is asked on (`--smhub-port`): 443, or a stand-in.
    smhub_port: u16,
}

impl Options {
    fn from(rest: &[String]) -> Options {
        let value = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        Options {
            discovery: value("--discovery-ms")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(DISCOVERY),
            mdns: value("--mdns")
                .and_then(|v| v.parse().ok())
                .unwrap_or(homesm_modkit::mdns::GROUP),
            updates: value("--updates").unwrap_or_else(|| UPDATE_SERVER.to_owned()),
            slzb_port: value("--slzb-port").and_then(|v| v.parse().ok()).unwrap_or(80),
            this_hub: value("--this-hub").unwrap_or_else(|| THIS_HUB.to_owned()),
            smhub_port: value("--smhub-port").and_then(|v| v.parse().ok()).unwrap_or(443),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("smlight");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::from(&args.rest);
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

/// An SLZB device someone can pick: where it answered and what it said.
#[derive(Debug, Clone)]
struct FoundSlzb {
    host: String,
    mac: Option<String>,
    seen: Seen,
    /// It asks for its web password.
    password: bool,
    required: Option<FirmwareRequired>,
}

impl FoundSlzb {
    fn id(&self) -> String {
        match &self.mac {
            Some(m) => slzb_model::device_id(m),
            None => format!("slzb@{}", self.host),
        }
    }
    fn title(&self) -> String {
        [&self.seen.name, &self.seen.model]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "SLZB device".into())
    }
    /// "SLZB-Ultima3 · 192.168.1.13 · SLZB-OS v3.4.5"
    fn line(&self) -> String {
        let mut parts = Vec::new();
        if !self.seen.model.is_empty() {
            parts.push(self.seen.model.clone());
        }
        parts.push(http::host_of(&http::authority(&self.host, 80)).to_owned());
        if !self.seen.fw.is_empty() {
            parts.push(format!("SLZB-OS {}", self.seen.fw));
        }
        parts.join(" · ")
    }
}

/// What a search or an address found.
#[derive(Debug, Clone)]
enum Found {
    Slzb(FoundSlzb),
    Hub(FoundHub),
}

impl Found {
    fn id(&self) -> String {
        match self {
            Found::Slzb(s) => s.id(),
            Found::Hub(h) => h.id(),
        }
    }
}

type Probe = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Found>> + Send>>;

/// A hub candidate: its addresses in turn, the one it answered from first.
async fn probe_candidate(addresses: Vec<String>, port: u16) -> Option<Found> {
    for a in addresses {
        let host = if port == 443 { a } else { format!("{a}:{port}") };
        if let Some(h) = hub_setup::probe(&host, false).await {
            return Some(Found::Hub(h));
        }
    }
    None
}

/// Reads what an SLZB device with API v3 is. `None`: no SLZB with API v3
/// answers there.
async fn probe_v3(host: &str, mac: Option<String>) -> Option<FoundSlzb> {
    let t = Target::Plain(http::authority(host, 80));
    let sign::Health::V3(fw) = sign::health(&t).await.ok()? else {
        return None;
    };
    let a = sign::auth(&t, None).await.ok()?;
    let password = a.enabled && !a.signed_in;
    let mut found = FoundSlzb {
        host: host.to_owned(),
        mac,
        seen: Seen {
            fw,
            ..Default::default()
        },
        password,
        required: None,
    };
    if !password {
        read_into(&t, None, &mut found).await;
    }
    Some(found)
}

/// Fills in what `system` and `network` say.
async fn read_into(t: &Target, cookie: Option<&str>, f: &mut FoundSlzb) {
    let mut res = Resources::default();
    for name in ["system", "network"] {
        let mut call = http::Call::get(format!("/api/v3/{name}"), slzb::MAX_MESSAGE);
        if let Some(c) = cookie {
            call = call.header("cookie", format!("{}={c}", sign::COOKIE));
        }
        if let Ok(a) = http::send(t, &call).await
            && a.ok()
            && let Some(v) = a.json()
        {
            res.set(name, v);
        }
    }
    if res.has("system") {
        f.seen = res.seen();
    }
    if f.mac.is_none() {
        f.mac = res.chip_mac();
    }
}

/// Reads an SLZB-OS without API v3 the old ways. `announced`: the device
/// announced itself as an SLZB device, so it is one even when nothing can
/// be read.
async fn probe_legacy(host: &str, mac: Option<String>, announced: bool) -> Option<FoundSlzb> {
    let t = Target::Plain(http::authority(host, 80));
    let l = match sign::legacy(&t).await {
        Some(l) => l,
        None if announced => sign::Legacy::default(),
        None => return None,
    };
    Some(FoundSlzb {
        host: host.to_owned(),
        mac: mac.or(l.mac),
        seen: Seen {
            model: l.model.clone().unwrap_or_default(),
            name: l.name.clone().unwrap_or_default(),
            fw: l.installed.clone().unwrap_or_default(),
            ..Default::default()
        },
        password: false,
        required: Some(
            FirmwareRequired::new(updates::SLZB_MINIMUM)
                .installed(l.installed)
                .name(l.name)
                .model(l.model),
        ),
    })
}

/// An SLZB device that announced itself: API v3, else the old ways.
async fn probe_announced(host: String, mac: Option<String>) -> Option<Found> {
    // One that does not answer at all is not listed.
    let t = Target::Plain(http::authority(&host, 80));
    match sign::health(&t).await {
        Err(_) => None,
        Ok(sign::Health::V3(_)) => probe_v3(&host, mac).await.map(Found::Slzb),
        Ok(sign::Health::Not) => probe_legacy(&host, mac, true).await.map(Found::Slzb),
    }
}

/// Finds devices with mDNS and asks each what it is, a few at once.
async fn search(opts: Options) -> Vec<Found> {
    let heard = mdns::discover(opts.mdns, opts.discovery).await;
    let port = opts.slzb_port;
    let probes = heard.into_iter().map(|h| match h {
        Heard::Slzb { host, mac } => {
            let host = if port == 80 {
                host
            } else {
                format!("{host}:{port}")
            };
            Box::pin(probe_announced(host, mac)) as Probe
        }
        Heard::Hub { addresses } => Box::pin(probe_candidate(addresses, opts.smhub_port)) as Probe,
    });
    let (this, mut found): (Option<FoundHub>, Vec<Found>) = tokio::join!(
        hub_setup::probe(&opts.this_hub, true),
        futures_util::stream::iter(probes)
            .buffer_unordered(PROBES_AT_ONCE)
            .filter_map(|f| async move { f })
            .collect::<Vec<Found>>()
    );
    // The hub HomeSM runs on is listed first, as "This hub", and once.
    if let Some(h) = this {
        found.insert(0, Found::Hub(h));
    }
    let mut seen = HashSet::new();
    found.into_iter().filter(|f| seen.insert(f.id())).collect()
}

/// An address a person typed: an SLZB device with API v3, else an SMHUB
/// with the SMHUB API 2.0, else an SLZB on older firmware.
async fn probe_address(host: String) -> Result<Found, String> {
    if let Some(f) = probe_v3(&host, None).await {
        return Ok(Found::Slzb(f));
    }
    if let Some(h) = hub_setup::probe(&host, false).await {
        return Ok(Found::Hub(h));
    }
    if let Some(f) = probe_legacy(&host, None, false).await {
        return Ok(Found::Slzb(f));
    }
    Err("No SLZB device or SMHUB was found at this address.".into())
}

/// Signs in to an SLZB device once and reads what it is.
async fn sign_in(mut f: FoundSlzb, key: Key) -> Result<(FoundSlzb, Key, String), Refused> {
    let t = Target::Plain(http::authority(&f.host, 80));
    let cookie = sign::login(&t, &key).await?;
    read_into(&t, Some(&cookie), &mut f).await;
    Ok((f, key, cookie))
}

/// The firmware a check found for each SLZB device: its offers, by device id.
type CheckResult = Vec<(String, Vec<(String, Option<Offer>)>)>;

/// Reads each list a check needs once, however many devices share it.
async fn check_lists(base: String, devices: Vec<(String, Facts)>) -> (CheckResult, Vec<String>) {
    let client = Client::new(vec![UPDATE_HOST.to_owned()]);
    let mut lists: HashMap<String, Result<Value, String>> = HashMap::new();
    let mut get = async |url: String| -> Result<Value, String> {
        if let Some(r) = lists.get(&url) {
            return r.clone();
        }
        let mut g = Get::new(url.clone(), LIST_LIMIT);
        g.timeout = LIST_TIME;
        let r = match client.get(&g).await {
            Ok(a) if a.status == 200 => a.json().ok_or_else(|| "the update list is not JSON".to_owned()),
            Ok(a) => Err(format!("the update server answered HTTP {}", a.status)),
            Err(e) => Err(e),
        };
        lists.insert(url, r.clone());
        r
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for (id, f) in devices {
        let mut offers = Vec::new();
        let core = format!("{base}?type={}", if f.s3 { "ESPs3" } else { "ESP" });
        match get(core).await {
            Ok(list) => offers.push((
                id.clone(),
                updates::core_offer(&list, &f.fw, &f.channel, f.ultima),
            )),
            Err(e) => errors.push(e),
        }
        for (n, mode, fw) in &f.radios {
            let url = format!(
                "{base}?type=ZB&format=slzb&device={}&idx={}&hw={}",
                f.dev_type,
                n.saturating_sub(1),
                f.hw_rev
            );
            match get(url).await {
                Ok(list) => offers.push((
                    slzb_model::radio_id(&id, *n),
                    updates::radio_offer(&list, mode, *fw, &f.channel),
                )),
                Err(e) => errors.push(e),
            }
        }
        out.push((id, offers));
    }
    (out, errors)
}

enum Event {
    Found {
        flow: Option<String>,
        found: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Result<Found, String>,
        reply: Reply<SetupStep>,
    },
    SignedIn {
        flow: String,
        result: Result<(FoundSlzb, Key, String), Refused>,
        reply: Reply<SetupStep>,
    },
    HubSignedIn {
        flow: String,
        result: Result<(FoundHub, Token), String>,
        reply: Reply<SetupStep>,
    },
    Checked {
        op: String,
        result: CheckResult,
        errors: Vec<String>,
    },
}

#[derive(Debug, Clone)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Probing,
    /// An SLZB device asks for its password: the form, then a sign-in;
    /// with the device's id in a `reconnect` conversation.
    Password(Box<FoundSlzb>, Option<String>),
    SigningIn(Box<FoundSlzb>, Option<String>),
    /// Added: waiting for its first connection.
    Connecting(String),
    /// Waiting for a device that does not answer.
    Reconnecting {
        id: String,
        until: Instant,
    },
    /// "Search again" or "Stop".
    ReconnectAsk(String),
    /// An SMHUB asks for sign-in: the form, then a sign-in; with the
    /// hub's id in a `reconnect` conversation.
    HubSignIn(Box<FoundHub>, Option<String>),
    HubSigningIn(Box<FoundHub>, Option<String>),
    /// A hub shows another certificate: trust it, or stop.
    Trust {
        id: String,
        pin: String,
    },
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle<T> {
    tx: mpsc::Sender<T>,
    task: JoinHandle<()>,
}

/// Checks waiting for the one that runs, at most.
const MAX_CHECKS: usize = 16;

/// A firmware check that runs: the checks it answers, the devices it looks
/// up, the parts still out and what came back.
struct CheckRun {
    op: String,
    ops: Vec<String>,
    devices: Vec<String>,
    waiting: usize,
    looked: usize,
    found: usize,
    errors: Vec<String>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    store: Store,
    broken: Option<String>,
    /// At most [`MAX_SLZB`].
    slzb: HashMap<String, Handle<ToSlzb>>,
    /// At most [`MAX_SMHUB`].
    hubs: HashMap<String, Handle<ToHub>>,
    hub_tx: mpsc::Sender<FromHub>,
    hub_rx: mpsc::Receiver<FromHub>,
    facts: HashMap<String, Facts>,
    statuses: HashMap<String, Status>,
    from_tx: mpsc::Sender<FromSlzb>,
    from_rx: mpsc::Receiver<FromSlzb>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Devices that went missing since the last search; at most the devices.
    lost: HashSet<String>,
    last_search: Option<Instant>,
    /// The firmware check that runs, and those that wait for it to end
    /// (at most [`MAX_CHECKS`]): each with the devices it asks for.
    checking: Option<CheckRun>,
    queued_checks: Vec<(String, Vec<String>)>,
    /// Firmware updates by operation id: the device whose task runs it.
    installs: BTreeMap<String, String>,
    health: Option<Health>,
}

fn progress(title: &str, text: &str) -> Step {
    Step::progress(title, Some(text.into()), 0.0)
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or host name, as your router or the device's own page shows it.".into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": 253,
                    "description": "Such as 192.168.1.13 or slzb-06.local"
                }
            }
        }),
    )
}

fn password_step(name: &str, text: Option<String>) -> Step {
    Step::form(
        format!("{name} asks for its password"),
        Some(text.unwrap_or_else(|| {
            "The user name and password of the device's web page. HomeSM keeps neither: only a key \
             made from them, to sign in again."
                .into()
        })),
        json!({
            "type": "object",
            "required": ["user", "password"],
            "order": ["user", "password"],
            "properties": {
                "user": {"type": "string", "title": "User name", "minLength": 1, "maxLength": sign::MAX_USER, "default": "admin"},
                "password": {"type": "string", "title": "Password", "format": "password", "minLength": 1, "maxLength": 64}
            }
        }),
    )
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`, or a single
/// text field.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    for k in ["choice", "id", "value"] {
        if let Some(s) = input.get(k).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    let mut texts = input.values().filter_map(Value::as_str);
    match (texts.next(), texts.next()) {
        (Some(s), None) => Some(s.to_owned()),
        _ => None,
    }
}

/// The SLZB device or SMHUB a radio's device belongs to, or the device itself.
fn owner(id: &str) -> &str {
    match id.rsplit_once("_r") {
        Some((main, n))
            if (main.starts_with("slzb_") || main.starts_with("smhub_"))
                && n.parse::<u8>().is_ok_and(|n| (1..=3).contains(&n)) =>
        {
            main
        }
        _ => id,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (from_tx, from_rx) = mpsc::channel(EVENTS);
        let (hub_tx, hub_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            opts,
            store,
            broken,
            slzb: HashMap::new(),
            hubs: HashMap::new(),
            hub_tx,
            hub_rx,
            facts: HashMap::new(),
            statuses: HashMap::new(),
            from_tx,
            from_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            lost: HashSet::new(),
            last_search: None,
            checking: None,
            queued_checks: Vec::new(),
            installs: BTreeMap::new(),
            health: None,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for s in self.store.devices.clone() {
            match s.kind {
                Kind::Slzb => self.spawn_slzb(&s, None),
                Kind::Smhub => self.spawn_hub(&s),
            }
        }
        tracing::info!("{} SLZB devices, {} SMHUBs", self.slzb.len(), self.hubs.len());
        self.report_health();
    }

    fn spawn_slzb(&mut self, s: &Stored, cookie: Option<String>) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let task = Slzb::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            s.slzb.clone().unwrap_or_default(),
            s.key.clone(),
            cookie,
            self.notifier.clone(),
            self.from_tx.clone(),
        );
        let task = tokio::spawn(task.run(rx));
        self.statuses.insert(s.id.clone(), Status::Starting);
        self.slzb.insert(s.id.clone(), Handle { tx, task });
    }

    fn spawn_hub(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(DEVICE_QUEUE);
        let task = Hub::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            s.this_hub,
            s.pin.clone(),
            s.token.clone(),
            s.smhub.clone().unwrap_or_default(),
            self.notifier.clone(),
            self.hub_tx.clone(),
        );
        let task = tokio::spawn(task.run(rx));
        self.statuses.insert(s.id.clone(), Status::Starting);
        self.hubs.insert(s.id.clone(), Handle { tx, task });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    /// The name a device carries, for the health and the steps.
    fn name_of(&self, id: &str) -> String {
        let s = self.store.devices.iter().find(|d| d.id == id);
        if let Some(h) = s.and_then(|s| s.smhub.as_ref()) {
            return [&h.hostname, &h.product]
                .into_iter()
                .find(|x| !x.is_empty())
                .cloned()
                .unwrap_or_else(|| "The SMHUB".into());
        }
        let seen = s.and_then(|s| s.slzb.as_ref());
        match seen {
            Some(seen) if !seen.name.is_empty() => seen.name.clone(),
            Some(seen) if !seen.model.is_empty() => seen.model.clone(),
            _ => "The SLZB device".into(),
        }
    }

    fn report_health(&mut self) {
        let h = match &self.broken {
            Some(why) => Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module")),
            None => {
                let mut problems = Vec::new();
                let mut ids: Vec<&String> = self.statuses.keys().collect();
                ids.sort();
                for id in ids {
                    let why = match &self.statuses[id] {
                        Status::Starting | Status::Watching => continue,
                        Status::SessionsTaken => format!(
                            "The web page of {} is open in two places; HomeSM watches it again when one closes.",
                            self.name_of(id)
                        ),
                        Status::NoAnswer(w) => format!("{} does not answer ({w}).", self.name_of(id)),
                        Status::SignIn(w) => format!("{}: {w}; reconnect it to sign in.", self.name_of(id)),
                        Status::Certificate(_) => format!(
                            "{} shows another certificate than the one it had when it was added; reconnect it to trust the new one.",
                            self.name_of(id)
                        ),
                        Status::TooOld(v) => format!(
                            "{} runs {}; HomeSM works with it from SLZB-OS {} on.",
                            self.name_of(id),
                            v.as_deref().unwrap_or("an older SLZB-OS"),
                            updates::SLZB_MINIMUM
                        ),
                    };
                    problems.push(why);
                }
                if problems.is_empty() {
                    let slzb = match self.slzb.len() {
                        0 => None,
                        1 => Some("1 SLZB device".to_owned()),
                        n => Some(format!("{n} SLZB devices")),
                    };
                    let hubs = match self.hubs.len() {
                        0 => None,
                        1 => Some("1 SMHUB".to_owned()),
                        n => Some(format!("{n} SMHUBs")),
                    };
                    let text = match (slzb, hubs) {
                        (None, None) => "No SLZB device or SMHUB added yet.".to_owned(),
                        (Some(a), None) | (None, Some(a)) => format!("{a} watched."),
                        (Some(a), Some(b)) => format!("{a} and {b} watched."),
                    };
                    Health::ok().detail(text)
                } else {
                    Health::new(HealthState::Degraded).detail(problems.join(" "))
                }
            }
        };
        if self.health.as_ref() != Some(&h) {
            self.health = Some(h.clone());
            self.notifier.health(h);
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let flow_due = self
                .flows
                .values()
                .filter_map(|f| match f.state {
                    FlowState::Reconnecting { until, .. } => Some(until),
                    _ => None,
                })
                .min();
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
                Some(e) = self.hub_rx.recv() => self.on_hub(e),
                Some(e) = self.events_rx.recv() => self.event(e),
                _ = sleep_opt(flow_due) => self.flows_due(),
            }
        }
        for h in self.slzb.values() {
            let _ = h.tx.try_send(ToSlzb::Stop);
        }
        for h in self.hubs.values() {
            let _ = h.tx.try_send(ToHub::Stop);
        }
        for (_, h) in self.slzb.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        for (_, h) in self.hubs.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        tracing::info!("stopped");
    }

    fn unknown(id: &str) -> RpcError {
        RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}"))
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let main = owner(&params.device).to_owned();
                if let Some(h) = self.hubs.get(&main) {
                    if let Err(e) = h.tx.try_send(ToHub::Command { params, reply })
                        && let ToHub::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the hub is busy")));
                    }
                } else if let Some(h) = self.slzb.get(&main) {
                    if let Err(e) = h.tx.try_send(ToSlzb::Command { params, reply })
                        && let ToSlzb::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the device is busy")));
                    }
                } else {
                    let _ = reply.send(Err(Self::unknown(&params.device)));
                }
            }
            Request::OperationStart { params, reply } => self.operation_start(params, reply),
            Request::OperationCancel { op, reply } => {
                let id = self.installs.get(&op).cloned().unwrap_or_default();
                if let Some(h) = self.hubs.get(&id) {
                    if let Err(e) = h.tx.try_send(ToHub::Cancel { op, reply })
                        && let ToHub::Cancel { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the hub is busy")));
                    }
                } else if let Some(h) = self.slzb.get(&id) {
                    if let Err(e) = h.tx.try_send(ToSlzb::Cancel { op, reply })
                        && let ToSlzb::Cancel { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the device is busy")));
                    }
                } else {
                    let _ = reply.send(Ok(()));
                }
            }
            Request::FirmwareCheck { params, reply } => {
                let _ = reply.send(self.firmware_check(params));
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

    fn operation_start(&mut self, params: OperationStartParams, reply: Reply<()>) {
        if params.kind != OperationKind::FirmwareUpdate {
            let _ = reply.send(Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "this module's only long operation is a firmware update",
            )));
            return;
        }
        let Some(device) = params.device.clone() else {
            let _ = reply.send(Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "a firmware update names its device",
            )));
            return;
        };
        let main = owner(&device).to_owned();
        if !self.slzb.contains_key(&main) && !self.hubs.contains_key(&main) {
            let _ = reply.send(Err(Self::unknown(&device)));
            return;
        }
        self.installs.insert(params.op.clone(), main.clone());
        // The ended ones are forgotten; the protocol's limit of operations bounds the rest.
        while self.installs.len() > 64 {
            self.installs.pop_first();
        }
        if let Some(h) = self.hubs.get(&main) {
            if let Err(e) = h.tx.try_send(ToHub::Install { params, reply })
                && let ToHub::Install { reply, .. } = e.into_inner()
            {
                let _ = reply.send(Err(RpcError::new(code::BUSY, "the hub is busy")));
            }
            return;
        }
        let Some(h) = self.slzb.get(&main) else {
            return;
        };
        if let Err(e) = h.tx.try_send(ToSlzb::Install { params, reply })
            && let ToSlzb::Install { reply, .. } = e.into_inner()
        {
            let _ = reply.send(Err(RpcError::new(code::BUSY, "the device is busy")));
        }
    }

    fn firmware_check(&mut self, p: FirmwareCheckParams) -> Result<(), RpcError> {
        let ids: Vec<String> = match &p.device {
            Some(d) => {
                let main = owner(d).to_owned();
                if !self.slzb.contains_key(&main) && !self.hubs.contains_key(&main) {
                    return Err(Self::unknown(d));
                }
                vec![main]
            }
            None => {
                let mut v: Vec<String> = self.slzb.keys().chain(self.hubs.keys()).cloned().collect();
                v.sort();
                v
            }
        };
        // A check that asks for nothing the running one does not look up
        // joins it; another waits for it to end.
        if let Some(run) = self.checking.as_mut() {
            if ids.iter().all(|i| run.devices.contains(i)) {
                run.ops.push(p.op);
                return Ok(());
            }
            if self.queued_checks.len() >= MAX_CHECKS {
                return Err(RpcError::new(code::LIMIT, "too many checks for updates wait"));
            }
            self.queued_checks.push((p.op, ids));
            return Ok(());
        }
        self.start_check(vec![p.op], ids);
        Ok(())
    }

    /// Looks the devices up: each hub itself, the SLZB devices' lists
    /// together, each list once.
    fn start_check(&mut self, ops: Vec<String>, ids: Vec<String>) {
        let Some(op) = ops.first().cloned() else {
            return;
        };
        let mut waiting = 1;
        for id in &ids {
            if let Some(h) = self.hubs.get(id)
                && h.tx.try_send(ToHub::Check { op: op.clone() }).is_ok()
            {
                waiting += 1;
            }
        }
        let devices: Vec<(String, Facts)> = ids
            .iter()
            .filter_map(|id| self.facts.get(id).cloned().map(|f| (id.clone(), f)))
            .collect();
        self.checking = Some(CheckRun {
            op: op.clone(),
            ops,
            devices: ids,
            waiting,
            looked: 0,
            found: 0,
            errors: Vec::new(),
        });
        let tx = self.events_tx.clone();
        let base = self.opts.updates.clone();
        tokio::spawn(async move {
            let (result, errors) = check_lists(base, devices).await;
            let _ = tx.send(Event::Checked { op, result, errors }).await;
        });
    }

    fn checked(&mut self, op: String, result: CheckResult, errors: Vec<String>) {
        let at = homesm_base::time::now_ms();
        let mut looked = 0;
        let mut found = 0;
        for (id, offers) in result {
            if offers.is_empty() {
                continue;
            }
            looked += 1 + offers.iter().filter(|(d, _)| *d != id).count();
            found += offers.iter().filter(|(_, o)| o.is_some()).count();
            if let Some(h) = self.slzb.get(&id) {
                let _ = h.tx.try_send(ToSlzb::Checked { at, offers });
            }
        }
        self.part_checked(
            &op,
            looked,
            found,
            errors
                .first()
                .map(|e| format!("SMLIGHT's update server could not be reached: {e}.")),
        );
    }

    /// One part of a check came back; the check ends with the last.
    fn part_checked(&mut self, op: &str, looked: usize, found: usize, error: Option<String>) {
        let Some(run) = self.checking.as_mut().filter(|r| r.op == op) else {
            return;
        };
        run.waiting = run.waiting.saturating_sub(1);
        run.looked += looked;
        run.found += found;
        if let Some(e) = error {
            run.errors.push(e);
        }
        if run.waiting > 0 {
            return;
        }
        let Some(run) = self.checking.take() else {
            return;
        };
        let (looked, found, errors) = (run.looked, run.found, run.errors);
        for op in &run.ops {
            let update = if looked == 0 && !errors.is_empty() {
                Operation::new(op, OpState::Failed).error(errors[0].clone())
            } else {
                let text = match (looked, found) {
                    (0, _) => "No device could be looked up: none answers now.".to_owned(),
                    (1, 0) => "1 device looked up; it is up to date.".to_owned(),
                    (n, 0) => format!("{n} devices looked up; all are up to date."),
                    (n, 1) => format!("{n} devices looked up; 1 update found."),
                    (n, f) => format!("{n} devices looked up; {f} updates found."),
                };
                Operation::new(op, OpState::Done).evidence(text)
            };
            self.notifier.operation(update);
        }
        // The checks that waited run together.
        if !self.queued_checks.is_empty() {
            let mut ops = Vec::new();
            let mut ids: Vec<String> = Vec::new();
            for (op, devices) in self.queued_checks.drain(..) {
                ops.push(op);
                for d in devices {
                    if !ids.contains(&d) {
                        ids.push(d);
                    }
                }
            }
            self.start_check(ops, ids);
        }
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if owner(id) != id {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "a radio is part of its device: remove the device",
            ));
        }
        if let Some(h) = self.hubs.remove(id) {
            let radios: Vec<String> = self
                .store
                .devices
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| d.smhub.as_ref())
                .map(|s| {
                    s.radios
                        .iter()
                        .map(|r| crate::smhub::model::radio_id(id, r.index))
                        .collect()
                })
                .unwrap_or_default();
            // The hub refuses a token the management of tokens: the module's
            // stays in the hub's list, where a person revokes it.
            let _ = h.tx.try_send(ToHub::Stop);
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), h.task).await;
            });
            self.forget(id, &radios);
            return Ok(());
        }
        let h = self.slzb.remove(id).ok_or_else(|| Self::unknown(id))?;
        let radios: Vec<String> = self
            .store
            .devices
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.slzb.as_ref())
            .map(|s| {
                s.radios
                    .iter()
                    .map(|r| slzb_model::radio_id(id, r.number()))
                    .collect()
            })
            .unwrap_or_default();
        // It signs out of the device, then stops; given up after a few seconds.
        let (done_tx, done_rx) = oneshot::channel();
        if h.tx.try_send(ToSlzb::Remove(done_tx)).is_err() {
            h.task.abort();
        } else {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(4), done_rx).await;
                h.task.abort();
            });
        }
        self.forget(id, &radios);
        Ok(())
    }

    fn forget(&mut self, id: &str, radios: &[String]) {
        self.store.devices.retain(|d| d.id != id);
        self.statuses.remove(id);
        self.facts.remove(id);
        self.save();
        for r in radios {
            self.notifier.removed(r);
        }
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        self.report_health();
    }

    fn on_hub(&mut self, e: FromHub) {
        match e {
            FromHub::Seen { id, host, seen } => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && (s.smhub.as_ref() != Some(&*seen) || s.host != host)
                {
                    s.smhub = Some(*seen);
                    s.host = host;
                    self.save();
                }
            }
            FromHub::Status { id, status } => {
                self.statuses.insert(id.clone(), status.clone());
                self.report_health();
                self.status_for_flows(&id, &status);
            }
            FromHub::Checked {
                op,
                looked,
                found,
                error,
            } => self.part_checked(&op, looked, found, error),
            FromHub::Lost { id } => self.on_device(FromSlzb::Lost { id }),
        }
    }

    fn on_device(&mut self, e: FromSlzb) {
        match e {
            FromSlzb::Seen { id, host, seen } => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                    && (s.slzb.as_ref() != Some(&seen) || s.host != host)
                {
                    s.slzb = Some(seen);
                    s.host = host;
                    self.save();
                }
            }
            FromSlzb::Facts { id, facts } => match facts {
                Some(f) => {
                    self.facts.insert(id, f);
                }
                None => {
                    self.facts.remove(&id);
                }
            },
            FromSlzb::Status { id, status } => {
                self.statuses.insert(id.clone(), status.clone());
                self.report_health();
                self.status_for_flows(&id, &status);
            }
            FromSlzb::Lost { id } => {
                self.lost.insert(id);
                let due = self.last_search.is_none_or(|t| t.elapsed() >= SEARCH_EVERY);
                if due {
                    self.last_search = Some(Instant::now());
                    let tx = self.events_tx.clone();
                    let opts = self.opts.clone();
                    tokio::spawn(async move {
                        let found = search(opts).await;
                        let _ = tx.send(Event::Found { flow: None, found }).await;
                    });
                }
            }
        }
    }

    /// A device found at an address: a device of this module that moved is
    /// told its new address.
    fn moved(&mut self, found: &[Found]) {
        let mut moved = false;
        for f in found {
            let (id, host) = match f {
                Found::Slzb(s) => (s.id(), s.host.clone()),
                // The hub HomeSM runs on stays on this machine's address.
                Found::Hub(h) if h.this_hub => continue,
                Found::Hub(h) => (h.id(), h.host.clone()),
            };
            let Some(stored) = self.store.devices.iter_mut().find(|d| d.id == id) else {
                continue;
            };
            if stored.host != host && !stored.this_hub {
                stored.host = host.clone();
                moved = true;
                if let Some(h) = self.slzb.get(&id) {
                    let _ = h.tx.try_send(ToSlzb::Host(host.clone()));
                }
                if let Some(h) = self.hubs.get(&id) {
                    let _ = h.tx.try_send(ToHub::Host(host));
                }
            }
        }
        if moved {
            self.save();
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow: None, found } => {
                let lost: Vec<Found> = found
                    .into_iter()
                    .filter(|f| self.lost.contains(&f.id()))
                    .collect();
                self.moved(&lost);
                self.lost.clear();
            }
            Event::Found {
                flow: Some(flow_id),
                found,
            } => {
                let Some(flow) = self.flows.get(&flow_id) else {
                    return;
                };
                // A hub that asks for sign-in names its id only then: one
                // added already is known by its address.
                let found: Vec<Found> = found
                    .into_iter()
                    .map(|f| match f {
                        Found::Hub(mut h) if h.mac.is_none() => {
                            h.mac = self
                                .store
                                .devices
                                .iter()
                                .find(|d| d.kind == Kind::Smhub && d.host == h.host)
                                .map(|d| d.mac.clone());
                            Found::Hub(h)
                        }
                        f => f,
                    })
                    .collect();
                match flow.state.clone() {
                    FlowState::Searching => {
                        // A device added already gets its new address if it moved.
                        let here: Vec<Found> = found
                            .iter()
                            .filter(|f| self.slzb.contains_key(&f.id()) || self.hubs.contains_key(&f.id()))
                            .cloned()
                            .collect();
                        self.moved(&here);
                        let step = self.pick_step(&found, None);
                        self.set_state(&flow_id, FlowState::Pick(found));
                        self.notifier.setup_updated(SetupStep::new(flow_id, step));
                    }
                    FlowState::Reconnecting { id, .. } => {
                        let it: Vec<Found> = found.into_iter().filter(|f| f.id() == id).collect();
                        self.moved(&it);
                    }
                    _ => {}
                }
            }
            Event::Probed { flow, result, reply } => {
                let step = match result {
                    Ok(f) => self.chosen(&flow, f),
                    Err(e) => {
                        self.set_state(&flow, FlowState::Address);
                        address_step(Some(e))
                    }
                };
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
            Event::SignedIn { flow, result, reply } => {
                let state = self.flows.get(&flow).map(|f| f.state.clone());
                let step = match (state, result) {
                    (Some(FlowState::SigningIn(_, again)), Ok((f, key, cookie))) => {
                        self.signed_in(&flow, f, key, cookie, again)
                    }
                    (Some(FlowState::SigningIn(found, again)), Err(r)) => {
                        let name = found.title();
                        self.set_state(&flow, FlowState::Password(found, again));
                        password_step(&name, Some(format!("{}. Try again.", capital(&r.words()))))
                    }
                    _ => ended(),
                };
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
            Event::HubSignedIn { flow, result, reply } => {
                let state = self.flows.get(&flow).map(|f| f.state.clone());
                let step = match (state, result) {
                    (Some(FlowState::HubSigningIn(_, again)), Ok((h, token))) => {
                        self.hub_signed_in(&flow, h, token, again)
                    }
                    (Some(FlowState::HubSigningIn(found, again)), Err(e)) => {
                        let name = found.title();
                        self.set_state(&flow, FlowState::HubSignIn(found, again));
                        hub_sign_in_step(&name, Some(format!("{e} Try again.")))
                    }
                    _ => ended(),
                };
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
            Event::Checked { op, result, errors } => self.checked(op, result, errors),
        }
    }

    /// Adds an SMHUB, or gives one here already its new address.
    fn add_hub(&mut self, flow: &str, h: FoundHub, token: Option<Token>) -> Step {
        let name = h.title();
        let Some(mac) = h.mac.clone() else {
            self.flows.remove(flow);
            return Step::error(
                "The hub's hardware address is not known",
                Some(format!(
                    "{name} did not say the address of its network cable; try again."
                )),
            );
        };
        let id = crate::smhub::model::device_id(&mac);
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            if !s.this_hub {
                s.host = h.host.clone();
            }
            if let Some(t) = &token {
                s.token = Some(t.clone());
            }
            if let Some(hd) = self.hubs.get(&id) {
                let _ = hd.tx.try_send(ToHub::Host(h.host.clone()));
                if let Some(t) = token {
                    let _ = hd.tx.try_send(ToHub::Token(t));
                }
            }
            self.save();
            self.flows.remove(flow);
            return Step::done(format!("{name} is here already"), None).device(id);
        }
        if self.hubs.len() >= MAX_SMHUB {
            self.flows.remove(flow);
            return Step::error(
                "No more SMHUBs",
                Some(format!("This module serves at most {MAX_SMHUB} SMHUBs.")),
            );
        }
        let s = Stored {
            id: id.clone(),
            kind: Kind::Smhub,
            mac,
            host: h.host.clone(),
            this_hub: h.this_hub,
            slzb: None,
            smhub: Some(h.seen.clone()),
            key: None,
            token,
            pin: if h.this_hub { None } else { h.pin.clone() },
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn_hub(&s);
        tracing::info!("added {id} at {}", h.host);
        self.set_state(flow, FlowState::Connecting(id));
        self.report_health();
        progress(&format!("Connecting to {name}"), "Opening its event connection.")
    }

    fn hub_signed_in(&mut self, flow: &str, h: FoundHub, token: Token, again: Option<String>) -> Step {
        match again {
            Some(id) => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
                    s.token = Some(token.clone());
                }
                self.save();
                if let Some(hd) = self.hubs.get(&id) {
                    let _ = hd.tx.try_send(ToHub::Token(token));
                }
                let name = self.name_of(&id);
                self.set_state(
                    flow,
                    FlowState::Reconnecting {
                        id,
                        until: Instant::now() + RECONNECT_WAIT,
                    },
                );
                progress(
                    &format!("Connecting to {name}"),
                    "Signed in; opening its event connection.",
                )
            }
            None => self.add_hub(flow, h, Some(token)),
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| match f {
                Found::Slzb(s) => {
                    let mut line = s.line();
                    if s.password {
                        line.push_str(", asks for its password");
                    }
                    if self.slzb.contains_key(&s.id()) {
                        line.push_str(", added already");
                    }
                    Choice::new(s.id(), s.title()).text(line).firmware_required(
                        s.required
                            .clone()
                            .map(|r| FirmwareRequired::new(r.version).installed(r.installed)),
                    )
                }
                Found::Hub(h) => {
                    let mut line = h.line();
                    if h.auth_required {
                        line.push_str(", asks for sign-in");
                    }
                    if self.hubs.contains_key(&h.id()) {
                        line.push_str(", added already");
                    }
                    Choice::new(h.id(), h.title()).text(line)
                }
            })
            .collect();
        // The devices found and "Enter an address", nothing else: "Add a
        // device" searches again by itself.
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).unwrap_or_else(|| {
            let devices = match found.len() {
                0 => "No SLZB device answered on this network.".to_owned(),
                1 => "One device answered.".to_owned(),
                n => format!("{n} devices answered."),
            };
            if found.iter().any(|f| matches!(f, Found::Hub(_))) {
                devices
            } else {
                format!("{devices} No SMHUB was found.")
            }
        });
        Step::choice("Which device?", Some(text), choices)
    }

    /// A device was chosen or typed in.
    fn chosen(&mut self, flow: &str, f: Found) -> Step {
        let s = match f {
            Found::Slzb(s) => s,
            Found::Hub(h) => {
                if h.auth_required {
                    let name = h.title();
                    self.set_state(flow, FlowState::HubSignIn(Box::new(h), None));
                    return hub_sign_in_step(&name, None);
                }
                return self.add_hub(flow, h, None);
            }
        };
        if let Some(req) = &s.required {
            self.flows.remove(flow);
            let name = s.title();
            return Step::error(
                format!("{name} needs newer firmware"),
                Some(format!(
                    "HomeSM works with this device from firmware {} on. Your device runs {}. Update its firmware, then add it again.",
                    req.version,
                    req.installed.as_deref().unwrap_or("an older one")
                )),
            )
            .firmware_required(
                FirmwareRequired::new(req.version.clone())
                    .installed(req.installed.clone())
                    .name((!s.seen.name.is_empty()).then(|| s.seen.name.clone()))
                    .model((!s.seen.model.is_empty()).then(|| s.seen.model.clone())),
            );
        }
        if s.password {
            let name = s.title();
            self.set_state(flow, FlowState::Password(Box::new(s), None));
            return password_step(&name, None);
        }
        self.add_slzb(flow, s, None, None)
    }

    fn signed_in(
        &mut self,
        flow: &str,
        f: FoundSlzb,
        key: Key,
        cookie: String,
        again: Option<String>,
    ) -> Step {
        match again {
            Some(id) => {
                if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
                    s.key = Some(key.clone());
                }
                self.save();
                if let Some(h) = self.slzb.get(&id) {
                    let _ = h.tx.try_send(ToSlzb::Key {
                        key,
                        cookie: Some(cookie),
                    });
                }
                let name = self.name_of(&id);
                self.set_state(
                    flow,
                    FlowState::Reconnecting {
                        id,
                        until: Instant::now() + RECONNECT_WAIT,
                    },
                );
                progress(
                    &format!("Connecting to {name}"),
                    "Signed in; opening its connection.",
                )
            }
            None => self.add_slzb(flow, f, Some(key), Some(cookie)),
        }
    }

    /// Adds an SLZB device, or gives one here already its new address.
    fn add_slzb(&mut self, flow: &str, f: FoundSlzb, key: Option<Key>, cookie: Option<String>) -> Step {
        let name = f.title();
        let Some(mac) = f.mac.clone() else {
            self.flows.remove(flow);
            return Step::error(
                "The device's hardware address is not known",
                Some(format!("{name} did not say its hardware address; try again.")),
            );
        };
        let id = slzb_model::device_id(&mac);
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            s.host = f.host.clone();
            if key.is_some() {
                s.key = key.clone();
            }
            if let Some(h) = self.slzb.get(&id) {
                let _ = h.tx.try_send(ToSlzb::Host(f.host.clone()));
                if let Some(k) = key {
                    let _ = h.tx.try_send(ToSlzb::Key { key: k, cookie });
                }
            }
            self.save();
            self.flows.remove(flow);
            return Step::done(
                format!("{name} is here already"),
                Some(format!("Its address is {} now.", f.host)),
            )
            .device(id);
        }
        if self.slzb.len() >= MAX_SLZB {
            self.flows.remove(flow);
            return Step::error(
                "No more SLZB devices",
                Some(format!("This module serves at most {MAX_SLZB} SLZB devices.")),
            );
        }
        let s = Stored {
            id: id.clone(),
            kind: Kind::Slzb,
            mac,
            host: f.host.clone(),
            this_hub: false,
            slzb: Some(f.seen.clone()),
            smhub: None,
            key,
            token: None,
            pin: None,
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn_slzb(&s, cookie);
        tracing::info!("added {id} at {}", f.host);
        self.set_state(flow, FlowState::Connecting(id));
        self.report_health();
        progress(
            &format!("Connecting to {name}"),
            "Opening its connection and reading it.",
        )
    }

    /// A device's word after it was added, or while it is reconnected.
    fn status_for_flows(&mut self, id: &str, status: &Status) {
        let name = self.name_of(id);
        let waiting: Vec<(String, bool)> = self
            .flows
            .iter()
            .filter_map(|(k, f)| match &f.state {
                FlowState::Connecting(d) if d == id => Some((k.clone(), false)),
                FlowState::Reconnecting { id: d, .. } if d == id => Some((k.clone(), true)),
                _ => None,
            })
            .collect();
        for (flow, reconnecting) in waiting {
            let step = match status {
                Status::Starting => continue,
                Status::Watching | Status::SessionsTaken => {
                    self.flows.remove(&flow);
                    let text = if *status == Status::SessionsTaken {
                        "Its web page is open in two places, so HomeSM read it once; it watches it when one closes."
                    } else {
                        "HomeSM watches it now."
                    };
                    let title = if reconnecting {
                        format!("{name} is back")
                    } else {
                        format!("Added {name}")
                    };
                    Step::done(title, Some(text.into())).device(id.to_owned())
                }
                Status::SignIn(why) if self.hubs.contains_key(id) => {
                    let Some(stored) = self.store.devices.iter().find(|d| d.id == id) else {
                        continue;
                    };
                    let h = FoundHub {
                        host: stored.host.clone(),
                        this_hub: stored.this_hub,
                        seen: stored.smhub.clone().unwrap_or_default(),
                        auth_required: true,
                        mac: Some(stored.mac.clone()),
                        pin: stored.pin.clone(),
                    };
                    self.set_state(&flow, FlowState::HubSignIn(Box::new(h), Some(id.to_owned())));
                    hub_sign_in_step(&name, Some(format!("{name}: {why}.")))
                }
                Status::Certificate(pin) => match pin {
                    Some(pin) => {
                        self.set_state(
                            &flow,
                            FlowState::Trust {
                                id: id.to_owned(),
                                pin: pin.clone(),
                            },
                        );
                        trust_step(&name, pin)
                    }
                    None => continue,
                },
                Status::SignIn(why) => {
                    let Some(stored) = self.store.devices.iter().find(|d| d.id == id) else {
                        continue;
                    };
                    let f = FoundSlzb {
                        host: stored.host.clone(),
                        mac: Some(stored.mac.clone()),
                        seen: stored.slzb.clone().unwrap_or_default(),
                        password: true,
                        required: None,
                    };
                    self.set_state(&flow, FlowState::Password(Box::new(f), Some(id.to_owned())));
                    password_step(
                        &name,
                        Some(format!("{name}: {why}. Enter its user name and password.")),
                    )
                }
                Status::TooOld(v) => {
                    self.flows.remove(&flow);
                    Step::error(
                        format!("{name} needs newer firmware"),
                        Some(format!(
                            "HomeSM works with this device from firmware {} on. Your device runs {}. Update its firmware; HomeSM uses it again then.",
                            updates::SLZB_MINIMUM,
                            v.as_deref().unwrap_or("an older one")
                        )),
                    )
                    .firmware_required(FirmwareRequired::new(updates::SLZB_MINIMUM).installed(v.clone()))
                }
                Status::NoAnswer(why) if !reconnecting => {
                    self.flows.remove(&flow);
                    Step::done(
                        format!("Added {name}"),
                        Some(format!(
                            "It does not answer now ({why}); HomeSM connects to it when it does."
                        )),
                    )
                    .device(id.to_owned())
                }
                // A reconnect waits for its time.
                Status::NoAnswer(_) => continue,
            };
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// A reconnect conversation's wait ended without the device.
    fn flows_due(&mut self) {
        let now = Instant::now();
        let due: Vec<(String, String)> = self
            .flows
            .iter()
            .filter_map(|(k, f)| match &f.state {
                FlowState::Reconnecting { id, until } if *until <= now => Some((k.clone(), id.clone())),
                _ => None,
            })
            .collect();
        for (flow, id) in due {
            let name = self.name_of(&id);
            self.set_state(&flow, FlowState::ReconnectAsk(id));
            self.notifier
                .setup_updated(SetupStep::new(flow, reconnect_ask(&name)));
        }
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

    fn start_search(&mut self, flow_id: &str) {
        let tx = self.events_tx.clone();
        let opts = self.opts.clone();
        let id = flow_id.to_owned();
        tokio::spawn(async move {
            let found = search(opts).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(id),
                    found,
                })
                .await;
        });
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of devices cannot be read", Some(why.clone())),
            ));
        }
        match p.flow.as_str() {
            "add" => {
                let flow_id = self.open(FlowState::Searching);
                self.start_search(&flow_id);
                Ok(SetupStep::new(
                    flow_id,
                    progress(
                        "Looking for SLZB devices and SMHUBs",
                        "Asking the network for a few seconds.",
                    ),
                ))
            }
            "reconnect" => {
                let Some(id) = p.device_id().map(str::to_owned) else {
                    return Ok(SetupStep::new(
                        format!("f_{}", homesm_base::ids::random(10)),
                        Step::error(
                            "Which device?",
                            Some("A reconnect is started for one device.".into()),
                        ),
                    ));
                };
                if owner(&id) != id {
                    return Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "a radio is part of its device: reconnect the device",
                    ));
                }
                if let Some(h) = self.hubs.get(&id) {
                    let _ = h.tx.try_send(ToHub::Now);
                } else if let Some(h) = self.slzb.get(&id) {
                    let _ = h.tx.try_send(ToSlzb::Now);
                } else {
                    return Err(Self::unknown(&id));
                }
                let name = self.name_of(&id);
                let flow_id = self.open(FlowState::Reconnecting {
                    id: id.clone(),
                    until: Instant::now() + RECONNECT_WAIT,
                });
                self.start_search(&flow_id);
                // A device whose state is known already answers the conversation at once.
                if let Some(s) = self.statuses.get(&id).cloned()
                    && matches!(
                        s,
                        Status::Watching | Status::SignIn(_) | Status::TooOld(_) | Status::Certificate(_)
                    )
                {
                    let tx = self.from_tx.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(FromSlzb::Status { id, status: s }).await;
                    });
                }
                Ok(SetupStep::new(
                    flow_id,
                    progress(
                        &format!("Looking for {name}"),
                        "Asking the network for it by its hardware address and trying its last address. Check that it has power and its network cable or Wi-Fi.",
                    ),
                ))
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {other}: add, reconnect"),
            )),
        }
    }

    fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            let _ = reply.send(Ok(SetupStep::new(flow_id, ended())));
            return;
        };
        let step = match flow.state.clone() {
            FlowState::Searching => progress("Looking for SLZB devices and SMHUBs", "Still looking."),
            FlowState::Probing => progress("Asking the device", "Reading what it is."),
            FlowState::SigningIn(..) => progress("Signing in", "Signing in to the device."),
            FlowState::Connecting(id) => progress(
                &format!("Connecting to {}", self.name_of(&id)),
                "Still connecting.",
            ),
            FlowState::Reconnecting { id, .. } => {
                progress(&format!("Looking for {}", self.name_of(&id)), "Still looking.")
            }
            FlowState::HubSigningIn(..) => progress("Signing in", "Signing in to the hub."),
            FlowState::Trust { id, pin } => match picked(&p.input).as_deref() {
                Some("trust") => {
                    if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
                        s.pin = Some(pin.clone());
                    }
                    self.save();
                    if let Some(h) = self.hubs.get(&id) {
                        let _ = h.tx.try_send(ToHub::Trust(pin));
                    }
                    let name = self.name_of(&id);
                    self.set_state(
                        &flow_id,
                        FlowState::Reconnecting {
                            id,
                            until: Instant::now() + RECONNECT_WAIT,
                        },
                    );
                    progress(&format!("Connecting to {name}"), "Trusting its new certificate.")
                }
                Some("stop") => {
                    self.flows.remove(&flow_id);
                    Step::done("Stopped", Some("The hub's certificate is not trusted.".into()))
                }
                _ => trust_step(&self.name_of(&id), &pin),
            },
            FlowState::HubSignIn(found, again) => {
                let text = |k: &str| {
                    p.input
                        .get(k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_owned()
                };
                let (user, password, token) = (text("user"), text("password"), text("token"));
                let given = if !token.is_empty() {
                    Some(Given::Token(token))
                } else if !user.is_empty() && !password.is_empty() {
                    Some(Given::Password { user, password })
                } else {
                    None
                };
                match given {
                    None => hub_sign_in_step(
                        &found.title(),
                        Some("The user name and password, or a token, are needed.".into()),
                    ),
                    Some(given) => {
                        // One try per answer of the form.
                        self.set_state(&flow_id, FlowState::HubSigningIn(found.clone(), again));
                        let tx = self.events_tx.clone();
                        let h = (*found).clone();
                        tokio::spawn(async move {
                            let result = hub_setup::sign_in(h, given).await;
                            let _ = tx
                                .send(Event::HubSignedIn {
                                    flow: flow_id,
                                    result,
                                    reply,
                                })
                                .await;
                        });
                        return;
                    }
                }
            }
            FlowState::ReconnectAsk(id) => match picked(&p.input).as_deref() {
                Some("search") => {
                    if let Some(h) = self.slzb.get(&id) {
                        let _ = h.tx.try_send(ToSlzb::Now);
                    }
                    if let Some(h) = self.hubs.get(&id) {
                        let _ = h.tx.try_send(ToHub::Now);
                    }
                    let name = self.name_of(&id);
                    self.set_state(
                        &flow_id,
                        FlowState::Reconnecting {
                            id,
                            until: Instant::now() + RECONNECT_WAIT,
                        },
                    );
                    self.start_search(&flow_id);
                    progress(&format!("Looking for {name}"), "Asking the network again.")
                }
                Some("stop") => {
                    self.flows.remove(&flow_id);
                    Step::done(
                        "Stopped",
                        Some("HomeSM keeps trying to reach the device by itself.".into()),
                    )
                }
                _ => reconnect_ask(&self.name_of(&id)),
            },
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found.iter().find(|f| f.id() == c) {
                    Some(f) => self.chosen(&flow_id, f.clone()),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Password(found, again) => {
                let user = p
                    .input
                    .get("user")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let password = p.input.get("password").and_then(Value::as_str).unwrap_or("");
                if user.is_empty() || password.is_empty() || user.chars().count() > sign::MAX_USER {
                    password_step(
                        &found.title(),
                        Some("Both the user name and the password are needed.".into()),
                    )
                } else {
                    // One try per answer of the form.
                    let key = Key::new(user, password);
                    self.set_state(&flow_id, FlowState::SigningIn(found.clone(), again));
                    let tx = self.events_tx.clone();
                    let f = (*found).clone();
                    tokio::spawn(async move {
                        let result = sign_in(f, key).await;
                        let _ = tx
                            .send(Event::SignedIn {
                                flow: flow_id,
                                result,
                                reply,
                            })
                            .await;
                    });
                    return;
                }
            }
            FlowState::Address => {
                let address = p
                    .input
                    .get("address")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|a| !a.is_empty() && a.len() <= 253 && !a.contains(char::is_whitespace))
                    .map(str::to_owned);
                match address {
                    None => address_step(Some("An address such as 192.168.1.13 is needed.".into())),
                    Some(host) => {
                        self.set_state(&flow_id, FlowState::Probing);
                        let tx = self.events_tx.clone();
                        tokio::spawn(async move {
                            let result = probe_address(host).await;
                            let _ = tx
                                .send(Event::Probed {
                                    flow: flow_id,
                                    result,
                                    reply,
                                })
                                .await;
                        });
                        return;
                    }
                }
            }
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }
}

fn hub_sign_in_step(name: &str, text: Option<String>) -> Step {
    Step::form(
        format!("{name} asks for sign-in"),
        Some(text.unwrap_or_else(|| {
            "The user name and password of the hub's own page, or an API token made there. With the \
             name and password HomeSM makes a token of its own and keeps only that."
                .into()
        })),
        json!({
            "type": "object",
            "order": ["user", "password", "token"],
            "properties": {
                "user": {"type": "string", "title": "User name", "maxLength": 64},
                "password": {"type": "string", "title": "Password", "format": "password", "maxLength": 128},
                "token": {"type": "string", "title": "Or an API token", "format": "password", "maxLength": 256}
            }
        }),
    )
}

fn trust_step(name: &str, pin: &str) -> Step {
    let short: String = pin.chars().take(16).collect();
    Step::choice(
        format!("{name} shows another certificate"),
        Some(format!(
            "If you reset or updated the hub, trust its new certificate (SHA-256 {short}…). Otherwise stop: another machine may answer at its address."
        )),
        vec![
            Choice::new("trust", "Trust its new certificate"),
            Choice::new("stop", "Stop"),
        ],
    )
}

fn ended() -> Step {
    Step::error(
        "This conversation has ended",
        Some("Start it again from the module's page.".into()),
    )
}

fn reconnect_ask(name: &str) -> Step {
    Step::choice(
        format!("{name} did not answer"),
        Some("Check that it has power and its network cable or Wi-Fi, then search again.".into()),
        vec![Choice::new("search", "Search again"), Choice::new("stop", "Stop")],
    )
}

/// The first letter in upper case.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// A search for a device that cannot be reached runs every few minutes
    /// as long as it is away: it writes only the address of one that moved.
    #[tokio::test]
    async fn a_search_writes_the_store_only_for_a_device_that_moved() {
        let dir = std::env::temp_dir().join(format!("homesm-smlight-moved-{}", homesm_base::ids::random(8)));
        let (notifier, _requests, _runner) = homesm_modkit::start(info());
        let mut m = Module::new(dir.clone(), notifier, Options::from(&[]));
        let id = "slzb_aabbccddeeff".to_owned();
        m.store.devices.push(Stored {
            id: id.clone(),
            kind: Kind::Slzb,
            mac: "aabbccddeeff".into(),
            host: "192.0.2.1".into(),
            this_hub: false,
            slzb: None,
            smhub: None,
            key: None,
            token: None,
            pin: None,
        });
        let found = |host: &str| Event::Found {
            flow: None,
            found: vec![Found::Slzb(FoundSlzb {
                host: host.into(),
                mac: Some("aabbccddeeff".into()),
                seen: Seen::default(),
                password: false,
                required: None,
            })],
        };
        m.lost.insert(id.clone());
        m.event(found("192.0.2.1"));
        assert!(!dir.join(store::FILE).exists(), "nothing changed");
        m.lost.insert(id);
        m.event(found("192.0.2.2"));
        assert_eq!(store::load(&dir).unwrap().devices[0].host, "192.0.2.2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_offers_two_flows() {
        let i = info();
        assert_eq!(i.id, "smlight");
        assert_eq!(i.setup[0].id, "add");
        assert_eq!(i.setup[1].id, "reconnect");
        assert!(i.offers.iter().any(|o| o == "firmware"));
    }

    #[test]
    fn radios_belong_to_their_device() {
        assert_eq!(owner("slzb_58e6c5123456_r2"), "slzb_58e6c5123456");
        assert_eq!(owner("slzb_58e6c5123456"), "slzb_58e6c5123456");
        assert_eq!(owner("slzb_58e6c5123456_r9"), "slzb_58e6c5123456_r9");
        assert_eq!(capital("the device"), "The device");
    }

    #[test]
    fn options_are_read() {
        let o = Options::from(&[
            "--discovery-ms".into(),
            "200".into(),
            "--updates".into(),
            "http://127.0.0.1:1/x".into(),
        ]);
        assert_eq!(o.discovery, Duration::from_millis(200));
        assert_eq!(o.updates, "http://127.0.0.1:1/x");
        assert_eq!(o.mdns, homesm_modkit::mdns::GROUP);
    }
}

/// Reads a real SLZB device and SMLIGHT's update lists, without changing
/// anything: GETs, and a WebSocket subscription for a few seconds
/// (`HOMESM_SLZB_REAL=<address> cargo test -p homesm-smlight real -- --ignored --nocapture`).
#[cfg(test)]
mod real {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[tokio::test]
    #[ignore = "reads a real device on the network"]
    async fn a_real_slzb_device_is_read() {
        let Ok(host) = std::env::var("HOMESM_SLZB_REAL") else {
            return;
        };
        let f = probe_v3(&host, None).await.expect("an SLZB with API v3");
        println!(
            "found: {} {} mac {:?} password {}",
            f.title(),
            f.line(),
            f.mac,
            f.password
        );
        let t = Target::Plain(http::authority(&host, 80));
        let (res, values) = slzb::read_once(&t).await;
        let seen = res.seen();
        println!("seen: {seen:?}");
        for v in &values {
            println!("value: {v:?}");
        }
        let facts = Facts {
            s3: seen.s3,
            ultima: seen.ultima,
            dev_type: seen.dev_type.unwrap(),
            hw_rev: seen.hw_rev.unwrap(),
            channel: res.get("updates")["channel"]
                .as_str()
                .unwrap_or("release")
                .to_owned(),
            fw: seen.fw.clone(),
            radios: seen
                .radios
                .iter()
                .map(|r| (r.number(), r.mode.clone(), r.fw))
                .collect(),
        };
        let (offers, errors) = check_lists(UPDATE_SERVER.to_owned(), vec![("real".into(), facts)]).await;
        println!("offers: {offers:?} errors: {errors:?}");
        let pushed = slzb::watch_for(&t, Duration::from_secs(12)).await;
        for m in pushed {
            println!("pushed: {m}");
        }
    }

    #[tokio::test]
    #[ignore = "reads a real hub on the network"]
    async fn a_real_smhub_is_read() {
        let Ok(host) = std::env::var("HOMESM_SMHUB_REAL") else {
            return;
        };
        let h = hub_setup::probe(&host, false)
            .await
            .expect("an SMHUB with API 2.0");
        println!(
            "found: {} {} mac {:?} auth {} pin {:?}",
            h.title(),
            h.line(),
            h.mac,
            h.auth_required,
            h.pin
        );
        for line in smhub::watch_for(&host, h.pin.clone(), Duration::from_secs(8)).await {
            println!("{line}");
        }
    }
}
