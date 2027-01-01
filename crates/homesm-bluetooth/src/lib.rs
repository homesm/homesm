//! homesm-bluetooth: Bluetooth sensors and beacons (id `bluetooth`,
//! `docs/modules/bluetooth.md`). It hears their advertisements through
//! BlueZ on the D-Bus system bus and through ESPHome's Bluetooth proxies,
//! the SMHUB's own included, and reads the published formats of BTHome,
//! Xiaomi's MiBeacon, iBeacon, Govee and Ruuvi (`homesm-ble`). A device is
//! one device whichever radios hear it: its readings are the latest any of
//! them heard, its signal the strongest.
//!
//! Only devices a person adds become devices. While a set-up conversation
//! listens, what is heard is kept in a short list to choose from; otherwise
//! advertisements of devices that were not added are dropped as they come.

// BlueZ runs on Linux only; elsewhere the code that reads its messages is unused.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(target_os = "linux")]
mod bluez;
mod fake;
mod proxies;
mod proxy;
mod radio;
mod store;

// The decoders are shared (`homesm-ble`).
use homesm_ble::{adv, bthome, decode, govee, ibeacon, ruuvi, switchbot, xiaomi};

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Availability, Choice, Device, Health, HealthState, Identifier, ModuleInfo, Network, NetworkState, Part,
    PartCapability, Radio, RpcError, SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step, Versions,
    code, connects, purpose,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::adv::{Addr, Advert, addr_text};
use crate::decode::{Decoded, Family, Heard, Hint, Measure, Press, Problem, parse_key};
use crate::proxies::Inner;
use crate::proxy::{Link, Want};
use crate::radio::{BLUEZ, Ctl, Note, State};
use crate::store::{Saved, Store};

/// Devices that can be added, at most.
pub const MAX_DEVICES: usize = 128;
/// Devices kept in the list of what is heard while a conversation listens.
const MAX_HEARD: usize = 64;
/// Set-up conversations open at once; one left alone this long ends.
const MAX_FLOWS: usize = 4;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a set-up conversation listens before it shows what it heard.
const LISTEN: Duration = Duration::from_secs(15);
/// A sensor not heard for this long is offline (unless it reports only
/// when something happens).
const OFFLINE_AFTER: Duration = Duration::from_secs(15 * 60);
/// A tag not heard for this long is away, where BlueZ does not say so
/// itself (discovery).
const AWAY_AFTER: Duration = Duration::from_secs(120);
/// BlueZ forgets a device it has not heard for 30 s (its TemporaryTimeout);
/// a tag is away this much later unless it is heard again.
const GONE_HOLD: Duration = Duration::from_secs(90);
/// A reading that did not change is sent again at most this often.
const REPEAT: Duration = Duration::from_secs(60);
/// The signal strength is sent at most this often, unless it moved by
/// `SIGNAL_JUMP` dB.
const SIGNAL_EVERY: Duration = Duration::from_secs(30);
const SIGNAL_JUMP: i16 = 10;
/// Names heard while a conversation listens, kept for the advertisements
/// of the same address that come without one (a proxy passes a scan
/// response on by itself); forgotten with the list of what was heard.
const MAX_NAMES: usize = 128;
/// Notes from the module's own tasks (a proxy tried, a search done).
const INNER: usize = 8;

/// The id of the one Bluetooth network the module reports, and of this
/// machine's adapter among its radios while BlueZ does not name one.
const NETWORK: &str = "bluetooth";
const BLUEZ_RADIO: &str = "bluez";

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("bluetooth", "Bluetooth", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a Bluetooth device").purpose(purpose::ADD),
            SetupFlow::new("key", "Change a device's key"),
            SetupFlow::new("proxy", "Bluetooth proxies").purpose(purpose::NETWORK),
        ])
        .connects(&[connects::BLUETOOTH])
        .brands(&[
            "Xiaomi",
            "Govee",
            "RuuviTag",
            "BTHome",
            "Shelly BLU",
            "iBeacon",
            "SwitchBot",
        ])
}

/// The value after an option, if given.
fn option<'a>(rest: &'a [String], name: &str) -> Option<&'a str> {
    rest.iter()
        .position(|a| a == name)
        .and_then(|i| rest.get(i + 1))
        .map(String::as_str)
}

/// Where the SMHUB's own Bluetooth proxy answers: `--hub-proxy` names it
/// (for tests); otherwise on a hub whose proxy holds the radio itself
/// (`bluetooth_proxy_mode` `hci`, so BlueZ is not started), 127.0.0.1:6053.
fn hub_proxy(rest: &[String]) -> Option<String> {
    if let Some(a) = option(rest, "--hub-proxy") {
        return Some(a.to_owned());
    }
    let mode = std::fs::read_to_string(proxy::HUB_MODE_FILE).ok()?;
    (mode.trim() == "hci").then(|| proxy::HUB_ADDR.to_owned())
}

/// Whether the simulated radio is asked for (`--fake-radio`, or
/// `HOMESM_BLUETOOTH_FAKE=1`).
fn fake_asked(rest: &[String]) -> bool {
    rest.iter().any(|a| a == "--fake-radio") || std::env::var("HOMESM_BLUETOOTH_FAKE").is_ok_and(|v| v == "1")
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("bluetooth");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let fake = fake_asked(&args.rest);
    // For tests: a shorter time to listen in set-up.
    let listen = option(&args.rest, "--listen-seconds")
        .and_then(|s| s.parse::<u64>().ok())
        .map_or(LISTEN, |s| Duration::from_secs(s.clamp(1, 60)));
    let hub = hub_proxy(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let (note_tx, notes) = mpsc::channel(radio::QUEUE);
    let (ctl, ctl_rx) = mpsc::channel(8);
    let radio_task = if fake {
        tokio::spawn(fake::run(note_tx.clone(), ctl_rx))
    } else {
        tokio::spawn(real_radio(note_tx.clone(), ctl_rx))
    };
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, notes, note_tx, ctl, hub);
        m.listen = listen;
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    radio_task.abort();
    let _ = task.await;
    result
}

#[cfg(target_os = "linux")]
async fn real_radio(notes: mpsc::Sender<Note>, ctl: mpsc::Receiver<Ctl>) {
    bluez::run(notes, ctl).await
}

#[cfg(not(target_os = "linux"))]
async fn real_radio(notes: mpsc::Sender<Note>, mut ctl: mpsc::Receiver<Ctl>) {
    let why = "Bluetooth is heard through BlueZ, which runs on Linux only.".to_owned();
    let _ = notes.send(Note::State(State::Unavailable(why))).await;
    while ctl.recv().await.is_some() {}
}

/// An added device as it is now.
#[derive(Default)]
struct Live {
    online: Option<bool>,
    present: Option<bool>,
    offline_at: Option<Instant>,
    away_at: Option<Instant>,
    counter: Option<u32>,
    /// The last of each reading sent, and when.
    sent: HashMap<(String, &'static str, &'static str), (Data, Instant)>,
    /// The signal strength last sent, and when.
    signal: Option<(i16, Instant)>,
    /// The latest signal strength of each radio that heard it, at most one
    /// per radio (BlueZ and `MAX_PROXIES`).
    heard_by: Vec<(u16, i16, Instant)>,
    /// BlueZ's advertisement monitor has it in range: it says itself when
    /// the device is lost, so the timers wait.
    monitored: bool,
    /// When a radio without such a monitor (a proxy, BlueZ's discovery)
    /// heard it last.
    unmonitored_at: Option<Instant>,
    power_1m: Option<i8>,
    /// The address an iBeacon tag was heard from last.
    address: Option<Addr>,
    firmware: Option<String>,
    /// The last advertisement that needed the key, to check a new key with.
    sealed: Option<Advert>,
    /// Why its advertisements cannot be read, if they cannot.
    problem: Option<Problem>,
}

/// A device heard while a conversation listens.
struct Candidate {
    key: String,
    address: Addr,
    family: Family,
    model: Option<String>,
    name: Option<String>,
    /// The strongest signal heard while listening, and the radio that
    /// heard it.
    rssi: Option<i16>,
    via: u16,
    result: Result<Decoded, Problem>,
    /// The advertisement it came from, to check a key with.
    advert: Advert,
    at: Instant,
}

#[derive(Debug, Clone, PartialEq)]
enum FlowState {
    Listening {
        until: Instant,
    },
    Choosing,
    Key {
        candidate: String,
    },
    Failed {
        back: Box<FlowState>,
    },
    PickKeyed,
    NewKey {
        device: String,
    },
    /// "Bluetooth proxies" (`proxies.rs`).
    Proxies,
    ProxyMenu {
        proxy: String,
    },
    Searching,
    ProxyFound {
        found: Vec<proxies::Found>,
    },
    ProxyForm {
        proxy: Option<String>,
        address: String,
    },
    Trying,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    store: Store,
    broken: Option<String>,
    live: HashMap<String, Live>,
    by_addr: HashMap<Addr, String>,
    by_beacon: HashMap<String, String>,
    radio: State,
    notes: mpsc::Receiver<Note>,
    /// For the proxies' tasks, which send into `notes` too.
    note_tx: mpsc::Sender<Note>,
    ctl: mpsc::Sender<Ctl>,
    /// What was last asked of the radio: to scan actively or not.
    asked: Option<bool>,
    /// What every proxy is asked for.
    want: watch::Sender<Want>,
    /// The proxies listened through, by their radio number.
    proxies: BTreeMap<u16, Proxy>,
    next_via: u16,
    /// Where the hub's own proxy answers, on an SMHUB whose proxy holds
    /// the radio.
    hub: Option<String>,
    inner: mpsc::Receiver<Inner>,
    inner_tx: mpsc::Sender<Inner>,
    heard: Vec<Candidate>,
    /// Names heard while a conversation listens, the newest last.
    names: VecDeque<(Addr, String)>,
    flows: HashMap<String, Flow>,
    listen: Duration,
}

/// A proxy the module listens through.
struct Proxy {
    /// `hub` for the hub's own, otherwise its id in the file.
    id: String,
    host: String,
    /// Its node name once heard, its address until then.
    label: String,
    link: Link,
    /// Dropping it ends the task.
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

/// A device's id: from its address, or from an iBeacon's identity.
fn device_id(address: Option<&Addr>, beacon: Option<&str>) -> String {
    match (address, beacon) {
        (Some(a), _) => format!("bt_{}", adv::hex(a)),
        (None, Some(b)) => {
            let h = Sha256::digest(b.as_bytes());
            format!("ib_{}", adv::hex(&h[..6]))
        }
        (None, None) => format!("bt_{}", homesm_base::ids::random(12)),
    }
}

/// The part a reading of the given instance and capability belongs to: a
/// gas or a water meter's on a part of its own, `gas` or `water` (`gas_2`…
/// for a second), every other on `main` (`main_2`…).
fn part_of(instance: u8, capability: &str) -> String {
    let base = match capability {
        "gas_meter" => "gas",
        "water_meter" => "water",
        _ => "main",
    };
    if instance <= 1 {
        base.into()
    } else {
        format!("{base}_{instance}")
    }
}

/// A part's label and kind: a button's "Button 1", a second sensor's
/// "Sensor 2", a gas or a water meter's "Gas" or "Water" ("Gas 2" for a
/// second) with its meter's kind.
fn part_label(part: &str) -> (Option<String>, Option<&'static str>) {
    let numbered = |base: &str, word: &str| -> Option<String> {
        if part == base {
            Some(word.to_owned())
        } else {
            part.strip_prefix(base)?
                .strip_prefix('_')
                .map(|n| format!("{word} {n}"))
        }
    };
    if let Some(l) = numbered("gas", "Gas") {
        return (Some(l), Some("gas_meter"));
    }
    if let Some(l) = numbered("water", "Water") {
        return (Some(l), Some("water_meter"));
    }
    let label = part
        .strip_prefix("button_")
        .map(|n| format!("Button {n}"))
        .or_else(|| part.strip_prefix("main_").map(|n| format!("Sensor {n}")));
    (label, None)
}

/// The meter a flow is of whose advertisement does not tell it: the one
/// gas or water meter the device reported, else none.
fn flow_of(reports: &[(String, String, String)], flow: f64) -> Option<Measure> {
    let has = |cap: &str| reports.iter().any(|r| r.1 == cap && r.2 == "volume");
    match (has("gas_meter"), has("water_meter")) {
        (true, false) => Some(Measure::GasFlow(flow)),
        (false, true) => Some(Measure::WaterFlow(flow)),
        _ => None,
    }
}

/// A BTHome device's kind: a gas or a water meter when all it counted is
/// of that one meter, no energy among it.
fn meter_kind(reports: &[(String, String, String)]) -> Option<&'static str> {
    let has = |cap: &str| reports.iter().any(|r| r.1 == cap);
    match (has("gas_meter"), has("water_meter"), has("energy_meter")) {
        (true, false, false) => Some("gas_meter"),
        (false, true, false) => Some("water_meter"),
        _ => None,
    }
}

/// Values a part lists because they are optional in the catalogue.
fn optional(cap: &str, value: &str) -> bool {
    matches!(
        (cap, value),
        ("battery", _)
            | ("signal", _)
            | ("power_measurement", "voltage" | "current")
            | ("presence", "distance")
            | ("gas_meter" | "water_meter", "flow")
    )
}

fn kind_of(s: &Saved) -> Option<&'static str> {
    match s.family {
        Family::Ibeacon => Some("tag"),
        Family::Govee | Family::Ruuvi => Some("climate_sensor"),
        Family::Xiaomi => match s.model.as_deref().and_then(xiaomi::sort_of) {
            Some(xiaomi::Sort::Climate) => Some("climate_sensor"),
            Some(xiaomi::Sort::Motion) => Some("motion_sensor"),
            Some(xiaomi::Sort::Door) => Some("contact_sensor"),
            Some(xiaomi::Sort::Flood) => Some("leak_sensor"),
            Some(xiaomi::Sort::Plant) | None => None,
        },
        Family::Switchbot => match s.model.as_deref().and_then(switchbot::sort_of) {
            Some(switchbot::Sort::Climate) => Some("climate_sensor"),
            Some(switchbot::Sort::Motion) => Some("motion_sensor"),
            Some(switchbot::Sort::Contact) => Some("contact_sensor"),
            _ => None,
        },
        Family::Bthome => meter_kind(&s.reports),
    }
}

/// What a device of a family or model reports, before it is heard.
fn typical(family: Family, model: Option<&str>) -> Vec<(&'static str, &'static str)> {
    let climate = vec![
        ("temperature_measurement", "temperature"),
        ("humidity_measurement", "humidity"),
        ("battery", "level"),
    ];
    match family {
        Family::Ibeacon => vec![("presence", "present"), ("presence", "distance")],
        Family::Govee => climate,
        Family::Ruuvi => vec![
            ("temperature_measurement", "temperature"),
            ("humidity_measurement", "humidity"),
            ("pressure_measurement", "pressure"),
            ("battery", "voltage"),
        ],
        Family::Xiaomi => match model.and_then(xiaomi::sort_of) {
            Some(xiaomi::Sort::Climate) => climate,
            Some(xiaomi::Sort::Motion) => vec![("occupancy", "occupied"), ("battery", "level")],
            Some(xiaomi::Sort::Door) => vec![("contact", "open"), ("battery", "level")],
            Some(xiaomi::Sort::Flood) => vec![("water_leak", "leak"), ("battery", "level")],
            Some(xiaomi::Sort::Plant) => vec![
                ("temperature_measurement", "temperature"),
                ("illuminance_measurement", "illuminance"),
                ("battery", "level"),
            ],
            None => Vec::new(),
        },
        Family::Switchbot => {
            let m = model.and_then(switchbot::Model::from_name);
            match m.map(switchbot::Model::sort) {
                Some(switchbot::Sort::Climate) if m == Some(switchbot::Model::MeterProCo2) => {
                    let mut c = climate;
                    c.push(("co2_measurement", "co2"));
                    c
                }
                Some(switchbot::Sort::Climate) => climate,
                Some(switchbot::Sort::Motion) => vec![("occupancy", "occupied"), ("battery", "level")],
                Some(switchbot::Sort::Contact) => vec![
                    ("contact", "open"),
                    ("occupancy", "occupied"),
                    ("battery", "level"),
                ],
                _ => Vec::new(),
            }
        }
        Family::Bthome => Vec::new(),
    }
}

fn press_event(p: Press) -> (&'static str, Option<BTreeMap<String, Data>>) {
    match p {
        Press::Pressed => ("pressed", None),
        Press::Multi(n) => (
            "multi_pressed",
            Some(BTreeMap::from([("count".to_owned(), Data::Number(f64::from(n)))])),
        ),
        Press::Long => ("long_pressed", None),
        Press::Released => ("released", None),
    }
}

/// A device's title in a set-up list.
fn title(family: Family, model: Option<&str>, name: Option<&str>, d: Option<&Decoded>) -> String {
    match family {
        Family::Bthome => match name {
            Some(n) => format!("BTHome device “{n}”"),
            None => "BTHome device".into(),
        },
        Family::Xiaomi => format!("Xiaomi {}", model.unwrap_or("sensor")),
        Family::Govee => format!("Govee {}", model.unwrap_or("thermometer")),
        Family::Ruuvi => "RuuviTag".into(),
        Family::Switchbot => format!("SwitchBot {}", model.unwrap_or("device")),
        Family::Ibeacon => match d.and_then(|d| d.beacon) {
            Some(b) => format!("iBeacon tag (major {}, minor {})", b.major, b.minor),
            None => "iBeacon tag".into(),
        },
    }
}

fn problem_words(p: &Problem) -> String {
    match p {
        Problem::NeedsKey => "Encrypted: its key is needed.".into(),
        Problem::WrongKey => "Encrypted, and the key does not open it.".into(),
        Problem::Unsupported(what) => format!("Not readable: {what} are not read."),
        Problem::Malformed => "Not readable: it does not follow its format.".into(),
    }
}

fn key_form(text: &str) -> Step {
    Step::form(
        "Enter the device's key",
        Some(text.into()),
        json!({
            "type": "object",
            "required": ["key"],
            "properties": {
                "key": {
                    "type": "string",
                    "title": "Key",
                    "description": "32 characters, 0–9 and a–f: the bind key of a Xiaomi device, the encryption key of a BTHome device.",
                    "minLength": 32,
                    "maxLength": 32,
                    "pattern": "^[0-9a-fA-F]{32}$",
                    "format": "password"
                }
            }
        }),
    )
}

fn waiting(title: &str, text: String) -> Step {
    let mut s = Step::progress(title, Some(text), 0.0);
    s.progress = None;
    s
}

impl Module {
    fn new(
        dir: PathBuf,
        notifier: Notifier,
        notes: mpsc::Receiver<Note>,
        note_tx: mpsc::Sender<Note>,
        ctl: mpsc::Sender<Ctl>,
        hub: Option<String>,
    ) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (inner_tx, inner) = mpsc::channel(INNER);
        Module {
            notifier,
            dir,
            store,
            broken,
            live: HashMap::new(),
            by_addr: HashMap::new(),
            by_beacon: HashMap::new(),
            radio: State::Starting,
            notes,
            note_tx,
            ctl,
            asked: None,
            want: watch::Sender::new(Want::default()),
            proxies: BTreeMap::new(),
            next_via: 1,
            hub,
            inner,
            inner_tx,
            heard: Vec::new(),
            names: VecDeque::new(),
            flows: HashMap::new(),
            listen: LISTEN,
        }
    }

    fn start(&mut self) {
        if self.broken.is_none() {
            self.start_proxies();
        }
        let now = Instant::now();
        for s in self.store.devices.clone() {
            self.index(&s);
            let live = self.live.entry(s.id.clone()).or_default();
            // Until it is heard: a tag is away, a sensor offline, after the
            // usual time.
            if s.family == Family::Ibeacon {
                live.away_at = Some(now + AWAY_AFTER);
            } else if !s.on_event {
                live.offline_at = Some(now + OFFLINE_AFTER);
            }
            self.announce(&s.id);
        }
        tracing::info!("{} devices", self.store.devices.len());
        self.notifier.health(self.health());
        self.want_active();
    }

    fn index(&mut self, s: &Saved) {
        if let Some(a) = s.address.as_deref().and_then(adv::parse_addr) {
            self.by_addr.insert(a, s.id.clone());
        }
        if let Some(b) = &s.beacon {
            self.by_beacon.insert(b.clone(), s.id.clone());
        }
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn saved(&self, id: &str) -> Option<&Saved> {
        self.store.devices.iter().find(|d| d.id == id)
    }

    fn health(&self) -> Health {
        let mut problems = Vec::new();
        if let Some(b) = &self.broken {
            problems.push(format!("{b}; fix or remove the file, then restart the module."));
        }
        // What listens: this machine's adapter through BlueZ, and the
        // proxies; the radios of the one Bluetooth network.
        let mut radios = Vec::new();
        // What hears now, in words: BlueZ's way, and the proxies.
        let mut hearing = Vec::new();
        let mut starting = matches!(self.radio, State::Starting);
        let mut bluez_why = None;
        match &self.radio {
            State::Starting => {}
            State::Listening {
                adapter,
                passive,
                active,
            } => {
                let how = match (passive, active) {
                    (true, false) => "listening passively (BlueZ's advertisement monitor)",
                    (true, true) => "listening passively, and scanning actively for now",
                    (false, _) => "scanning actively (BlueZ's discovery)",
                };
                hearing.push(format!("{how} on {adapter}"));
                radios.push(
                    Radio::new(
                        adapter.clone(),
                        format!("This machine's Bluetooth ({adapter})"),
                        NetworkState::Running,
                    )
                    .detail(how),
                );
            }
            State::Unavailable(why) => {
                radios.push(
                    Radio::new(BLUEZ_RADIO, "This machine's Bluetooth", NetworkState::Stopped)
                        .detail(why.clone()),
                );
                bluez_why = Some(why.clone());
            }
        }
        if starting {
            radios.push(Radio::new(
                BLUEZ_RADIO,
                "This machine's Bluetooth",
                NetworkState::Starting,
            ));
        }
        let mut through = Vec::new();
        for p in self.proxies.values() {
            let (state, detail) = match &p.link {
                Link::Connecting => {
                    starting = true;
                    (NetworkState::Starting, format!("connecting to {}", p.host))
                }
                Link::Listening { raw, mode, .. } => {
                    through.push(if p.id == proxies::HUB {
                        "the hub's own Bluetooth proxy".to_owned()
                    } else {
                        format!("the Bluetooth proxy {}", p.label)
                    });
                    (NetworkState::Running, proxies::how(*raw, *mode))
                }
                Link::Down(why) => {
                    problems.push(format!("The Bluetooth proxy {} ({}): {why}.", p.label, p.host));
                    (NetworkState::Failed, why.clone())
                }
            };
            let title = if p.id == proxies::HUB {
                "The SMHUB's own Bluetooth proxy".to_owned()
            } else {
                p.label.clone()
            };
            radios.push(Radio::new(p.id.clone(), title, state).detail(detail));
        }
        radios.truncate(homesm_protocol::MAX_RADIOS);
        match through.as_slice() {
            [] => {}
            [one] => hearing.push(format!("through {one}")),
            many => hearing.push(format!("through {} Bluetooth proxies", many.len())),
        }
        let nothing = hearing.is_empty();
        if nothing && !starting {
            // BlueZ's reason matters only when nothing else hears.
            let why = bluez_why.unwrap_or_else(|| "Nothing is heard.".into());
            problems.insert(usize::from(self.broken.is_some()), why);
        }
        let devices = self.store.devices.len();
        let state = if !problems.is_empty() {
            HealthState::Degraded
        } else if nothing {
            HealthState::Starting
        } else {
            HealthState::Ok
        };
        let detail = if !problems.is_empty() {
            problems.join(" ")
        } else if nothing {
            "Starting.".into()
        } else {
            let how = hearing.join(", and ");
            format!(
                "{}{how}; {devices} device{}.",
                if how.starts_with("through") {
                    "listening "
                } else {
                    ""
                },
                if devices == 1 { "" } else { "s" }
            )
        };
        let detail = {
            let mut c = detail.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => detail,
            }
        };
        let listening = radios.iter().any(|r| r.state == Some(NetworkState::Running));
        let net_state = if listening {
            NetworkState::Running
        } else if starting || radios.iter().any(|r| r.state == Some(NetworkState::Starting)) {
            NetworkState::Starting
        } else if radios.iter().any(|r| r.state == Some(NetworkState::Failed)) {
            NetworkState::Failed
        } else {
            NetworkState::Stopped
        };
        let mut network = Network::new(NETWORK, net_state).kind(connects::BLUETOOTH, "Bluetooth");
        if let Some(h) = (!hearing.is_empty()).then(|| hearing.join(", and ")) {
            network.detail = Some(h);
        }
        network.radios = radios;
        network.devices = u32::try_from(devices).ok();
        network.backup = true;
        network.setup = ["add", "proxy", "key"].map(String::from).to_vec();
        Health::new(state).detail(detail).networks(vec![network])
    }

    /// Active scanning is wanted while a conversation listens, and while a
    /// device that answers only active scans is added. Names are passed on
    /// by the proxies while a conversation listens.
    fn want_active(&mut self) {
        let listening = self
            .flows
            .values()
            .any(|f| matches!(f.state, FlowState::Listening { .. }));
        // SwitchBot's door and motion sensors say what they sense only in
        // their scan response; its thermometers also in every advertisement.
        let needed = self.store.devices.iter().any(|d| match d.family {
            Family::Govee => d.model.as_deref().is_some_and(govee::needs_active_scan),
            Family::Switchbot => d
                .model
                .as_deref()
                .and_then(switchbot::sort_of)
                .is_some_and(|s| matches!(s, switchbot::Sort::Contact | switchbot::Sort::Motion)),
            _ => false,
        });
        let want = listening || needed;
        if self.asked != Some(want) && self.ctl.try_send(Ctl::Active(want)).is_ok() {
            self.asked = Some(want);
        }
        let w = Want {
            active: want,
            names: !self.flows.is_empty(),
        };
        self.want.send_if_modified(|old| {
            let changed = *old != w;
            *old = w;
            changed
        });
    }

    fn announce(&self, id: &str) {
        let Some(s) = self.saved(id) else { return };
        let live = self.live.get(id);
        let mut parts: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
        let mut put = |p: &str, c: &str, v: &str| {
            parts
                .entry(p.to_owned())
                .or_default()
                .entry(c.to_owned())
                .or_default()
                .insert(v.to_owned());
        };
        for (c, v) in typical(s.family, s.model.as_deref()) {
            put("main", c, v);
        }
        put("main", "signal", "strength");
        for (p, c, v) in &s.reports {
            put(p, c, v);
        }
        let parts: Vec<Part> = parts
            .into_iter()
            .map(|(part, caps)| {
                let (label, kind) = part_label(&part);
                Part::new(
                    part,
                    caps.into_iter()
                        .map(|(c, values)| {
                            let opt: Vec<&str> = values
                                .iter()
                                .filter(|v| optional(&c, v))
                                .map(String::as_str)
                                .collect();
                            PartCapability::new(&c).with_values(&opt)
                        })
                        .collect(),
                )
                .kind(kind.map(str::to_owned))
                .label(label)
            })
            .collect();
        let identifiers = match (&s.address, &s.beacon) {
            (Some(a), _) => vec![Identifier::new("mac", a.clone())],
            (None, Some(b)) => vec![Identifier::new("vendor", format!("ibeacon:{b}"))],
            (None, None) => vec![Identifier::new("vendor", format!("bluetooth:{}", s.id))],
        };
        let availability = match live.and_then(|l| l.online) {
            _ if s.family == Family::Ibeacon || s.on_event => Availability::Online,
            Some(true) => Availability::Online,
            Some(false) => Availability::Offline,
            None => Availability::Unknown,
        };
        let maker = match s.family {
            Family::Xiaomi => Some("Xiaomi"),
            Family::Govee => Some("Govee"),
            Family::Ruuvi => Some("Ruuvi"),
            Family::Switchbot => Some("SwitchBot"),
            Family::Bthome | Family::Ibeacon => None,
        };
        let model = match s.family {
            Family::Ibeacon => Some("iBeacon tag".to_owned()),
            Family::Bthome => Some(match &s.model {
                Some(m) => format!("BTHome device {m}"),
                None => "BTHome device".to_owned(),
            }),
            _ => s.model.clone(),
        };
        self.notifier.device(
            Device::new(s.id.clone(), identifiers, availability, parts)
                .maker(maker.map(str::to_owned))
                .model(model)
                .versions(
                    live.and_then(|l| l.firmware.clone())
                        .map(|f| Versions::new().software(f)),
                )
                .kind(kind_of(s).map(str::to_owned))
                .description(live.and_then(|l| l.problem.as_ref()).map(problem_words)),
        );
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let next = self.next_timer();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                n = self.notes.recv() => match n {
                    Some(n) => self.on_note(n),
                    None => {
                        self.radio = State::Unavailable("The radio stopped.".into());
                        self.notifier.health(self.health());
                        // Nothing more will be heard; serve requests only.
                        while let Some(r) = requests.recv().await {
                            if self.handle(r) {
                                return;
                            }
                        }
                        return;
                    }
                },
                i = self.inner.recv() => {
                    if let Some(i) = i {
                        self.on_inner(i);
                    }
                }
                _ = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => self.on_timer(),
            }
        }
        self.stop_proxies().await;
        tracing::info!("stopped");
    }

    fn next_timer(&self) -> Option<Instant> {
        let devices = self
            .live
            .values()
            .flat_map(|l| [l.offline_at, l.away_at])
            .flatten();
        let flows = self.flows.values().filter_map(|f| match f.state {
            FlowState::Listening { until } => Some(until),
            _ => None,
        });
        devices.chain(flows).min()
    }

    fn on_timer(&mut self) {
        let now = Instant::now();
        let ids: Vec<String> = self.live.keys().cloned().collect();
        for id in ids {
            let (away, offline) = match self.live.get_mut(&id) {
                Some(l) => (
                    l.away_at.is_some_and(|t| t <= now),
                    l.offline_at.is_some_and(|t| t <= now),
                ),
                None => continue,
            };
            // While BlueZ's monitor has it in range, the monitor says when
            // it is lost; a proxy's silence alone does not.
            let monitored = self.live.get(&id).is_some_and(|l| l.monitored);
            if away {
                if let Some(l) = self.live.get_mut(&id) {
                    l.away_at = None;
                }
                if !monitored {
                    self.set_present(&id, false);
                }
            }
            if offline {
                if let Some(l) = self.live.get_mut(&id) {
                    l.offline_at = None;
                }
                if !monitored {
                    self.set_online(&id, false);
                }
            }
        }
        let done: Vec<String> = self
            .flows
            .iter()
            .filter(|(_, f)| matches!(f.state, FlowState::Listening { until } if until <= now))
            .map(|(k, _)| k.clone())
            .collect();
        for flow_id in done {
            if let Some(f) = self.flows.get_mut(&flow_id) {
                f.state = FlowState::Choosing;
            }
            let step = self.choose_step();
            self.notifier.setup_updated(SetupStep::new(flow_id, step));
        }
        self.want_active();
    }

    // ------------------------------------------------------------ the radio

    fn on_note(&mut self, n: Note) {
        match n {
            Note::State(s) => {
                let ready =
                    matches!(s, State::Listening { .. }) && !matches!(self.radio, State::Listening { .. });
                let changed = self.radio != s;
                self.radio = s;
                let health = self.health();
                if changed {
                    tracing::info!("{}", health.detail.as_deref().unwrap_or_default());
                }
                self.notifier.health(health);
                if ready {
                    // Ask again what is wanted of a radio that (re)started.
                    self.asked = None;
                    self.want_active();
                }
            }
            Note::Heard(a) => self.on_advert(a, BLUEZ),
            Note::Proxied(via, a) => {
                if self.proxies.contains_key(&via) {
                    self.on_advert(a, via);
                }
            }
            Note::Link(via, link) => self.on_link(via, link),
            Note::Found(a) => {
                if let Some(id) = self.addr_device(&a) {
                    self.heard_now(&id, true);
                }
            }
            Note::Lost(a) => {
                if let Some(id) = self.addr_device(&a) {
                    let tag = self.saved(&id).is_some_and(|s| s.family == Family::Ibeacon);
                    if let Some(l) = self.live.get_mut(&id) {
                        l.monitored = false;
                    }
                    // A proxy that heard it lately keeps it until its own
                    // time runs out.
                    let pending = self.live.get(&id).is_some_and(|l| l.away_at.is_some());
                    if tag {
                        if !pending {
                            self.set_present(&id, false);
                        }
                    } else if let Some(l) = self.live.get_mut(&id) {
                        let at = Instant::now() + OFFLINE_AFTER;
                        l.offline_at = Some(l.offline_at.map_or(at, |t| t.max(at)));
                    }
                }
            }
            Note::Gone(a) => {
                if let Some(id) = self.addr_device(&a) {
                    let now = Instant::now();
                    let tag = self.saved(&id).is_some_and(|s| s.family == Family::Ibeacon);
                    let on_event = self.saved(&id).is_some_and(|s| s.on_event);
                    if let Some(l) = self.live.get_mut(&id) {
                        l.monitored = false;
                        if tag {
                            if l.present == Some(true) {
                                l.away_at =
                                    Some(l.away_at.map_or(now + GONE_HOLD, |t| t.min(now + GONE_HOLD)));
                            }
                        } else if !on_event && l.offline_at.is_none() {
                            l.offline_at = Some(now + OFFLINE_AFTER);
                        }
                    }
                }
            }
        }
    }

    /// The added device an address belongs to: by its own address, or the
    /// address an iBeacon tag was heard from last.
    fn addr_device(&self, a: &Addr) -> Option<String> {
        if let Some(id) = self.by_addr.get(a) {
            return Some(id.clone());
        }
        self.live
            .iter()
            .find(|(_, l)| l.address.as_ref() == Some(a))
            .map(|(id, _)| id.clone())
    }

    fn passive(&self) -> bool {
        matches!(self.radio, State::Listening { passive: true, .. })
    }

    /// Whether an advertisement from this radio comes through BlueZ's
    /// advertisement monitor, which says itself when a device is lost.
    fn monitored(&self, via: u16) -> bool {
        via == BLUEZ && self.passive()
    }

    fn on_advert(&mut self, a: Advert, via: u16) {
        if let Some(id) = self.by_addr.get(&a.address).cloned() {
            self.added_advert(&id, a, via);
            return;
        }
        // An iBeacon tag is known by what it sends, not by its address.
        if let Some(d) = a.manufacturer(ibeacon::COMPANY).and_then(ibeacon::parse)
            && let Some(b) = d.beacon
            && let Some(id) = self.by_beacon.get(&ibeacon::key(&b)).cloned()
        {
            if let Some(l) = self.live.get_mut(&id) {
                l.address = Some(a.address);
            }
            self.added_advert(&id, a, via);
            return;
        }
        // A tag heard again only as a signal, from its last address.
        if !a.has_data()
            && let Some(id) = self.addr_device(&a.address)
        {
            self.added_advert(&id, a, via);
            return;
        }
        if self.flows.is_empty() {
            return;
        }
        self.candidate(a, via);
    }

    /// The name last heard from an address while a conversation listens.
    fn name_of(&self, a: &Addr) -> Option<String> {
        self.names
            .iter()
            .rev()
            .find(|(x, _)| x == a)
            .map(|(_, n)| n.clone())
    }

    fn keep_name(&mut self, a: Addr, name: &str) {
        if let Some(i) = self.names.iter().position(|(x, _)| *x == a) {
            if self.names[i].1 == name {
                return;
            }
            self.names.remove(i);
        }
        if self.names.len() >= MAX_NAMES {
            self.names.pop_front();
        }
        self.names.push_back((a, name.to_owned()));
    }

    /// Keeps what a listening conversation hears, at most `MAX_HEARD`: by
    /// the strongest signal any radio heard it with.
    fn candidate(&mut self, mut a: Advert, via: u16) {
        let now = Instant::now();
        if let Some(n) = a.name.clone() {
            self.keep_name(a.address, &n);
        } else {
            a.name = self.name_of(&a.address);
        }
        let stronger = |old: Option<i16>, new: Option<i16>| match (old, new) {
            (Some(o), Some(n)) => n > o,
            (None, Some(_)) => true,
            _ => false,
        };
        let pos = self.heard.iter().position(|c| c.address == a.address);
        if let Some(i) = pos {
            let c = &mut self.heard[i];
            c.at = now;
            if stronger(c.rssi, a.rssi) {
                c.rssi = a.rssi;
                c.via = via;
            }
            if a.name.is_some() {
                c.name = a.name.clone();
            }
            if !a.has_data() {
                return;
            }
        }
        if !a.has_data() {
            return;
        }
        let Some(heard) = decode::decode(&a, Hint::default()) else {
            return;
        };
        let model = heard.model(&a);
        let Heard { family, result } = heard;
        let key = match &result {
            Ok(Decoded { beacon: Some(b), .. }) => ibeacon::key(b),
            _ => addr_text(&a.address),
        };
        let added =
            self.store.devices.iter().any(|d| {
                d.address.as_deref() == Some(key.as_str()) || d.beacon.as_deref() == Some(key.as_str())
            });
        if added {
            return;
        }
        let pos = self
            .heard
            .iter()
            .position(|c| c.key == key || c.address == a.address);
        let c = Candidate {
            key,
            address: a.address,
            family,
            model,
            name: a.name.clone(),
            rssi: a.rssi,
            via,
            result,
            advert: a,
            at: now,
        };
        match pos {
            Some(i) => {
                let old = &self.heard[i];
                let (rssi, via) = if stronger(old.rssi, c.rssi) {
                    (c.rssi, c.via)
                } else {
                    (old.rssi, old.via)
                };
                let model = c.model.clone().or_else(|| old.model.clone());
                let name = c.name.clone().or_else(|| old.name.clone());
                self.heard[i] = Candidate {
                    rssi,
                    via,
                    name,
                    model,
                    ..c
                };
            }
            None => {
                if self.heard.len() >= MAX_HEARD
                    && let Some(oldest) = self
                        .heard
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, c)| c.at)
                        .map(|(i, _)| i)
                {
                    self.heard.swap_remove(oldest);
                }
                self.heard.push(c);
            }
        }
    }

    /// The device was heard now: online, and present for a tag. Heard by
    /// BlueZ's monitor, which reports a lost device itself, nothing is
    /// timed, unless another radio heard it lately; heard otherwise (a
    /// proxy, BlueZ's discovery), silence for the usual time means away or
    /// offline.
    fn heard_now(&mut self, id: &str, monitored: bool) {
        let Some(s) = self.saved(id) else { return };
        let tag = s.family == Family::Ibeacon;
        let on_event = s.on_event;
        let now = Instant::now();
        if let Some(l) = self.live.get_mut(id) {
            let window = if tag { AWAY_AFTER } else { OFFLINE_AFTER };
            let timer = if tag { &mut l.away_at } else { &mut l.offline_at };
            if monitored {
                l.monitored = true;
                if l.unmonitored_at.is_none_or(|t| now.duration_since(t) >= window) {
                    *timer = None;
                }
            } else {
                l.unmonitored_at = Some(now);
                if tag || !on_event {
                    *timer = Some(now + window);
                }
            }
        }
        if tag {
            self.set_present(id, true);
        } else {
            self.set_online(id, true);
        }
    }

    fn set_online(&mut self, id: &str, online: bool) {
        let Some(l) = self.live.get_mut(id) else { return };
        if l.online == Some(online) {
            return;
        }
        l.online = Some(online);
        let on_event = self
            .saved(id)
            .is_some_and(|s| s.on_event || s.family == Family::Ibeacon);
        if !on_event {
            self.notifier.availability(
                id,
                if online {
                    Availability::Online
                } else {
                    Availability::Offline
                },
            );
        }
    }

    fn set_present(&mut self, id: &str, present: bool) {
        let Some(l) = self.live.get_mut(id) else { return };
        if l.present == Some(present) {
            return;
        }
        l.present = Some(present);
        if !present {
            l.away_at = None;
        }
        self.notifier
            .value(id, "main", "presence", "present", Data::Bool(present));
    }

    fn added_advert(&mut self, id: &str, a: Advert, via: u16) {
        let Some(s) = self.saved(id).cloned() else { return };
        let now = Instant::now();
        let key = s.key.as_deref().and_then(parse_key);
        let heard = if a.has_data() {
            decode::decode(
                &a,
                Hint {
                    family: Some(s.family),
                    model: s.model.as_deref(),
                    key: key.as_ref(),
                },
            )
        } else {
            None
        };
        let mut changed = false;
        if let Some(Heard { result, .. }) = heard {
            match result {
                Ok(d) => {
                    if self.live.get(id).is_some_and(|l| l.problem.is_some()) {
                        if let Some(l) = self.live.get_mut(id) {
                            l.problem = None;
                        }
                        changed = true;
                    }
                    changed |= self.readings(&s, d);
                }
                Err(p) => {
                    let sealed = matches!(p, Problem::NeedsKey | Problem::WrongKey);
                    if let Some(l) = self.live.get_mut(id) {
                        if sealed {
                            l.sealed = Some(a.clone());
                        }
                        if l.problem.as_ref() != Some(&p) {
                            tracing::info!("{id}: {}", problem_words(&p));
                            l.problem = Some(p);
                            changed = true;
                        }
                    }
                }
            }
        }
        if let Some(rssi) = a.rssi {
            self.signal(&s, via, rssi, now);
        }
        let monitored = self.monitored(via);
        self.heard_now(id, monitored);
        if changed {
            self.announce(id);
        }
    }

    /// The signal strength: the strongest of the radios that heard the
    /// device in the last `SIGNAL_EVERY`, sent at most that often unless it
    /// moved by `SIGNAL_JUMP`.
    fn signal(&mut self, s: &Saved, via: u16, rssi: i16, now: Instant) {
        let Some(l) = self.live.get_mut(&s.id) else { return };
        match l.heard_by.iter_mut().find(|(v, _, _)| *v == via) {
            Some(e) => *e = (via, rssi, now),
            None => {
                if l.heard_by.len() > proxy::MAX_PROXIES
                    && let Some(i) = l
                        .heard_by
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, e)| e.2)
                        .map(|(i, _)| i)
                {
                    l.heard_by.swap_remove(i);
                }
                l.heard_by.push((via, rssi, now));
            }
        }
        let rssi = l
            .heard_by
            .iter()
            .filter(|(_, _, at)| now.duration_since(*at) < SIGNAL_EVERY)
            .map(|(_, r, _)| *r)
            .max()
            .unwrap_or(rssi);
        let due = l.signal.is_none_or(|(last, at)| {
            now.duration_since(at) >= SIGNAL_EVERY || (last - rssi).abs() >= SIGNAL_JUMP
        });
        if !due {
            return;
        }
        l.signal = Some((rssi, now));
        let power = l.power_1m;
        self.notifier
            .value(&s.id, "main", "signal", "strength", Data::Number(f64::from(rssi)));
        if s.family == Family::Ibeacon
            && let Some(d) = power.and_then(|p| ibeacon::distance(rssi, p))
        {
            self.notifier
                .value(&s.id, "main", "presence", "distance", Data::Number(d));
        }
    }

    /// Sends what a decoded advertisement holds. Returns whether the
    /// device's description changed (a new reading, a new firmware).
    fn readings(&mut self, s: &Saved, d: Decoded) -> bool {
        let now = Instant::now();
        let Some(l) = self.live.get_mut(&s.id) else {
            return false;
        };
        if let Some(c) = d.counter {
            if l.counter == Some(c) {
                // The same report again.
                return false;
            }
            if d.encrypted
                && let Some(last) = l.counter
                && c < last
                && !(c < 256 && last >= 256)
            {
                tracing::info!(
                    "{}: an encrypted advertisement with an older counter was dropped",
                    s.id
                );
                return false;
            }
            l.counter = Some(c);
        }
        if d.power_1m.is_some() {
            l.power_1m = d.power_1m;
        }
        let mut changed = false;
        if d.firmware.is_some() && l.firmware != d.firmware {
            l.firmware = d.firmware.clone();
            changed = true;
        }
        let mut new_reports = Vec::new();
        let mut measures = d.measures.clone();
        for f in &d.flows {
            if let Some(m) = flow_of(&s.reports, *f) {
                measures.push((1, m));
            }
        }
        for (instance, m) in &measures {
            let (cap, ..) = m.target();
            let part = part_of(*instance, cap);
            let (cap, value, data) = m.target();
            let k = (part.clone(), cap, value);
            let due = match l.sent.get(&k) {
                Some((last, at)) => *last != data || now.duration_since(*at) >= REPEAT,
                None => true,
            };
            if due {
                l.sent.insert(k, (data.clone(), now));
                self.notifier.value(&s.id, &part, cap, value, data);
            }
            new_reports.push((part, cap.to_owned(), value.to_owned()));
        }
        for (button, p) in &d.presses {
            let part = format!("button_{button}");
            let (event, data) = press_event(*p);
            self.notifier.event(&s.id, &part, "button", event, data);
            new_reports.push((part, "button".to_owned(), String::new()));
        }
        let on_event = d.on_event && !s.on_event;
        let fresh: Vec<(String, String, String)> = new_reports
            .into_iter()
            .filter(|r| {
                !s.reports.contains(r)
                    && !typical(s.family, s.model.as_deref())
                        .iter()
                        .any(|(c, v)| r.0 == "main" && r.1 == *c && r.2 == *v)
            })
            .collect();
        if !fresh.is_empty() || on_event {
            if let Some(saved) = self.store.devices.iter_mut().find(|x| x.id == s.id) {
                for r in fresh {
                    if !saved.reports.contains(&r) && saved.reports.len() < 64 {
                        saved.reports.push(r);
                    }
                }
                if on_event {
                    saved.on_event = true;
                }
            }
            self.save();
            changed = true;
        }
        changed
    }

    // ------------------------------------------------------------ requests

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(Err(RpcError::new(
                    if self.saved(&params.device).is_some() {
                        code::UNSUPPORTED_COMMAND
                    } else {
                        code::UNKNOWN_DEVICE
                    },
                    "Bluetooth sensors and beacons only report; they take no commands",
                )));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the Bluetooth module has no long operations",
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

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.store.devices.len();
        self.store.devices.retain(|d| d.id != id);
        if self.store.devices.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.by_addr.retain(|_, d| d != id);
        self.by_beacon.retain(|_, d| d != id);
        self.live.remove(id);
        self.save();
        self.notifier.removed(id);
        self.want_active();
        tracing::info!("removed {id}");
        self.notifier.health(self.health());
        Ok(())
    }

    // ------------------------------------------------------------ set-up

    fn open(&mut self, state: FlowState) -> String {
        let now = Instant::now();
        self.flows.retain(|_, f| now.duration_since(f.at) < FLOW_TTL);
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
        self.flows.insert(id.clone(), Flow { at: now, state });
        id
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.at = Instant::now();
            f.state = state;
        }
    }

    fn close(&mut self, flow_id: &str) {
        self.flows.remove(flow_id);
        if self.flows.is_empty() {
            // What was heard is forgotten with the last conversation.
            self.heard.clear();
        }
        self.want_active();
    }

    fn listen_step(&self) -> Step {
        let mut text = format!(
            "Listening for {} s. Bring the device close to the hub{}; a button press or a change it measures wakes devices that report rarely.",
            self.listen.as_secs(),
            if self.proxies.is_empty() {
                ""
            } else {
                " or to a Bluetooth proxy"
            }
        );
        let proxy_hears = self
            .proxies
            .values()
            .any(|p| matches!(p.link, Link::Listening { .. }));
        if let State::Unavailable(why) = &self.radio
            && !proxy_hears
        {
            text = format!("Nothing can be heard now: {why}");
        }
        waiting("Listening for Bluetooth devices", text)
    }

    fn listen(&mut self, flow_id: &str) -> Step {
        self.set_state(
            flow_id,
            FlowState::Listening {
                until: Instant::now() + self.listen,
            },
        );
        self.want_active();
        self.listen_step()
    }

    fn choose_step(&self) -> Step {
        let mut found: Vec<&Candidate> = self.heard.iter().collect();
        found.sort_by_key(|c| std::cmp::Reverse(c.rssi.unwrap_or(-200)));
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|c| {
                let d = c.result.as_ref().ok();
                let model = c.model.as_deref();
                let mut words = Vec::new();
                words.push(if c.family == Family::Ibeacon {
                    "changes its address".to_owned()
                } else {
                    addr_text(&c.address)
                });
                if let Some(r) = c.rssi {
                    words.push(match self.proxies.get(&c.via) {
                        Some(p) => format!("{r} dBm through {}", p.label),
                        None => format!("{r} dBm"),
                    });
                }
                match &c.result {
                    Ok(d) => {
                        let m: Vec<String> = d.measures.iter().take(3).map(|(_, m)| m.words()).collect();
                        if !m.is_empty() {
                            words.push(m.join(", "));
                        }
                    }
                    Err(p) => words.push(problem_words(p)),
                }
                Choice::new(
                    format!("c:{}", c.key),
                    title(c.family, model, c.name.as_deref(), d),
                )
                .text(words.join(" · "))
            })
            .collect();
        choices.push(Choice::new("again", "Listen again"));
        let text = if found.is_empty() {
            "Nothing that this module reads was heard. Bring the device closer and listen again; a button press or opening its cover often makes it send.".to_owned()
        } else {
            format!(
                "Heard {} device{} that can be added, the strongest signal first.",
                found.len(),
                if found.len() == 1 { "" } else { "s" }
            )
        };
        Step::choice("Which device?", Some(text), choices)
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The added devices cannot be read", Some(why.clone())),
            ));
        }
        match p.flow.as_str() {
            "add" => {
                if self.store.devices.len() >= MAX_DEVICES {
                    return Ok(SetupStep::new(
                        format!("f_{}", homesm_base::ids::random(10)),
                        Step::error(
                            "No more devices can be added",
                            Some(format!(
                                "The module holds at most {MAX_DEVICES} devices. Remove one first."
                            )),
                        ),
                    ));
                }
                let flow_id = self.open(FlowState::Choosing);
                let step = self.listen(&flow_id);
                Ok(SetupStep::new(flow_id, step))
            }
            "key" => {
                let flow_id = self.open(FlowState::PickKeyed);
                Ok(SetupStep::new(flow_id, self.keyed_step()))
            }
            "proxy" => {
                let flow_id = self.open(FlowState::Proxies);
                Ok(SetupStep::new(flow_id, self.proxies_step()))
            }
            other => Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!("no set-up conversation {other}"),
            )),
        }
    }

    fn keyed(&self) -> Vec<&Saved> {
        self.store
            .devices
            .iter()
            .filter(|d| matches!(d.family, Family::Bthome | Family::Xiaomi))
            .collect()
    }

    fn keyed_step(&self) -> Step {
        let list = self.keyed();
        if list.is_empty() {
            return Step::done(
                "No device here uses a key",
                Some("Only encrypted BTHome and Xiaomi devices have one.".into()),
            );
        }
        let choices = list
            .iter()
            .map(|d| {
                Choice::new(d.id.clone(), title(d.family, d.model.as_deref(), None, None)).text(format!(
                    "{}{}",
                    d.address.clone().unwrap_or_default(),
                    match self.live.get(&d.id).and_then(|l| l.problem.as_ref()) {
                        Some(p) => format!(" · {}", problem_words(p)),
                        None => String::new(),
                    }
                ))
            })
            .collect();
        Step::choice(
            "Which device?",
            Some("A device gets a new key when it is paired again with its maker's app.".into()),
            choices,
        )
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
        let input = &p.input;
        let state = flow.state.clone();
        if proxies::of_proxies(&state) {
            // It may answer later, once a proxy has been tried.
            self.proxy_step(flow_id, state, input, reply);
            return;
        }
        let step = match state {
            FlowState::Listening { .. } => self.listen_step(),
            FlowState::Choosing => match picked(input) {
                Some(c) if c == "again" => self.listen(&flow_id),
                Some(c) => match c
                    .strip_prefix("c:")
                    .and_then(|k| self.heard.iter().position(|x| x.key == k))
                {
                    Some(i) => self.pick(&flow_id, i),
                    None => self.choose_step(),
                },
                None => self.choose_step(),
            },
            FlowState::Key { candidate } => {
                let key = input.get("key").and_then(Value::as_str).and_then(parse_key);
                match (key, self.heard.iter().position(|x| x.key == candidate)) {
                    (Some(key), Some(i)) => self.try_key(&flow_id, i, key),
                    (None, _) => key_form("A key is 32 characters, 0–9 and a–f."),
                    (_, None) => {
                        self.set_state(&flow_id, FlowState::Choosing);
                        self.choose_step()
                    }
                }
            }
            FlowState::Failed { back } => {
                let back = *back;
                self.set_state(&flow_id, back.clone());
                match back {
                    FlowState::Key { .. } => key_form("Enter the key again."),
                    FlowState::NewKey { .. } => key_form("Enter the key again."),
                    FlowState::PickKeyed => self.keyed_step(),
                    _ => self.choose_step(),
                }
            }
            FlowState::PickKeyed => match picked(input) {
                Some(id) if self.keyed().iter().any(|d| d.id == id) => {
                    self.set_state(&flow_id, FlowState::NewKey { device: id });
                    key_form("The new key: 32 characters, 0–9 and a–f.")
                }
                _ => self.keyed_step(),
            },
            FlowState::NewKey { device } => {
                match input.get("key").and_then(Value::as_str).and_then(parse_key) {
                    Some(key) => self.new_key(&flow_id, &device, key),
                    None => key_form("A key is 32 characters, 0–9 and a–f."),
                }
            }
            // Handled by `proxy_step`.
            FlowState::Proxies
            | FlowState::ProxyMenu { .. }
            | FlowState::Searching
            | FlowState::ProxyFound { .. }
            | FlowState::ProxyForm { .. }
            | FlowState::Trying => self.proxies_step(),
        };
        self.answer(flow_id, step, reply);
    }

    /// Sends a step, and ends the conversation when it is done.
    fn answer(&mut self, flow_id: String, step: Step, reply: Reply<SetupStep>) {
        if matches!(step.kind, homesm_protocol::StepKind::Done) {
            self.close(&flow_id);
        } else if let Some(f) = self.flows.get_mut(&flow_id) {
            f.at = Instant::now();
        }
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }

    fn pick(&mut self, flow_id: &str, i: usize) -> Step {
        let c = &self.heard[i];
        match &c.result {
            Err(Problem::NeedsKey) | Err(Problem::WrongKey) => {
                let key = c.key.clone();
                let family = c.family;
                self.set_state(flow_id, FlowState::Key { candidate: key });
                key_form(match family {
                    Family::Xiaomi => {
                        "This device encrypts what it sends. Its bind key comes from Xiaomi's cloud, for example with a tool that reads it from the Mi Home account."
                    }
                    _ => "This device encrypts what it sends. Its key is set in the device's firmware.",
                })
            }
            Err(p) => {
                let p = problem_words(p);
                self.set_state(
                    flow_id,
                    FlowState::Failed {
                        back: Box::new(FlowState::Choosing),
                    },
                );
                Step::error("This device cannot be read", Some(p))
            }
            Ok(_) => self.add(flow_id, i, None),
        }
    }

    fn try_key(&mut self, flow_id: &str, i: usize, key: [u8; 16]) -> Step {
        let c = &self.heard[i];
        let hint = Hint {
            family: Some(c.family),
            model: None,
            key: Some(&key),
        };
        match decode::decode(&c.advert, hint).map(|h| h.result) {
            Some(Ok(d)) => {
                self.heard[i].result = Ok(d);
                self.add(flow_id, i, Some(key))
            }
            _ => {
                let back = FlowState::Key {
                    candidate: c.key.clone(),
                };
                self.set_state(flow_id, FlowState::Failed { back: Box::new(back) });
                Step::error(
                    "The key does not fit",
                    Some("What the device sends cannot be opened with this key. Check it, or read the key again if the device was paired anew.".into()),
                )
            }
        }
    }

    fn add(&mut self, flow_id: &str, i: usize, key: Option<[u8; 16]>) -> Step {
        if self.store.devices.len() >= MAX_DEVICES {
            self.close(flow_id);
            return Step::error(
                "No more devices can be added",
                Some(format!(
                    "The module holds at most {MAX_DEVICES} devices. Remove one first."
                )),
            );
        }
        let c = self.heard.swap_remove(i);
        let d = c.result.ok().unwrap_or_default();
        let beacon = d.beacon.as_ref().map(ibeacon::key);
        let address = if beacon.is_some() { None } else { Some(c.address) };
        let model = match c.family {
            Family::Govee => d
                .model
                .clone()
                .or_else(|| c.name.as_deref().and_then(govee::model_from_name)),
            Family::Bthome => c.name.clone(),
            _ => d.model.clone().or(c.model.clone()),
        };
        let id = device_id(address.as_ref(), beacon.as_deref());
        let mut reports: Vec<(String, String, String)> = Vec::new();
        for (inst, m) in &d.measures {
            let (cap, value, _) = m.target();
            let r = (part_of(*inst, cap), cap.to_owned(), value.to_owned());
            if !reports.contains(&r) {
                reports.push(r);
            }
        }
        for (b, _) in &d.presses {
            reports.push((format!("button_{b}"), "button".into(), String::new()));
        }
        let saved = Saved {
            id: id.clone(),
            family: c.family,
            address: address.as_ref().map(addr_text),
            beacon,
            model,
            key: key.map(|k| adv::hex(&k)),
            on_event: d.on_event,
            reports,
        };
        let t = title(saved.family, saved.model.as_deref(), c.name.as_deref(), Some(&d));
        self.store.devices.retain(|x| x.id != id);
        self.store.devices.push(saved.clone());
        self.save();
        self.index(&saved);
        let live = self.live.entry(id.clone()).or_default();
        live.power_1m = d.power_1m;
        if saved.family == Family::Ibeacon {
            live.address = Some(c.address);
        }
        self.announce(&id);
        // What it said while listening becomes its first readings.
        let s = saved.clone();
        self.readings(&s, d);
        if let Some(r) = c.rssi {
            self.signal(&s, c.via, r, Instant::now());
        }
        let monitored = self.monitored(c.via);
        self.heard_now(&id, monitored);
        self.want_active();
        tracing::info!("added {id} ({t})");
        self.notifier.health(self.health());
        Step::done(
            format!("{t} added"),
            Some("It is among the devices now: give it a name and a room there.".into()),
        )
    }

    fn new_key(&mut self, flow_id: &str, device: &str, key: [u8; 16]) -> Step {
        let Some(s) = self.saved(device).cloned() else {
            return Step::done("The device is gone", None);
        };
        let sealed = self.live.get(device).and_then(|l| l.sealed.clone());
        if let Some(a) = sealed {
            let hint = Hint {
                family: Some(s.family),
                model: s.model.as_deref(),
                key: Some(&key),
            };
            if !matches!(decode::decode(&a, hint).map(|h| h.result), Some(Ok(_))) {
                self.set_state(
                    flow_id,
                    FlowState::Failed {
                        back: Box::new(FlowState::NewKey {
                            device: device.to_owned(),
                        }),
                    },
                );
                return Step::error(
                    "The key does not fit",
                    Some("The device's last advertisement cannot be opened with this key.".into()),
                );
            }
        }
        if let Some(d) = self.store.devices.iter_mut().find(|d| d.id == device) {
            d.key = Some(adv::hex(&key));
        }
        self.save();
        if let Some(l) = self.live.get_mut(device) {
            l.problem = None;
            l.counter = None;
        }
        self.announce(device);
        Step::done(
            "The key is changed",
            Some("The device's next advertisements are read with it.".into()),
        )
    }
}

#[cfg(test)]
mod tests;
