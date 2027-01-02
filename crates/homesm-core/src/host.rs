//! The module host (architecture.md, "What the host gives a module, and
//! what it watches"): starts each enabled module as a process of its own,
//! connects to it over the module protocol, restarts it after 5 s, 30 s,
//! then 2 minutes, and leaves it stopped after three failures within ten
//! minutes. One that is there and answers nothing ([`SILENCE`]) has failed
//! as one that stopped. A program of the administrator's own that is away
//! is waited for instead, and counts no failure (module-protocol.md, "A
//! developer module"). It shows each module's state, memory, CPU time and
//! last log lines.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use homesm_protocol::rpc::Contents;
use homesm_protocol::{self as proto, Received, RpcError, code, method, rpc};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::core::{Config, Core, lock};
use crate::events::Topic;
use crate::model::RadioKey;

/// Log lines kept per module.
const LOG_LINES: usize = 50;
/// The most of one line of a module's error output that is held while it
/// comes: a module that writes no line break fills no memory.
const LOG_LINE_BYTES: usize = 4 * 1024;
/// Calls waiting to be sent to one module.
const CALLS: usize = 256;
/// Set-up conversations remembered (flow id → module).
pub const FLOWS: usize = 64;
/// The longest id of a set-up conversation the core takes from a module.
pub const MAX_FLOW_ID: usize = 128;
const FAILURES_WINDOW: i64 = 10 * MINUTE;
const MAX_FAILURES: usize = 3;
/// The pauses before a developer module that is away is looked for again,
/// in seconds: the first, the second, and every one after them.
const AWAY_PAUSES: [u32; 3] = [5, 30, 60];
/// How long, in seconds, a developer module's program must have run before
/// its going away starts the pauses from the first again. One that ran
/// for less (a program that crashes as it starts and is started again by
/// its service manager) goes on to the next pause, so that it is looked for
/// once a minute at most, and its new start is written in the activity log
/// and told to the rules only once that run has lasted as long (`session`).
const STEADY_RUN: u32 = 60;
/// How long, in seconds, a module may say nothing before the core asks
/// whether it is there: a WebSocket ping, which the module kit answers by
/// itself, as a WebSocket library does. A module whose devices report is
/// never asked.
const SILENCE: u32 = 60;
/// How long, in seconds, a module has for its answer to a ping, and for
/// taking a message the core writes to it.
const ANSWER: u32 = 30;
/// The pings in a row a module leaves unanswered before it is taken as
/// frozen. More than one: on a machine that slept, the time of the next look
/// is long past when it wakes, and the module gets its time to answer anew.
const PINGS: u8 = 2;
/// Why a frozen module failed, as it is shown.
const FROZEN: &str = "stopped answering";
/// How long what started a module waits for its start ("Link a
/// calendar", the calendars' move): past the deadlines of the start's own
/// steps (its socket 10 s, `hello` and each snapshot 10 s), so that a
/// machine busy with other work is waited for and only a start that
/// failed ends the wait early.
pub const START_WAIT_MS: u64 = 60_000;
/// What a module started from this program finds in its environment: the musl builds'
/// allocator (mimalloc, `crates/homesm/src/main.rs`) commits the pages of its larger blocks as
/// they fill, not whole when they are taken, so that the module's memory cap (`RLIMIT_DATA`)
/// counts what it uses. The allocator reads this option once, as the process starts, and has
/// no compiled-in default for it (`.cargo/config.toml` has the others); a program that does
/// not use mimalloc ignores it. The module of this program that a service manager starts (the
/// phones module) has the same option in its service files (`packaging/`).
const ALLOCATOR_ENV: (&str, &str) = ("MIMALLOC_PAGE_COMMIT_ON_DEMAND", "1");

#[derive(Debug, Clone)]
pub struct ModuleConf {
    pub id: String,
    pub enabled: bool,
    pub program: Option<PathBuf>,
    pub memory_mib: Option<u64>,
}

/// The modules this program knows.
struct Known {
    id: &'static str,
    name: &'static str,
    /// A role of this executable, or None for a program of its own.
    role: Option<&'static str>,
    memory_mib: u64,
    /// How its devices are connected, the cards of "Add a device" that turn
    /// it on: what the module says in `hello` once it ran. The simulated
    /// module has none, so that no card turns it on.
    connects: &'static [&'static str],
    /// Names people look for when they add one of its devices.
    brands: &'static [&'static str],
    /// Offered only where this holds: hardware the module needs.
    needs: Option<fn() -> bool>,
    /// A tunnel module: it carries visitors in from a tunnel, through the
    /// tunnel door (tunnel_door.rs), whose address it is given as
    /// `--core-tunnel <ip:port>`.
    tunnel: bool,
    /// Its program serves more than one module and is told which one it is
    /// started as: `--id <id>`.
    names_id: bool,
}

/// What this core knows of a module before it runs: how its devices are
/// connected and the names people look for. Each module says the same in
/// its `hello`; a test of the program checks that they agree.
pub fn known(id: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    KNOWN.iter().find(|k| k.id == id).map(|k| (k.connects, k.brands))
}

/// Whether `id` is one of HomeSM's own: a module this program knows,
/// installed on this machine or not, or one of the core's own, whose devices
/// the core makes itself. No developer module takes such an id
/// (developer.rs).
pub fn own_id(id: &str) -> bool {
    KNOWN.iter().any(|k| k.id == id)
        // The ids of the apps (apps.rs).
        || id.starts_with("app_")
        || [
            crate::calendars::MODULE,
            crate::helpers::MODULE,
            crate::lists::MODULE,
            crate::machine::MODULE,
            crate::radar::MODULE,
            crate::energy::device::MODULE,
        ]
        .contains(&id)
}

/// The names of HomeSM's own modules, every one this program knows: a
/// developer module is not kept under one of them (developer.rs).
pub fn own_names() -> Vec<&'static str> {
    KNOWN.iter().map(|k| k.name).collect()
}

/// Whether this machine has infrared (a kernel LIRC device), or simulated
/// infrared is asked for (`HOMESM_HUB_FAKE_IR=1`, for development).
fn has_infrared() -> bool {
    std::env::var("HOMESM_HUB_FAKE_IR").is_ok_and(|v| v == "1")
        || std::fs::read_dir("/sys/class/lirc").is_ok_and(|mut d| d.next().is_some())
}

const KNOWN: &[Known] = &[
    Known {
        id: "sim",
        name: "Simulated devices",
        role: Some("sim"),
        memory_mib: 64,
        connects: &[],
        brands: &["Simulated devices"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "homes",
        name: "Other homes",
        role: Some("homes"),
        memory_mib: 32,
        connects: &["home"],
        brands: &[],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "wled",
        name: "WLED",
        role: Some("wled"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["WLED"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "described",
        name: "Described devices",
        role: Some("described"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Modbus", "MQTT", "Eastron"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "shelly",
        name: "Shelly",
        role: Some("shelly"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Shelly"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "esphome",
        name: "ESPHome",
        role: Some("esphome"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["ESPHome", "Athom", "Apollo Automation", "M5Stack"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "hub",
        name: "Hub hardware",
        role: Some("hub"),
        memory_mib: 32,
        connects: &["infrared", "service", "home"],
        brands: &["SMLIGHT", "SMHUB"],
        needs: Some(has_infrared),
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "hue",
        name: "Philips Hue",
        role: Some("hue"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Philips Hue"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "zigbee",
        name: "Zigbee",
        role: None,
        memory_mib: 48,
        connects: &["zigbee"],
        brands: &[
            "Aqara",
            "IKEA",
            "Philips Hue",
            "Tuya",
            "Sonoff",
            "Xiaomi",
            "Innr",
            "Ledvance",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "zwave",
        name: "Z-Wave",
        role: None,
        memory_mib: 48,
        connects: &["zwave"],
        brands: &[
            "Aeotec",
            "Fibaro",
            "Zooz",
            "Inovelli",
            "Heatit",
            "Qubino",
            "Shelly Wave",
            "Yale",
            "Danfoss",
            "Popp",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "matter",
        name: "Matter",
        role: None,
        memory_mib: 64,
        connects: &["matter"],
        brands: &[
            "Eve",
            "Nanoleaf",
            "Aqara",
            "IKEA",
            "Philips Hue",
            "TP-Link Tapo",
            "Meross",
            "SwitchBot",
            "Govee",
            "WiZ",
            "Yeelight",
            "Netatmo",
            "Ecobee",
            "Nuki",
            "Yale",
            "Shelly",
            "Onvis",
            "Leviton",
            "Sonoff",
            "Tuya",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "thread",
        name: "Thread",
        role: None,
        memory_mib: 32,
        connects: &["thread"],
        brands: &[],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "tailscale",
        name: "Tailscale",
        role: None,
        memory_mib: 16,
        // Not a way to connect devices: it puts the hub on a tailnet.
        connects: &[],
        brands: &[],
        needs: None,
        tunnel: true,
        names_id: false,
    },
    Known {
        id: "wireguard",
        name: "WireGuard VPN",
        // The Tailscale module's program (tssm), started as its second kind.
        role: None,
        memory_mib: 16,
        // Not a way to connect devices: a tunnel to a server of the person's own.
        connects: &[],
        brands: &[],
        needs: None,
        tunnel: true,
        names_id: true,
    },
    Known {
        id: "ddns",
        name: "Dynamic DNS",
        role: Some("ddns"),
        memory_mib: 32,
        // Not a way to connect devices: it keeps a name pointing at the
        // home's internet address.
        connects: &[],
        brands: &[],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "upnp",
        name: "Sonos, media players and routers",
        role: Some("upnp"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Sonos", "Denon", "Marantz", "Yamaha", "DLNA", "FRITZ!Box"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "online",
        name: "Online services",
        role: Some("online"),
        memory_mib: 32,
        connects: &["service"],
        brands: &[
            "MET Norway",
            "Forecast.Solar",
            "Electricity Maps",
            "Energy-Charts",
            "radio-browser.info",
            "Anthropic",
            "Claude",
            "Google Gemini",
            "ElevenLabs",
            "OpenWeatherMap",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "calsync",
        name: "Calendars",
        role: Some("calsync"),
        // Its store and the providers' answers; 4 MiB typical (A91).
        memory_mib: 24,
        connects: &["service"],
        brands: &[
            "Google Calendar",
            "Outlook",
            "iCloud",
            "Nextcloud",
            "Fastmail",
            "CalDAV",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "cast",
        name: "Google Cast",
        role: Some("cast"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Google Nest", "Google Home", "Chromecast"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "bluetooth",
        name: "Bluetooth",
        role: Some("bluetooth"),
        memory_mib: 32,
        // Offered everywhere: it also hears through ESPHome Bluetooth proxies
        // on the network, on a machine without an adapter of its own.
        connects: &["bluetooth"],
        brands: &[
            "Xiaomi",
            "Govee",
            "RuuviTag",
            "BTHome",
            "Shelly BLU",
            "iBeacon",
            "SwitchBot",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "tv",
        name: "TVs",
        role: Some("tv"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &[
            "LG",
            "Samsung",
            "Android TV",
            "Google TV",
            "Sony",
            "Philips",
            "TCL",
            "Nvidia Shield",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "messages",
        name: "Messages",
        role: Some("messages"),
        memory_mib: 32,
        connects: &["service"],
        brands: &[
            "Telegram",
            "Slack",
            "Microsoft Teams",
            "Element",
            "Matrix",
            "Email",
            "ntfy",
            "Pushover",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "tuya",
        name: "Tuya (Smart Life)",
        role: Some("tuya"),
        memory_mib: 64,
        connects: &["service"],
        brands: &[
            "Tuya",
            "Smart Life",
            "Tuya Smart",
            "LSC Smart Connect",
            "Lidl Silvercrest",
            "Nedis",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "camera",
        name: "Cameras",
        role: Some("camera"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &[
            "Reolink",
            "ONVIF",
            "Hikvision",
            "Dahua",
            "Amcrest",
            "Axis",
            "TP-Link Tapo",
            "IP camera",
            "RTSP",
            "MJPEG",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "tasmota",
        name: "Tasmota",
        role: Some("tasmota"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Tasmota", "Sonoff", "Athom", "Nous"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "mqtt",
        name: "MQTT devices",
        role: Some("mqtt"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["Zigbee2MQTT", "MQTT"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "printer",
        name: "Printers",
        role: Some("printer"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["HP", "Canon", "Epson", "Brother", "Kyocera", "Lexmark", "Xerox"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "tplink",
        name: "TP-Link Kasa and Tapo",
        role: Some("tplink"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["TP-Link", "Kasa", "Tapo"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "broadlink",
        name: "Broadlink remotes",
        role: Some("broadlink"),
        memory_mib: 32,
        connects: &["lan", "infrared"],
        brands: &["Broadlink"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "p1",
        name: "P1 smart meters",
        role: Some("p1"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &[
            "P1 smart meter",
            "HomeWizard",
            "DSMR",
            "Fluvius",
            "Iskra",
            "Kaifa",
            "Landis+Gyr",
            "Sagemcom",
            "Kamstrup",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "solar",
        name: "Solar and batteries",
        role: Some("solar"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &[
            "SunSpec",
            "Fronius",
            "Tesla Powerwall",
            "Huawei",
            "Sungrow",
            "SMA",
            "SolarEdge",
            "KOSTAL",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "commands",
        name: "Commands",
        // A process of its own: it starts programs, which no other module shares.
        role: Some("commands"),
        memory_mib: 32,
        connects: &["home"],
        brands: &["Shell command", "Command line"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "influxdb",
        name: "InfluxDB export",
        // A consumer of the API, as any tool: it reads with a person's token.
        role: Some("influxdb"),
        memory_mib: 64,
        connects: &["lan", "service"],
        brands: &["InfluxDB"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "mqttsm",
        name: "MQTT broker",
        role: Some("mqttsm"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["MQTT"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "smlight",
        name: "SMLIGHT devices",
        role: Some("smlight"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["SMLIGHT", "SLZB", "SMHUB"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "phones",
        name: "Phones on the Wi-Fi",
        role: Some("phones"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["iPhone", "Android"],
        // It reads the Linux kernel's neighbour table.
        needs: Some(is_linux),
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "unifi",
        name: "UniFi",
        role: Some("unifi"),
        memory_mib: 64,
        connects: &["lan"],
        brands: &["UniFi", "Ubiquiti", "UniFi Protect", "UniFi Network"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "fritz",
        name: "FRITZ!Box",
        role: Some("fritz"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["FRITZ!Box", "AVM", "FRITZ!DECT", "FRITZ!SmartHome"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "servers",
        name: "Home servers",
        role: Some("servers"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &[
            "Synology",
            "Network UPS Tools",
            "APC",
            "Eaton",
            "CyberPower",
            "AdGuard Home",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "nettools",
        name: "Network tools",
        role: Some("nettools"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &["Ping", "Wake on LAN", "Internet speed test"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "charging",
        name: "EV chargers",
        role: Some("charging"),
        memory_mib: 32,
        connects: &["lan"],
        brands: &[
            "OCPP", "evcc", "Wallbox", "Easee", "go-e", "ABB", "Alfen", "Zaptec",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "smartthings",
        name: "SmartThings",
        role: Some("smartthings"),
        memory_mib: 32,
        connects: &["service"],
        brands: &["SmartThings", "Samsung SmartThings", "Samsung", "Aeotec"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "homeconnect",
        name: "Home Connect",
        role: Some("homeconnect"),
        memory_mib: 32,
        connects: &["service"],
        brands: &[
            "Home Connect",
            "Bosch",
            "Siemens",
            "Neff",
            "Gaggenau",
            "Thermador",
            "Balay",
            "Constructa",
            "Pitsos",
            "Profilo",
        ],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "thinq",
        name: "LG ThinQ",
        role: Some("thinq"),
        memory_mib: 32,
        connects: &["service"],
        brands: &["LG", "LG ThinQ", "ThinQ"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "ring",
        name: "Ring",
        role: Some("ring"),
        memory_mib: 32,
        connects: &["service"],
        brands: &["Ring", "Ring Alarm"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "roborock",
        name: "Roborock",
        role: Some("roborock"),
        memory_mib: 32,
        connects: &["service"],
        brands: &["Roborock"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "alexa",
        name: "Alexa Devices",
        role: Some("alexa"),
        memory_mib: 64,
        connects: &["service"],
        brands: &["Amazon Alexa", "Alexa", "Amazon Echo", "Echo Show"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "spotify",
        name: "Spotify",
        role: Some("spotify"),
        memory_mib: 32,
        connects: &["service"],
        brands: &["Spotify", "Spotify Connect"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
    Known {
        id: "cars",
        name: "Cars",
        role: Some("cars"),
        memory_mib: 64,
        connects: &["service"],
        brands: &["Tesla", "Volvo", "Škoda", "Skoda", "BMW", "MINI"],
        needs: None,
        tunnel: false,
        names_id: false,
    },
];

/// Whether this machine runs Linux, for modules that read its kernel.
fn is_linux() -> bool {
    cfg!(target_os = "linux")
}

/// The modules whose devices get what they report from the internet: a rule
/// that uses one of their devices needs the internet (rules.md, "Where it
/// runs, what it needs"), unless the device says it is reached at home
/// (`local`). Tuya's devices are signed in, listed and pushed
/// through Tuya's cloud, even those also reached at home, and so are
/// Roborock's; the other makers' clouds reach their devices only there. The
/// network tools' speed test measures the internet; its ping and Wake on LAN
/// say they are local.
const NEEDS_INTERNET: &[&str] = &[
    "online",
    "calsync",
    "messages",
    "tuya",
    "nettools",
    "smartthings",
    "homeconnect",
    "thinq",
    "ring",
    "roborock",
    "alexa",
    "spotify",
    "cars",
];

/// Whether the devices of a module need the internet.
pub fn needs_internet(module: &str) -> bool {
    NEEDS_INTERNET.contains(&module)
}

pub struct Call {
    pub method: &'static str,
    pub params: Json,
    /// When it was asked, and until when an answer is waited for: a call
    /// still in the queue then is never written ([`Call::due`]).
    pub asked: Instant,
    pub until: Instant,
    /// Set before it is written to the module: the module never gets one
    /// whose caller gave up and finds it unset.
    pub written: Arc<AtomicBool>,
    pub reply: oneshot::Sender<Result<Json, RpcError>>,
}

impl Call {
    /// Whether it may be written to the module now: whoever asked still
    /// waits for it and its time has not passed while it was in the queue
    /// (the module's snapshots were read, or it was started again). A
    /// command that waited is given what is left of its own time.
    fn due(&mut self) -> bool {
        // Marked first: whoever gives up looks at the mark after closing
        // `reply`, so that no command is written and taken for one that
        // was not.
        self.written.store(true, Ordering::SeqCst);
        if self.reply.is_closed() || Instant::now() >= self.until {
            return false;
        }
        if self.method == method::COMMAND
            && let Some(d) = self.params.get("deadline_ms").and_then(Json::as_u64)
        {
            let waited = u64::try_from(self.asked.elapsed().as_millis()).unwrap_or(u64::MAX);
            let left = d.saturating_sub(waited);
            if left == 0 {
                return false;
            }
            self.params["deadline_ms"] = json!(left);
        }
        true
    }
}

/// Why a request to a module has no result.
#[derive(Debug)]
pub enum NoAnswer {
    /// The module refused it, or did not get it and never will.
    Refused(RpcError),
    /// The module has it and did not answer in time, or its connection
    /// ended first: it may have carried it out, or do so yet.
    Open(RpcError),
}

impl From<NoAnswer> for RpcError {
    fn from(n: NoAnswer) -> RpcError {
        match n {
            NoAnswer::Refused(e) | NoAnswer::Open(e) => e,
        }
    }
}

enum Control {
    Restart,
    Stop,
}

pub struct ModRt {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub state: String,
    pub detail: Option<String>,
    /// Why a developer module's program is waited for, as the API gives it
    /// (`Module.waiting`): present only in the state `waiting`.
    pub waiting: Option<Json>,
    pub role: Option<String>,
    pub program: Option<PathBuf>,
    /// A developer module: a program of the administrator's own, which the
    /// core connects to and never starts (developer.rs). It has no role, no
    /// program and no memory cap.
    pub developer: bool,
    /// An app from the Marketplace: a program from someone else, started as
    /// every module with a program of its own is (apps.rs).
    pub app: Option<crate::apps::AppInfo>,
    pub cap_mib: u64,
    pub pid: Option<u32>,
    pub started: Option<i64>,
    pub failures: VecDeque<i64>,
    pub offers: Vec<String>,
    pub setup: Vec<proto::SetupFlow>,
    /// How its devices are connected, and the names people look for: what
    /// the module said in `hello`, or what this core knows of it.
    pub connects: Vec<String>,
    pub brands: Vec<String>,
    pub networks: Vec<proto::Network>,
    pub log: VecDeque<String>,
    /// A developer module whose program's last run was shorter than
    /// [`STEADY_RUN`]: its next start is written in the activity log and
    /// told to the rules only once that run has lasted as long.
    brief: bool,
    /// Whether a developer module's program's present run has lasted
    /// [`STEADY_RUN`]: set by `session`'s own timer, the one measure of a
    /// run's length, which `supervise` reads when the run ends.
    lasted: bool,
    /// When the log last said that something this module sent was past a
    /// limit ([`Host::may_warn`]).
    warned: i64,
    calls: Option<mpsc::Sender<Call>>,
    control: Option<mpsc::Sender<Control>>,
    /// Which start `calls` and `control` are of, and whose turn it is: a
    /// start that comes while the last run still ends waits for its end.
    run: u64,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl ModRt {
    /// A module that is stopped and has said nothing yet.
    fn stopped(id: &str, name: &str, enabled: bool, cap_mib: u64) -> ModRt {
        ModRt {
            id: id.into(),
            name: name.into(),
            version: String::new(),
            enabled,
            state: "stopped".into(),
            detail: None,
            waiting: None,
            role: None,
            program: None,
            developer: false,
            app: None,
            cap_mib,
            pid: None,
            started: None,
            failures: VecDeque::new(),
            offers: Vec::new(),
            setup: Vec::new(),
            connects: Vec::new(),
            brands: Vec::new(),
            networks: Vec::new(),
            log: VecDeque::new(),
            brief: false,
            lasted: false,
            warned: 0,
            calls: None,
            control: None,
            run: 0,
            turn: Arc::default(),
        }
    }

    /// An installed app, stopped (apps.rs).
    pub(crate) fn app(conf: crate::apps::AppConf) -> ModRt {
        let name = crate::developer::name_of(&conf.info.item, &conf.name, &own_names());
        ModRt {
            version: conf.version,
            app: Some(conf.info),
            program: conf.program,
            ..ModRt::stopped(&conf.module, &name, conf.enabled, conf.memory_mib)
        }
    }

    /// The app this module is, as it can be put back.
    pub(crate) fn app_conf(&self) -> crate::apps::AppConf {
        crate::apps::AppConf {
            module: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            enabled: self.enabled,
            memory_mib: self.cap_mib,
            program: self.program.clone(),
            info: self.app.clone().unwrap_or_default(),
        }
    }

    /// Whether a task of the host's still runs it, starts it, or ends it.
    pub(crate) fn is_busy(&self) -> bool {
        self.calls.is_some()
    }

    /// Whether it is someone else's program, whose words about itself are
    /// bounded: a developer module, or an app.
    fn foreign(&self) -> bool {
        self.developer || self.app.is_some()
    }

    /// Keeps a line of its log, at most the last [`LOG_LINES`].
    pub(crate) fn log_line(&mut self, line: String) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }
}

pub struct Host {
    pub mods: Mutex<BTreeMap<String, ModRt>>,
    /// Set-up conversations: flow id, module, the person who started it.
    /// A conversation is its module's from the answer that first names it
    /// ([`Host::bind_flow`]): no other module's message moves it.
    flows: Mutex<VecDeque<(String, String, Option<String>)>>,
    /// The latest step of each set-up conversation that moved by itself:
    /// only of the conversations among `flows`, so at most [`FLOWS`].
    pub flow_steps: Mutex<HashMap<String, Json>>,
    /// When the core last asked a module to read a device again
    /// (`device.refresh`), by module and its id there: at most
    /// [`REFRESHED`] devices, each at most every [`REFRESH_EVERY_MS`].
    refreshed: Mutex<HashMap<(String, String), i64>>,
    /// Reconnect conversations in progress (`crate::reconnect`).
    pub reconnects: crate::reconnect::Recs,
    /// The developer modules that were named when the core started: those
    /// taken, which are among `mods`, and those refused (developer.rs).
    pub developer: crate::developer::Developer,
    /// The length of one second of a developer module's pauses
    /// ([`AWAY_PAUSES`], [`STEADY_RUN`]), in milliseconds: 1,000, and less
    /// only in the tests, which then see every pause in less time.
    away_second_ms: std::sync::atomic::AtomicU64,
    /// The length of one second of [`SILENCE`] and [`ANSWER`], in
    /// milliseconds: 1,000, and less only in the tests.
    watch_second_ms: std::sync::atomic::AtomicU64,
}

/// A device is read again at most once a minute.
pub const REFRESH_EVERY_MS: i64 = 60_000;
/// Devices whose last `device.refresh` the core keeps; past it, a device that
/// is back is not read again until older ones expire.
pub const REFRESHED: usize = 2_000;

impl Host {
    /// Whether the log says now that something module `id` sent was past a
    /// limit: at most once a minute for each module, so that one that keeps
    /// sending it does not fill the log.
    pub fn may_warn(&self, id: &str) -> bool {
        let now = now_ms();
        lock(&self.mods).get_mut(id).is_none_or(|m| {
            let may = now - m.warned >= MINUTE;
            if may {
                m.warned = now;
            }
            may
        })
    }

    pub fn new(cfg: &Config, confs: Vec<ModuleConf>) -> Host {
        let mut mods = BTreeMap::new();
        for k in KNOWN {
            let conf = confs.iter().find(|c| c.id == k.id);
            let program = if k.role.is_none() {
                conf.and_then(|c| c.program.clone()).or_else(|| match k.id {
                    "zigbee" => cfg.zeesm.clone(),
                    "zwave" => cfg.zwsm.clone(),
                    "matter" => cfg.mtsm.clone(),
                    "thread" => cfg.thsm.clone(),
                    // One program, two modules: the second is told its id (`names_id`).
                    "tailscale" | "wireguard" => cfg.tssm.clone(),
                    _ => None,
                })
            } else {
                None
            };
            if k.role.is_none() && program.is_none() {
                continue; // its program (zeesm, zwsm, mtsm, thsm, tssm) is not installed
            }
            if k.needs.is_some_and(|needs| !needs()) {
                continue; // the hardware is not here
            }
            mods.insert(
                k.id.to_owned(),
                ModRt {
                    role: k.role.map(Into::into),
                    program,
                    connects: k.connects.iter().map(|c| (*c).to_owned()).collect(),
                    brands: k.brands.iter().map(|b| (*b).to_owned()).collect(),
                    ..ModRt::stopped(
                        k.id,
                        k.name,
                        conf.is_some_and(|c| c.enabled),
                        conf.and_then(|c| c.memory_mib).unwrap_or(k.memory_mib),
                    )
                },
            );
        }
        // The developer modules named at the start. One is on unless an
        // administrator turned it off; what the database says of a program
        // or a memory cap is not read for it.
        let developer =
            crate::developer::settle(&cfg.developer, &cfg.data_dir, &cfg.runtime_dir, &|id| own_id(id));
        for id in &developer.modules {
            let endpoint = proto::transport::developer_endpoint_for(&cfg.runtime_dir, id);
            tracing::warn!(
                "developer module '{id}': a program of the administrator's own, checked by nobody, was \
                 named; HomeSM looks for it at {endpoint} and never starts it"
            );
            let enabled = confs.iter().find(|c| c.id == *id).is_none_or(|c| c.enabled);
            mods.insert(
                id.clone(),
                ModRt {
                    developer: true,
                    ..ModRt::stopped(id, id, enabled, 0)
                },
            );
        }
        Host {
            mods: Mutex::new(mods),
            flows: Mutex::new(VecDeque::new()),
            flow_steps: Mutex::new(HashMap::new()),
            refreshed: Mutex::new(HashMap::new()),
            reconnects: crate::reconnect::Recs::default(),
            developer,
            away_second_ms: std::sync::atomic::AtomicU64::new(1_000),
            watch_second_ms: std::sync::atomic::AtomicU64::new(1_000),
        }
    }

    /// The length of a second of a developer module's pauses
    /// ([`Host::away_second_ms`]).
    fn away_second(&self) -> Duration {
        Duration::from_millis(self.away_second_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// The length of a second of a module's silence
    /// ([`Host::watch_second_ms`]).
    fn watch_second(&self) -> Duration {
        Duration::from_millis(self.watch_second_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Whether a developer module is attached: one named at the start that
    /// is turned on, in a core that is not in the safe mode, whether or not
    /// its program answers at the moment; and any the core connects to or
    /// looks for, whatever its switch says. Every page says so while it
    /// holds (`System.developer_mode`).
    pub fn developer_mode(core: &Core) -> bool {
        let safe = core.is_safe_mode();
        lock(&core.host.mods)
            .values()
            .any(|m| m.developer && (m.control.is_some() || (m.enabled && !safe)))
    }

    /// Whether the core may connect to the developer module `id` now: it is
    /// turned on, and the core is not in the safe mode. Looked at where it
    /// is started and again before each step of connecting.
    fn developer_may_attach(core: &Core, id: &str) -> bool {
        !core.is_safe_mode() && lock(&core.host.mods).get(id).is_some_and(|m| m.enabled)
    }

    /// Whether `id` is a developer module.
    pub fn is_developer(&self, id: &str) -> bool {
        lock(&self.mods).get(id).is_some_and(|m| m.developer)
    }

    /// Starts every enabled module (none in safe mode).
    pub fn start_enabled(core: &Arc<Core>) {
        if core.is_safe_mode() {
            return;
        }
        let ids: Vec<String> = lock(&core.host.mods)
            .values()
            .filter(|m| m.enabled)
            .map(|m| m.id.clone())
            .collect();
        for id in ids {
            Host::start(core, &id);
        }
    }

    pub fn start(core: &Arc<Core>, id: &str) {
        // A demo starts the simulated module and no other (demo.rs): no
        // module that reaches a network runs there.
        if core.is_demo() && id != crate::demo::MODULE {
            return;
        }
        let mut mods = lock(&core.host.mods);
        let Some(m) = mods.get_mut(id) else { return };
        if m.control.is_some() {
            return;
        }
        // Whoever asks: no program of the administrator's own is connected
        // to in the safe mode, and none that is turned off. The safe mode is
        // read with the modules held, so that a start and the stop of all
        // modules cannot pass each other.
        if m.foreign() && (core.is_safe_mode() || !m.enabled) {
            return;
        }
        // An app the catalogue withdrew or blocks, or whose files change (apps.rs).
        if m.app.as_ref().is_some_and(|a| a.stopped.is_some() || a.changing) {
            return;
        }
        let (ctx, crx) = mpsc::channel(4);
        let (calls_tx, calls_rx) = mpsc::channel(CALLS);
        m.control = Some(ctx);
        m.calls = Some(calls_tx);
        m.failures.clear();
        m.state = "starting".into();
        m.detail = None;
        m.waiting = None;
        static RUNS: AtomicU64 = AtomicU64::new(1);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        m.run = run;
        let turn = m.turn.clone();
        let core2 = core.clone();
        let id2 = id.to_owned();
        tokio::spawn(async move {
            let _turn = turn.lock().await;
            supervise(core2, id2, run, crx, calls_rx).await;
        });
    }

    pub async fn stop(core: &Arc<Core>, id: &str) {
        let ctl = lock(&core.host.mods).get_mut(id).and_then(|m| m.control.take());
        if let Some(c) = ctl {
            let _ = c.send(Control::Stop).await;
        }
    }

    /// Whether the module `id` is turned on.
    pub fn is_enabled(&self, id: &str) -> bool {
        lock(&self.mods).get(id).is_some_and(|m| m.enabled)
    }

    pub async fn restart(core: &Arc<Core>, id: &str) -> bool {
        let ctl = lock(&core.host.mods).get(id).and_then(|m| m.control.clone());
        match ctl {
            Some(c) => c.send(Control::Restart).await.is_ok(),
            None => {
                Host::start(core, id);
                true
            }
        }
    }

    pub async fn stop_all(core: &Arc<Core>) {
        let ids: Vec<String> = lock(&core.host.mods).keys().cloned().collect();
        for id in ids {
            Host::stop(core, &id).await;
        }
        // Give modules a moment to save and exit.
        for _ in 0..30 {
            let running = lock(&core.host.mods).values().any(|m| m.pid.is_some());
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Sends a request to a module and waits for its answer.
    pub async fn call(
        &self,
        id: &str,
        method: &'static str,
        params: Json,
        timeout_ms: u64,
    ) -> Result<Json, RpcError> {
        Ok(self.ask(id, method, params, timeout_ms).await?)
    }

    /// [`Host::call`], which says of a request without a result whether the
    /// module has it.
    pub async fn ask(
        &self,
        id: &str,
        method: &'static str,
        params: Json,
        timeout_ms: u64,
    ) -> Result<Json, NoAnswer> {
        let tx = self.calls_of(id).map_err(NoAnswer::Refused)?;
        let (reply, rx) = oneshot::channel();
        let asked = Instant::now();
        let until = asked + Duration::from_millis(timeout_ms);
        let written = Arc::new(AtomicBool::new(false));
        tx.try_send(Call {
            method,
            params,
            asked,
            until,
            written: written.clone(),
            reply,
        })
        .map_err(|_| NoAnswer::Refused(RpcError::new(code::BUSY, "too many requests")))?;
        let e = match tokio::time::timeout_at(until + Duration::from_secs(1), rx).await {
            Ok(Ok(r)) => return r.map_err(NoAnswer::Refused),
            Ok(Err(_)) if Instant::now() < until => {
                RpcError::new(code::NOT_READY, "the module's connection ended")
            }
            Ok(Err(_)) | Err(_) => RpcError::new(code::BUSY, "the module did not answer in time"),
        };
        Err(if written.load(Ordering::SeqCst) {
            NoAnswer::Open(e)
        } else {
            NoAnswer::Refused(e)
        })
    }

    /// The queue of a module that takes requests.
    fn calls_of(&self, id: &str) -> Result<mpsc::Sender<Call>, RpcError> {
        let mods = lock(&self.mods);
        let m = mods
            .get(id)
            .ok_or_else(|| RpcError::new(code::NOT_READY, format!("no module {id}")))?;
        // A module that says it is failing is connected and answers: its
        // only network failed, and restarting or setting it up again is
        // what a person does then.
        if !matches!(m.state.as_str(), "running" | "degraded" | "failing") {
            return Err(RpcError::new(
                code::NOT_READY,
                format!("the module {id} is {}", m.state),
            ));
        }
        m.calls
            .clone()
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the module is not running"))
    }

    /// A set-up conversation's step from a module: `setup.start` or
    /// `setup.step`, answered with only the fields this core knows.
    pub async fn setup_call(&self, id: &str, method: &'static str, params: Json) -> Result<Json, RpcError> {
        known_step(self.call(id, method, params, proto::REQUEST_TIMEOUT_MS).await?)
    }

    /// Notes who started the conversation `flow_id` of `module`. A
    /// conversation that is another module's stays that module's.
    pub fn remember_flow(&self, flow_id: &str, module: &str, person: Option<&str>) {
        let mut f = lock(&self.flows);
        if f.iter().any(|(fid, m, _)| fid == flow_id && m != module) {
            return;
        }
        f.retain(|(fid, _, _)| fid != flow_id);
        if f.len() >= FLOWS {
            f.pop_front();
        }
        f.push_back((flow_id.to_owned(), module.to_owned(), person.map(str::to_owned)));
    }

    /// Makes the conversation `flow_id` this module's, when a module's
    /// answer to `setup.start` or `setup.step` names it: answers false when
    /// it is another module's already. Done where the answer is read, before
    /// the module's next message: a step it sends by itself right after is
    /// taken.
    fn bind_flow(&self, flow_id: &str, module: &str) -> bool {
        if flow_id.is_empty() || flow_id.chars().count() > MAX_FLOW_ID {
            return false;
        }
        let mut f = lock(&self.flows);
        match f.iter().find(|(fid, _, _)| fid == flow_id) {
            Some((_, m, _)) => m == module,
            None => {
                if f.len() >= FLOWS {
                    f.pop_front();
                }
                f.push_back((flow_id.to_owned(), module.to_owned(), None));
                true
            }
        }
    }

    pub fn flow_module(&self, flow_id: &str) -> Option<String> {
        lock(&self.flows)
            .iter()
            .find(|(f, _, _)| f == flow_id)
            .map(|(_, m, _)| m.clone())
    }

    pub(crate) fn flow_person(&self, flow_id: &str) -> Option<String> {
        lock(&self.flows)
            .iter()
            .find(|(f, _, _)| f == flow_id)
            .and_then(|(_, _, p)| p.clone())
    }

    /// Whether a device that is back may be read again now, and if so notes
    /// that it is: at most once every [`REFRESH_EVERY_MS`], for at most
    /// [`REFRESHED`] devices at a time.
    pub fn may_refresh(&self, module: &str, device: &str, now: i64) -> bool {
        let mut r = lock(&self.refreshed);
        let key = (module.to_owned(), device.to_owned());
        if r.get(&key).is_some_and(|t| now - t < REFRESH_EVERY_MS) {
            return false;
        }
        if r.len() >= REFRESHED {
            r.retain(|_, t| now - *t < REFRESH_EVERY_MS);
            if r.len() >= REFRESHED {
                return false;
            }
        }
        r.insert(key, now);
        true
    }

    /// Whether a module offered `what` in its `hello` (`setup`, `replace` …).
    pub fn offers(&self, id: &str, what: &str) -> bool {
        lock(&self.mods)
            .get(id)
            .is_some_and(|m| m.offers.iter().any(|o| o == what))
    }

    /// Waits until the module `id` runs, at most `ms`: told by the
    /// modules' topic, not asked again and again. Whether it runs.
    pub async fn wait_running(core: &Arc<Core>, id: &str, ms: u64) -> bool {
        let mut rx = core.bus.subscribe();
        if core.host.is_running(id) {
            return true;
        }
        let end = tokio::time::Instant::now() + Duration::from_millis(ms);
        loop {
            match tokio::time::timeout_at(end, rx.recv()).await {
                Ok(Ok(e)) if matches!(e.topic, Topic::Modules) && core.host.is_running(id) => return true,
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    if core.host.is_running(id) {
                        return true;
                    }
                }
                Ok(Err(_)) | Err(_) => return core.host.is_running(id),
            }
        }
    }

    /// Waits until the module `id` has started, however long its start
    /// takes on a busy machine, at most `ms`: whether it runs. Each step of
    /// a start has its own deadline (its socket, `hello`, the snapshots); a
    /// start that failed, or a module stopped meanwhile, ends the wait at
    /// once. Told by the modules' topic, not asked again and again.
    pub async fn wait_started(core: &Arc<Core>, id: &str, ms: u64) -> bool {
        let mut rx = core.bus.subscribe();
        let end = tokio::time::Instant::now() + Duration::from_millis(ms);
        loop {
            match core.host.starting(id) {
                Some(true) => {}
                Some(false) => return core.host.is_running(id),
                None => return false,
            }
            match tokio::time::timeout_at(end, rx.recv()).await {
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(_)) | Err(_) => return core.host.is_running(id),
            }
        }
    }

    /// Whether the module `id` is still starting (its first try, with no
    /// failure said), or no longer (running, failed, stopped); `None` for
    /// no such module.
    fn starting(&self, id: &str) -> Option<bool> {
        lock(&self.mods)
            .get(id)
            .map(|m| m.state == "starting" && m.detail.is_none())
    }

    pub fn is_running(&self, id: &str) -> bool {
        lock(&self.mods)
            .get(id)
            .is_some_and(|m| m.state == "running" || m.state == "degraded")
    }

    pub fn json(&self, core: &Core, id: &str) -> Option<Json> {
        let (devices, places) = {
            let model = lock(&core.model);
            let n = model.devices.values().filter(|d| d.module == id).count();
            (n, model.radio_places.clone())
        };
        let mods = lock(&self.mods);
        let m = mods.get(id)?;
        Some(in_demo(
            core,
            installed_brands(core, module_json(m, devices, &places)),
        ))
    }

    pub fn list_json(&self, core: &Core) -> Vec<Json> {
        let (counts, places) = {
            let model = lock(&core.model);
            let mut c: HashMap<String, usize> = HashMap::new();
            for d in model.devices.values() {
                *c.entry(d.module.clone()).or_insert(0) += 1;
            }
            (c, model.radio_places.clone())
        };
        lock(&self.mods)
            .values()
            .map(|m| {
                in_demo(
                    core,
                    installed_brands(
                        core,
                        module_json(m, counts.get(&m.id).copied().unwrap_or(0), &places),
                    ),
                )
            })
            .collect()
    }
}

/// The module for described devices, with the makers and models of the
/// home's own descriptions and then of those installed from the marketplace
/// after its own brands: "Add a device" then lists them, and a person finds
/// the way on from a description they wrote or an item they installed.
/// `own_brands` and `market_brands` say of each which description it is,
/// the choice of the module's conversation that adds a device, and
/// `market_brands` the label of the item it came with, which "Add a device"
/// shows under it ("Yours" under one of the home's own).
fn installed_brands(core: &Core, mut module: Json) -> Json {
    if module["id"] != crate::marketplace::DESCRIBED {
        return module;
    }
    let own = core.market.own_brands();
    let installed = core.market.brands();
    if let Some(brands) = module["brands"].as_array_mut() {
        for brand in own
            .iter()
            .map(|b| &b.brand)
            .chain(installed.iter().map(|b| &b.brand))
        {
            let brand = json!(brand);
            if !brands.contains(&brand) {
                brands.push(brand);
            }
        }
    }
    if !own.is_empty() {
        module["own_brands"] = json!(own);
    }
    if !installed.is_empty() {
        module["market_brands"] = json!(installed);
    }
    module
}

/// A module as a demo shows it: every module but the simulated one cannot
/// be turned on there (`available` false).
fn in_demo(core: &Core, mut module: Json) -> Json {
    if core.is_demo() && module["id"] != crate::demo::MODULE {
        module["available"] = json!(false);
    }
    module
}

/// A set-up step as a module sent it, with only the fields this core knows:
/// what a module of a later release adds is left out before the step goes
/// on to the UI.
pub fn known_step(step: Json) -> Result<Json, RpcError> {
    step_json(serde_json::from_value(step))
}

fn step_json(step: serde_json::Result<proto::SetupStep>) -> Result<Json, RpcError> {
    step.and_then(serde_json::to_value).map_err(|e| {
        RpcError::new(
            code::INTERNAL,
            format!("the module's set-up step cannot be read: {e}"),
        )
    })
}

/// The calendars' module's conversation that links a calendar.
const CALSYNC_LINK: &str = "link_calendar";

/// A module as the API answers it; its radios with the rooms people put
/// them in (`places`, of every module).
fn module_json(m: &ModRt, devices: usize, places: &BTreeMap<RadioKey, String>) -> Json {
    let now = now_ms();
    let restarts = m.failures.iter().filter(|t| now - **t < FAILURES_WINDOW).count();
    let mut networks = json!(m.networks);
    for n in networks.as_array_mut().into_iter().flatten() {
        let net = n["id"].as_str().unwrap_or_default().to_owned();
        for r in n
            .get_mut("radios")
            .and_then(Json::as_array_mut)
            .into_iter()
            .flatten()
        {
            let key = (
                m.id.clone(),
                net.clone(),
                r["id"].as_str().unwrap_or_default().to_owned(),
            );
            if let Some(p) = places.get(&key) {
                r["place"] = json!(p);
            }
        }
    }
    // "Link a calendar" is offered while the calendars' module is stopped
    // too: the core starts it for the conversation (api.md, "Synced
    // calendars"). Its other conversations come with its hello.
    let stopped_calsync;
    let setup = if m.id == crate::calendars::SYNC_MODULE && m.setup.is_empty() && !m.developer {
        stopped_calsync =
            [proto::SetupFlow::new(CALSYNC_LINK, "Link a calendar").purpose(proto::purpose::ADD)];
        &stopped_calsync[..]
    } else {
        &m.setup[..]
    };
    let mut v = json!({
        "id": m.id, "name": m.name, "version": m.version, "enabled": m.enabled, "state": m.state,
        "memory_cap_bytes": m.cap_mib * 1024 * 1024, "restarts": restarts, "devices": devices,
        "offers": m.offers, "setup": setup.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
        "setup_flows": setup,
        "connects": m.connects, "brands": m.brands,
        "networks": networks,
    });
    if m.developer {
        // The core holds a program of the administrator's own to no cap.
        v["developer"] = json!(true);
        if let Some(o) = v.as_object_mut() {
            o.remove("memory_cap_bytes");
        }
    }
    if let Some(app) = &m.app {
        v["app"] = app.json();
    }
    if let Some(d) = &m.detail {
        v["detail"] = json!(d);
    }
    if m.state == "waiting"
        && let Some(w) = &m.waiting
    {
        v["waiting"] = w.clone();
    }
    if let Some(t) = m.started {
        v["started"] = json!(format_rfc3339(t));
    }
    if let Some((mem, cpu)) = m.pid.and_then(process_usage) {
        v["memory_bytes"] = json!(mem);
        v["cpu_seconds"] = json!(cpu);
    }
    if m.state == "stopped_after_failures" && !m.log.is_empty() {
        v["log"] = json!(m.log.iter().rev().take(10).rev().collect::<Vec<_>>());
    }
    v
}

/// Private memory in bytes and CPU seconds of a process, where the host
/// tells them (Linux: `/proc`).
fn process_usage(pid: u32) -> Option<(u64, f64)> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let kib = |name: &str| -> Option<u64> {
            let line = status.lines().find(|l| l.starts_with(name))?;
            line.split_whitespace().nth(1)?.parse().ok()
        };
        // Private memory: anonymous pages (heap, stacks), the part only
        // this process holds.
        let mem = kib("RssAnon:").or_else(|| kib("VmRSS:"))? * 1024;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after = stat.rsplit_once(')')?.1;
        let fields: Vec<&str> = after.split_whitespace().collect();
        let utime: f64 = fields.get(11)?.parse().ok()?;
        let stime: f64 = fields.get(12)?.parse().ok()?;
        Some((mem, (utime + stime) / 100.0))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

fn set_state(core: &Core, id: &str, state: &str, detail: Option<String>) {
    {
        let mut mods = lock(&core.host.mods);
        let Some(m) = mods.get_mut(id) else { return };
        // What a program of the administrator's own, or an app, says of its
        // state is its own words: bounded as its name is.
        let detail = match detail {
            Some(d) if m.foreign() => Some(crate::developer::said(&d, crate::developer::MAX_DETAIL)),
            d => d,
        };
        if m.state == state && m.detail == detail {
            return;
        }
        m.state = state.into();
        m.detail = detail;
        m.waiting = None;
    }
    if let Some(j) = core.host.json(core, id) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// A developer module's program is waited for: the state `waiting`, why as
/// data (`Module.waiting`) and the same in English in `detail`, told on the
/// bus once.
fn set_waiting(core: &Core, id: &str, why: &Away, pause: u32) {
    {
        let mut mods = lock(&core.host.mods);
        let Some(m) = mods.get_mut(id) else { return };
        let detail = Some(crate::developer::said(
            &format!("{}; looking again in {pause} s", why.shown()),
            crate::developer::MAX_DETAIL,
        ));
        let waiting = Some(why.waiting(pause));
        if m.state == "waiting" && m.detail == detail && m.waiting == waiting {
            return;
        }
        m.state = "waiting".into();
        m.detail = detail;
        m.waiting = waiting;
    }
    if let Some(j) = core.host.json(core, id) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// The end of the start `run`, which was asked to stop. What a start after
/// it put there is that one's own.
fn stopped_run(core: &Core, id: &str, run: u64) {
    match lock(&core.host.mods).get_mut(id) {
        Some(m) if m.run == run => {
            m.calls = None;
            m.control = None;
            m.started = None;
        }
        _ => return,
    }
    // The state is set there, and told on the bus: a page that turned the
    // module off a moment ago still shows it running, and what waits for
    // the module to stop is woken by it.
    set_state(core, id, "stopped", None);
}

async fn supervise(
    core: Arc<Core>,
    id: String,
    run: u64,
    mut control: mpsc::Receiver<Control>,
    mut calls: mpsc::Receiver<Call>,
) {
    // How many times in a row a developer module's program was away since
    // it last ran; while it is, its state stays `waiting` between tries.
    let mut away = 0usize;
    if let Some(m) = lock(&core.host.mods).get_mut(&id) {
        m.brief = false;
    }
    loop {
        if away == 0 {
            set_state(&core, &id, "starting", None);
        }
        let outcome = run_once(&core, &id, &mut control, &mut calls).await;
        let second = core.host.away_second();
        // Whether a program of the administrator's own ran, and whether it
        // ran for as long as STEADY_RUN, before it went away. The length is
        // the one `session`'s timer measured (`lasted`), so that the row it
        // wrote and the pauses here never disagree, whatever the wall clock
        // does meanwhile.
        let (ran, steady) = {
            let mut mods = lock(&core.host.mods);
            match mods.get_mut(&id) {
                Some(m) => {
                    m.pid = None;
                    // A program of the administrator's own that is not
                    // connected now does not run, as far as HomeSM can say.
                    let started = if m.developer && !matches!(outcome, Outcome::Stopped | Outcome::Restart) {
                        m.started.take()
                    } else {
                        None
                    };
                    let steady = started.is_some() && m.lasted;
                    m.lasted = false;
                    if started.is_some() {
                        m.brief = !steady;
                    }
                    if matches!(outcome, Outcome::Stopped | Outcome::Restart) {
                        m.brief = false;
                    }
                    (started.is_some(), steady)
                }
                None => (false, false),
            }
        };
        core.module_disconnected(&id);
        match outcome {
            Outcome::Stopped => return stopped_run(&core, &id, run),
            Outcome::Restart => {
                away = 0;
                continue;
            }
            Outcome::Away(why) => {
                // Waited for, not failed: looked for again after 5 s, 30 s,
                // then once a minute, for as long as it is turned on. A
                // program that ran for a while starts the pauses again; one
                // that went away soon after it started goes on to the next,
                // so that a program that keeps crashing is looked for once
                // a minute at most.
                if steady {
                    away = 0;
                }
                if away == 0 {
                    tracing::info!(
                        "developer module {id}: {}; HomeSM waits for the program",
                        why.logged()
                    );
                } else if ran {
                    tracing::debug!("developer module {id}: {} soon after it started", why.logged());
                }
                let pause = AWAY_PAUSES[away.min(AWAY_PAUSES.len() - 1)];
                away += 1;
                // The screen gets HomeSM's reason alone.
                set_waiting(&core, &id, &why, pause);
                tokio::select! {
                    _ = tokio::time::sleep(second * pause) => {}
                    c = control.recv() => match c {
                        // A restart looks at once, and starts the pauses
                        // from the first again.
                        Some(Control::Restart) => {
                            away = 0;
                            if let Some(m) = lock(&core.host.mods).get_mut(&id) {
                                m.brief = false;
                            }
                        }
                        _ => return stopped_run(&core, &id, run),
                    }
                }
            }
            Outcome::Failed(reason) => {
                away = 0;
                let reason = if core.host.is_developer(&id) {
                    crate::developer::said(&reason, crate::developer::MAX_DETAIL)
                } else {
                    reason
                };
                let now = now_ms();
                let (count, log) = {
                    let mut mods = lock(&core.host.mods);
                    let Some(m) = mods.get_mut(&id) else { return };
                    m.failures.push_back(now);
                    while m.failures.front().is_some_and(|t| now - t > FAILURES_WINDOW) {
                        m.failures.pop_front();
                    }
                    (
                        m.failures.len(),
                        m.log.iter().rev().take(3).cloned().collect::<Vec<_>>(),
                    )
                };
                tracing::warn!("module {id} failed: {reason}");
                core.activity(
                    "module",
                    None,
                    None,
                    None,
                    Some(&id),
                    None,
                    Some("failed"),
                    None,
                    Some(reason.clone()),
                );
                crate::automation::system(&core, "module_failed", Some(&id));
                if count >= MAX_FAILURES {
                    let detail = stopped_detail(&reason, log);
                    set_state(&core, &id, "stopped_after_failures", Some(detail));
                    // Wait until someone starts it again.
                    match control.recv().await {
                        Some(Control::Restart) => {
                            if let Some(m) = lock(&core.host.mods).get_mut(&id) {
                                m.failures.clear();
                            }
                            continue;
                        }
                        _ => return stopped_run(&core, &id, run),
                    }
                }
                let pause = match count {
                    1 => 5,
                    2 => 30,
                    _ => 120,
                };
                set_state(
                    &core,
                    &id,
                    "starting",
                    Some(format!("{reason}; starting again in {pause} s")),
                );
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(pause)) => {}
                    c = control.recv() => match c {
                        Some(Control::Restart) => {}
                        _ => return stopped_run(&core, &id, run),
                    }
                }
            }
        }
    }
}

/// What a module left stopped after its failures says: the last failure's
/// reason and its last lines, newest last (`log` holds them newest first).
/// A module whose output HomeSM does not read, one it connects to, has no
/// last lines to name.
fn stopped_detail(reason: &str, log: Vec<String>) -> String {
    if log.is_empty() {
        reason.to_owned()
    } else {
        format!(
            "{reason}. Last lines: {}",
            log.into_iter().rev().collect::<Vec<_>>().join(" | ")
        )
    }
}

enum Outcome {
    Stopped,
    Restart,
    Failed(String),
    /// A developer module's program is away: no socket, a connection
    /// refused, or a connection that ended. Waited for, not counted.
    Away(Away),
}

/// Why a developer module's program is taken as away. The screen gets
/// HomeSM's own sentence ([`Away::shown`]); what the library said goes to
/// HomeSM's log only.
#[derive(Debug)]
enum Away {
    /// No socket at the place HomeSM looks.
    NoSocket(String),
    /// A socket there that refuses the connection.
    NoAnswer(String),
    /// A connection that ended, with what ended it.
    Closed(String),
}

impl Away {
    /// The module's `detail` while it is waited for, before when HomeSM looks again.
    fn shown(&self) -> String {
        match self {
            Away::NoSocket(at) => format!("your program is not running: no socket at {at}"),
            Away::NoAnswer(at) => format!("your program is not running: nothing answers at {at}"),
            Away::Closed(_) => "your program closed the connection".to_owned(),
        }
    }

    /// The module's `waiting` (`Module.waiting`): the reason, the path with
    /// the first two, and the seconds until HomeSM looks again.
    fn waiting(&self, again_s: u32) -> Json {
        match self {
            Away::NoSocket(at) => json!({"reason": "no_socket", "path": at, "again_s": again_s}),
            Away::NoAnswer(at) => json!({"reason": "no_answer", "path": at, "again_s": again_s}),
            Away::Closed(_) => json!({"reason": "closed", "again_s": again_s}),
        }
    }

    /// The line in HomeSM's log: the sentence, and what the library said.
    fn logged(&self) -> String {
        match self {
            Away::Closed(why) => format!("{} ({why})", self.shown()),
            _ => self.shown(),
        }
    }
}

/// Why a connection to a module ended.
enum Ended {
    /// The connection closed or broke: the module went away.
    Gone(String),
    /// The module answered wrongly, or not in time.
    Wrong(String),
}

impl From<String> for Ended {
    fn from(e: String) -> Ended {
        Ended::Wrong(e)
    }
}

impl Ended {
    fn text(self) -> String {
        match self {
            Ended::Gone(e) | Ended::Wrong(e) => e,
        }
    }
}

/// Whether an error of the WebSocket is the connection's end (closed, reset
/// or broken), not a module that spoke wrongly.
fn connection_ended(e: &tokio_tungstenite::tungstenite::Error) -> bool {
    use tokio_tungstenite::tungstenite::Error as E;
    use tokio_tungstenite::tungstenite::error::ProtocolError as P;
    matches!(
        e,
        E::ConnectionClosed
            | E::AlreadyClosed
            | E::Io(_)
            | E::Protocol(P::ResetWithoutClosingHandshake)
            // The other end closed before the WebSocket's handshake ended.
            | E::Protocol(P::HandshakeIncomplete)
    )
}

/// An error of the WebSocket as the end of a connection.
fn ended(e: tokio_tungstenite::tungstenite::Error) -> Ended {
    if connection_ended(&e) {
        Ended::Gone(e.to_string())
    } else {
        Ended::Wrong(e.to_string())
    }
}

/// What a module the core starts is told beyond its socket, folder and
/// cap, by the module table: its id, when its program serves more than one
/// module (`--id`); where the tunnel door is, for a tunnel module
/// (`--core-tunnel`), which cannot start while the door is not open; where
/// the API is, for the InfluxDB export, which reads the home through it with
/// a person's token (`--core-http`); HomeSM's own broker's socket, for the
/// modules that talk MQTT and offer it as the home's broker (`--mqtt`).
fn more_arguments(
    id: &str,
    cfg: &Config,
    door: Option<std::net::SocketAddr>,
) -> Result<Vec<std::ffi::OsString>, String> {
    let mut more: Vec<std::ffi::OsString> = Vec::new();
    let known = KNOWN.iter().find(|k| k.id == id);
    if known.is_some_and(|k| k.names_id) {
        more.extend(["--id".into(), id.into()]);
    }
    if known.is_some_and(|k| k.tunnel) {
        let door = door.ok_or("the tunnel door is not open")?;
        more.extend(["--core-tunnel".into(), door.to_string().into()]);
    }
    if id == "influxdb" {
        more.extend(["--core-http".into(), cfg.listen.clone().into()]);
    }
    if cfg!(unix) && matches!(id, "described" | "tasmota" | "mqtt") {
        // In the MQTT broker module's data folder.
        let socket = cfg.data_dir.join("modules").join("mqttsm").join("mqttsm.sock");
        more.extend(["--mqtt".into(), socket.into()]);
    }
    Ok(more)
}

/// The command that starts a module's program: without what the program a service manager
/// started told the core about an update (`crate::update::LAUNCH_ENV`).
fn module_command(program: &std::path::Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(program);
    for name in crate::update::LAUNCH_ENV {
        c.env_remove(name);
    }
    c
}

/// The command that starts the module `role` built into this program, `exe`, with the
/// allocator's option of [`ALLOCATOR_ENV`].
fn own_module(exe: &std::path::Path, role: &str) -> tokio::process::Command {
    let mut c = module_command(exe);
    c.args(["module", role]).env(ALLOCATOR_ENV.0, ALLOCATOR_ENV.1);
    c
}

async fn run_once(
    core: &Arc<Core>,
    id: &str,
    control: &mut mpsc::Receiver<Control>,
    calls: &mut mpsc::Receiver<Call>,
) -> Outcome {
    let (role, program, cap, developer, foreign) = {
        let mods = lock(&core.host.mods);
        let Some(m) = mods.get(id) else {
            return Outcome::Stopped;
        };
        (
            m.role.clone(),
            m.program.clone(),
            m.cap_mib,
            m.developer,
            m.foreign(),
        )
    };
    if developer {
        // A program of the administrator's own: connected to at its own
        // socket, never started, given no folder and no option.
        let endpoint = proto::transport::developer_endpoint_for(&core.cfg.runtime_dir, id);
        return attach(core, id, &endpoint, true, control, calls).await;
    }
    let endpoint = proto::transport::endpoint_for(&core.cfg.runtime_dir, id);
    let data = core.cfg.data_dir.join("modules").join(id);
    if let Err(e) = std::fs::create_dir_all(&data) {
        return Outcome::Failed(format!("cannot create its data folder: {e}"));
    }
    if core.cfg.service_modules.iter().any(|m| m == id) {
        return attach(core, id, &endpoint, false, control, calls).await;
    }
    let mut cmd = match (&role, &program) {
        (Some(role), _) => own_module(&core.cfg.exe, role),
        (None, Some(p)) => {
            let mut c = module_command(p);
            c.arg("module");
            c
        }
        // An app whose home was restored on another kind of machine.
        (None, None) if foreign => {
            return Outcome::Failed(
                "it has no program for this kind of machine: remove it and install it again".into(),
            );
        }
        (None, None) => return Outcome::Failed("no program to start".into()),
    };
    cmd.arg("--endpoint")
        .arg(&endpoint)
        .arg("--data")
        .arg(&data)
        .arg("--memory-mib")
        .arg(cap.to_string());
    match more_arguments(id, &core.cfg, core.tunnel_door.get().copied()) {
        Ok(more) => {
            cmd.args(more);
        }
        Err(e) => return Outcome::Failed(e),
    }
    if id == crate::commands::PROGRAMS
        && let Some(mask) = crate::private::service_mask()
    {
        // The programs an administrator defines keep the file mask HomeSM
        // was started with, not the closed one HomeSM gives itself
        // (private.rs).
        cmd.env(crate::private::MASK_ENV, format!("{mask:o}"));
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // A terminal tells all of its process group that its window was closed or Ctrl+C pressed.
    // The module is not of that group: the core stops it in order, as in any other stop.
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(format!("cannot start: {e}")),
    };
    // The module ends when this pipe closes, also if the core dies.
    let mut stdin = child.stdin.take();
    {
        let mut mods = lock(&core.host.mods);
        if let Some(m) = mods.get_mut(id) {
            m.pid = child.id();
            m.started = Some(now_ms());
        }
    }
    if let Some(stderr) = child.stderr.take() {
        let core2 = core.clone();
        let id2 = id.to_owned();
        tokio::spawn(async move {
            let mut stderr = tokio::io::BufReader::new(stderr);
            while let Ok(Some(line)) = log_line(&mut stderr).await {
                let line = String::from_utf8_lossy(&line);
                let line: String = if foreign {
                    crate::developer::said(&line, 400)
                } else {
                    line.chars().take(400).collect()
                };
                tracing::debug!("[{id2}] {line}");
                if let Some(m) = lock(&core2.host.mods).get_mut(&id2) {
                    m.log_line(line);
                }
            }
        });
    }
    // Wait for the module's socket: it binds it as it starts.
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(Some(status)) = child.try_wait() {
            return Outcome::Failed(format!("exited at start ({status})"));
        }
        match proto::transport::connect(&endpoint).await {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let Some(stream) = stream else {
        let _ = child.kill().await;
        return Outcome::Failed("did not open its socket within 10 s".into());
    };
    let ws = match open_ws(stream).await {
        Ok(ws) => ws,
        Err(e) => {
            let _ = child.kill().await;
            return Outcome::Failed(format!("the connection failed: {e}"));
        }
    };
    let result = tokio::select! {
        r = session(core, id, ws, calls) => r.map_err(Ended::text),
        c = control.recv() => {
            // Closing its input asks one of our own modules to stop.
            stdin = None;
            match c {
                Some(Control::Restart) => Err("restart".to_string()),
                _ => Err("stop".to_string()),
            }
        },
        status = child.wait() => Err(format!("exited ({})", status.map(|s| s.to_string()).unwrap_or_default())),
    };
    let wanted = match &result {
        Err(r) if r == "stop" => Some(Outcome::Stopped),
        Err(r) if r == "restart" => Some(Outcome::Restart),
        _ => None,
    };
    drop(stdin);
    // Give it two seconds to exit by itself, then end it.
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    match wanted {
        Some(o) => o,
        None => Outcome::Failed(match result {
            Ok(()) => "the connection closed".into(),
            Err(e) => e,
        }),
    }
}

/// A module the service manager runs (`Config::service_modules`), with a
/// right the core must not hold (the phones module's `CAP_NET_RAW`): the
/// core connects to its socket and never starts it. Stopping it here ends
/// the connection, and the module then does nothing until a core connects
/// again; restarting it connects again. Its process is the one at the other
/// end of the socket, whose memory and CPU time are shown as any module's;
/// its log is the service manager's.
///
/// A developer module (`developer`) is attached the same way, at its own
/// socket. On Unix the core goes on only when the process that listens
/// there runs as the one user the developer modules' folder was made for
/// (developer.rs).
async fn attach(
    core: &Arc<Core>,
    id: &str,
    endpoint: &str,
    developer: bool,
    control: &mut mpsc::Receiver<Control>,
    calls: &mut mpsc::Receiver<Call>,
) -> Outcome {
    let mut stream = None;
    if developer {
        // A program of the administrator's own is connected to only while
        // it is turned on and the core is not in the safe mode: what asked
        // for this start read both earlier. It is tried once here; one that
        // is not there is waited for (`supervise`).
        if !Host::developer_may_attach(core, id) {
            return Outcome::Stopped;
        }
        match proto::transport::connect(endpoint).await {
            Ok(s) => stream = Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Outcome::Away(Away::NoSocket(endpoint.to_owned()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                return Outcome::Away(Away::NoAnswer(endpoint.to_owned()));
            }
            // On Windows, a pipe whose every instance stayed busy for the
            // second `connect` waits: the program is there and takes no
            // connection, which is a refused one.
            #[cfg(windows)]
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Outcome::Away(Away::NoAnswer(endpoint.to_owned()));
            }
            Err(e) => return Outcome::Failed(format!("cannot connect to {endpoint}: {e}")),
        }
    } else {
        for _ in 0..100 {
            match proto::transport::connect(endpoint).await {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
    let Some(stream) = stream else {
        return Outcome::Failed(format!(
            "its service is not running: no socket at {endpoint} within 10 s"
        ));
    };
    #[cfg(unix)]
    if developer {
        let listens = stream.peer_cred().ok().map(|c| c.uid());
        let made_for = core.host.developer.uid;
        if listens.is_none() || listens != made_for {
            let reason = match (listens, made_for) {
                (Some(uid), Some(only)) => format!(
                    "the program at {endpoint} runs as user {uid}; HomeSM takes only one that runs as user {only}"
                ),
                _ => format!("the user of the program at {endpoint} cannot be read"),
            };
            set_state(core, id, "incompatible", Some(reason.clone()));
            return Outcome::Failed(reason);
        }
    }
    #[cfg(unix)]
    let pid = stream
        .peer_cred()
        .ok()
        .and_then(|c| c.pid())
        .and_then(|p| u32::try_from(p).ok());
    #[cfg(not(unix))]
    let pid = None;
    {
        let mut mods = lock(&core.host.mods);
        if let Some(m) = mods.get_mut(id) {
            m.pid = pid;
            // A program of the administrator's own runs, as far as HomeSM
            // can say, once its `hello` and snapshots were read (`session`).
            m.started = (!developer).then(now_ms);
        }
    }
    let ws = match open_ws(stream).await {
        Ok(ws) => ws,
        Err(e) => {
            let gone = e
                .get_ref()
                .and_then(|i| i.downcast_ref::<tokio_tungstenite::tungstenite::Error>())
                .is_some_and(connection_ended);
            let reason = format!("the connection failed: {e}");
            return if developer && gone {
                Outcome::Away(Away::Closed(reason))
            } else {
                Outcome::Failed(reason)
            };
        }
    };
    // And once more before anything is asked of it.
    if developer && !Host::developer_may_attach(core, id) {
        return Outcome::Stopped;
    }
    tokio::select! {
        r = session(core, id, ws, calls) => match r {
            // A program of the administrator's own whose connection ended
            // is away; one that answered wrongly failed.
            Err(Ended::Gone(e)) if developer => Outcome::Away(Away::Closed(e)),
            Err(e) => Outcome::Failed(e.text()),
            Ok(()) => Outcome::Failed("the connection closed".into()),
        },
        c = control.recv() => match c {
            Some(Control::Restart) => Outcome::Restart,
            _ => Outcome::Stopped,
        },
    }
}

type Ws = tokio_tungstenite::WebSocketStream<proto::transport::ClientStream>;

/// Opens the WebSocket to a module that listens. A program that froze after
/// it opened its socket takes the connection and never answers it.
async fn open_ws(stream: proto::transport::ClientStream) -> std::io::Result<Ws> {
    match tokio::time::timeout(Duration::from_secs(10), proto::transport::ws_client(stream)).await {
        Ok(ws) => ws,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "no answer within 10 s",
        )),
    }
}

/// Writes one message to a module that runs. One that reads nothing fills
/// its socket, and the core would wait for it for ever: it has [`ANSWER`].
async fn write(
    core: &Core,
    sink: &mut futures_util::stream::SplitSink<Ws, Message>,
    msg: Message,
) -> Result<(), Ended> {
    match tokio::time::timeout(core.host.watch_second() * ANSWER, sink.send(msg)).await {
        Ok(sent) => sent.map_err(ended),
        Err(_) => Err(Ended::Wrong(FROZEN.into())),
    }
}

/// A call in flight: where its answer goes, when it is late, and its method.
type Pending = (oneshot::Sender<Result<Json, RpcError>>, Instant, &'static str);

/// Gives a module's answer to the call in flight it belongs to; one that
/// nobody waits for is dropped.
fn answered(
    core: &Core,
    id: &str,
    pending: &mut HashMap<u64, Pending>,
    rid: u64,
    result: Result<Contents, RpcError>,
) {
    if let Some((tx, _, method)) = pending.remove(&rid) {
        let _ = tx.send(result.and_then(|r| answer(core, id, method, r)));
    }
}

/// One connection to a module: hello, snapshots, subscribe, then
/// notifications in and calls out.
async fn session(core: &Arc<Core>, id: &str, ws: Ws, calls: &mut mpsc::Receiver<Call>) -> Result<(), Ended> {
    let (mut sink, mut stream) = ws.split();
    let mut next_id: u64 = 1;
    let mut pending: HashMap<u64, Pending> = HashMap::new();

    // Requests of the start, answered in order.
    async fn ask<T: DeserializeOwned>(
        sink: &mut futures_util::stream::SplitSink<Ws, Message>,
        stream: &mut futures_util::stream::SplitStream<Ws>,
        next_id: &mut u64,
        method: &str,
        params: Json,
    ) -> Result<serde_json::Result<T>, Ended> {
        let id = *next_id;
        *next_id += 1;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        tokio::time::timeout_at(
            deadline,
            sink.send(Message::text(rpc::request(id, method, &params))),
        )
        .await
        .map_err(|_| format!("did not take {method} within 10 s"))?
        .map_err(ended)?;
        loop {
            let msg = tokio::time::timeout_at(deadline, stream.next())
                .await
                .map_err(|_| format!("no answer to {method} within 10 s"))?
                .ok_or_else(|| Ended::Gone("the connection closed".into()))?
                .map_err(ended)?;
            let Message::Text(text) = msg else { continue };
            match Received::parse(text.as_str()) {
                Ok(Received::Response { id: rid, result }) if rid == id => return Ok(result.read()),
                Ok(Received::Error { id: Some(rid), error }) if rid == id => {
                    return Err(Ended::Wrong(error.to_string()));
                }
                _ => continue,
            }
        }
    }

    let hello = ask(
        &mut sink,
        &mut stream,
        &mut next_id,
        method::HELLO,
        json!({ "core_version": env!("CARGO_PKG_VERSION"), "protocols": [proto::PROTOCOL], "catalogue": homesm_base::catalogue::VERSION,
                "reads": [proto::reads::STORED] }),
    )
    .await;
    let hello: proto::HelloResult = match hello {
        Ok(v) => v.map_err(|e| format!("its hello cannot be read: {e}"))?,
        // A program of the administrator's own that went away before its
        // `hello` is waited for (`supervise`), not called incompatible.
        Err(Ended::Gone(e)) if core.host.is_developer(id) => return Err(Ended::Gone(e)),
        Err(e) => {
            let e = e.text();
            set_state(core, id, "incompatible", Some(e.clone()));
            return Err(Ended::Wrong(e));
        }
    };
    let developer = core.host.is_developer(id);
    // A program of the administrator's own says the id it was named with:
    // another program at its socket is not taken for it. Nor is a program
    // that serves more than one module (`--id`) and answers as another: one
    // older than this HomeSM, which does not know the flag, is not let in
    // under the id it was started as.
    let serves_many = KNOWN.iter().any(|k| k.id == id && k.names_id);
    if (developer || serves_many) && hello.module.id != id {
        let said = crate::developer::shown(&hello.module.id);
        let e = if developer {
            format!("the program says it is the module '{said}', not '{id}'")
        } else {
            format!("the program says it is the module '{said}', not '{id}': it is older than this HomeSM")
        };
        set_state(core, id, "incompatible", Some(e.clone()));
        return Err(Ended::Wrong(e));
    }
    {
        let mut mods = lock(&core.host.mods);
        if let Some(m) = mods.get_mut(id) {
            if m.foreign() {
                // Everything it says of itself is the program's own words:
                // bounded, never a name of HomeSM's, and never shown without
                // the label that says whose it is.
                use crate::developer as dev;
                let called = m.app.as_ref().map_or(id, |a| a.item.as_str());
                m.name = dev::name_of(called, &hello.module.name, &own_names());
                // An app's version is its manifest's, which was checked.
                if m.app.is_none() {
                    m.version = dev::said(&hello.module.version, dev::MAX_VERSION);
                }
                m.offers = bounded(&hello.module.offers, dev::MAX_OFFERS, dev::MAX_OFFER);
                m.setup = developer_flows(&hello.module.setup);
            } else {
                m.version = hello.module.version.clone();
                m.offers = hello.module.offers.clone();
                m.setup = hello.module.setup.clone();
            }
            // A module that says nothing of how it connects (one built before
            // it could) keeps what this core knows of it.
            if !hello.module.connects.is_empty() {
                m.connects = bounded(&hello.module.connects, proto::MAX_CONNECTS, 32);
            }
            if !hello.module.brands.is_empty() {
                m.brands = bounded(&hello.module.brands, proto::MAX_BRANDS, proto::MAX_BRAND);
                if m.foreign() {
                    m.brands = m
                        .brands
                        .iter()
                        .map(|b| crate::developer::said(b, proto::MAX_BRAND))
                        .filter(|b| !b.is_empty())
                        .collect();
                }
            }
        }
    }
    // Whether the module lost changes again while its snapshots were read.
    let mut again = snapshot(core, id, &mut sink, &mut stream, &mut next_id, &mut pending).await?;
    if developer && let Some(m) = lock(&core.host.mods).get_mut(id) {
        m.started = Some(now_ms());
        m.lasted = false;
    }
    set_state(core, id, "running", None);
    crate::homes::module_running(core, id);
    // "Add a device" finds the home's own descriptions by their makers.
    if id == crate::marketplace::DESCRIBED {
        tokio::spawn(crate::marketplace::refresh_own_brands(core.clone()));
    }
    // A program of the administrator's own whose last run was brief
    // (`supervise`) started again: its start is held back until this run
    // has lasted STEADY_RUN, then written once. A program that keeps
    // crashing would otherwise be written down and told to the rules once a
    // minute; one that was mended gives its row a minute after it came back.
    let brief = developer && lock(&core.host.mods).get(id).is_some_and(|m| m.brief);
    let started = if developer {
        format!("Your own program ({id}) started")
    } else {
        // An app's name is the one kept of it, bounded.
        let app = lock(&core.host.mods)
            .get(id)
            .filter(|m| m.app.is_some())
            .map(|m| m.name.clone());
        format!("{} started", app.as_ref().unwrap_or(&hello.module.name))
    };
    // The one measure of how long a developer module's run lasted: when it
    // ends, the run counts as steady (`lasted`), and a held start is
    // written. Only a developer module's session has this timer.
    let mut lasting = developer.then(|| Box::pin(tokio::time::sleep(core.host.away_second() * STEADY_RUN)));
    let mut holding = brief;
    if !holding {
        written_start(core, id, started.clone());
    }

    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Whether the module is there: when to ask next, and the pings it has
    // left unanswered.
    let second = core.host.watch_second();
    let mut asked = 0u8;
    let alive = tokio::time::sleep(second * SILENCE);
    tokio::pin!(alive);
    loop {
        tokio::select! {
            Some(()) = futures_util::future::OptionFuture::from(lasting.as_mut()), if lasting.is_some() => {
                lasting = None;
                if let Some(m) = lock(&core.host.mods).get_mut(id) {
                    m.lasted = true;
                    m.brief = false;
                }
                if holding {
                    holding = false;
                    written_start(core, id, started.clone());
                }
            }
            msg = stream.next() => {
                let Some(msg) = msg else { return Err(Ended::Gone("the connection closed".into())) };
                let msg = msg.map_err(ended)?;
                asked = 0;
                alive.as_mut().reset(tokio::time::Instant::now() + second * SILENCE);
                let Message::Text(text) = msg else {
                    if let Message::Close(_) = msg { return Err(Ended::Gone("the module closed the connection".into())) }
                    continue;
                };
                match Received::parse(text.as_str()) {
                    Ok(Received::Response { id: rid, result }) => {
                        answered(core, id, &mut pending, rid, Ok(result));
                    }
                    Ok(Received::Error { id: Some(rid), error }) => {
                        answered(core, id, &mut pending, rid, Err(error));
                    }
                    Ok(Received::Notification { method, params }) => {
                        if method == method::GAP {
                            tracing::info!("module {id} reported a gap; taking new snapshots");
                            again = snapshot(core, id, &mut sink, &mut stream, &mut next_id, &mut pending).await?;
                        } else {
                            notification(core, id, &method, params);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("module {id} sent something unreadable: {e}"),
                }
            }
            _ = std::future::ready(()), if again => {
                tracing::info!("module {id} reported a gap while its snapshots were read; taking new ones");
                again = snapshot(core, id, &mut sink, &mut stream, &mut next_id, &mut pending).await?;
            }
            call = calls.recv() => {
                let Some(mut call) = call else { return Err(Ended::Wrong("the host stopped".into())) };
                if !call.due() {
                    let late = RpcError::new(code::BUSY, "the module could not take it in time");
                    let _ = call.reply.send(Err(late));
                    continue;
                }
                let rid = next_id;
                next_id += 1;
                pending.insert(rid, (call.reply, call.until, call.method));
                write(core, &mut sink, Message::text(rpc::request(rid, call.method, &call.params))).await?;
            }
            _ = &mut alive => {
                if asked == PINGS { return Err(Ended::Wrong(FROZEN.into())) }
                asked += 1;
                write(core, &mut sink, Message::Ping(Default::default())).await?;
                alive.as_mut().reset(tokio::time::Instant::now() + second * ANSWER);
            }
            _ = sweep.tick(), if !pending.is_empty() => {
                // Whoever waits for one that is late learns it from the
                // closed channel ([`Host::ask`]).
                let now = Instant::now();
                pending.retain(|_, (_, until, _)| *until > now);
            }
        }
    }
}

/// A module's start, written in the activity log and told to the rules
/// (`module_recovered`). A program of the administrator's own is named by
/// HomeSM's words and its id (`text`), never by what it calls itself.
fn written_start(core: &Arc<Core>, id: &str, text: String) {
    core.activity(
        "module",
        None,
        None,
        None,
        Some(id),
        None,
        Some("confirmed"),
        None,
        Some(text),
    );
    crate::automation::system(core, "module_recovered", Some(id));
}

/// What else a module sends while its snapshots are read.
struct Meanwhile<'a> {
    core: &'a Arc<Core>,
    module: &'a str,
    /// The calls in flight: their answers are theirs, whenever they come.
    pending: &'a mut HashMap<u64, Pending>,
    /// It reported a gap.
    gap: bool,
}

/// Reads a module's snapshots and subscribes to what changes after them.
/// Answers whether the module reported a gap once it had taken the first:
/// they may miss what it lost, and are read again.
async fn snapshot(
    core: &Arc<Core>,
    id: &str,
    sink: &mut futures_util::stream::SplitSink<Ws, Message>,
    stream: &mut futures_util::stream::SplitStream<Ws>,
    next_id: &mut u64,
    pending: &mut HashMap<u64, Pending>,
) -> Result<bool, Ended> {
    async fn ask<T: DeserializeOwned>(
        sink: &mut futures_util::stream::SplitSink<Ws, Message>,
        stream: &mut futures_util::stream::SplitStream<Ws>,
        next_id: &mut u64,
        method: &str,
        params: Json,
        meanwhile: &mut Meanwhile<'_>,
    ) -> Result<serde_json::Result<T>, Ended> {
        let id = *next_id;
        *next_id += 1;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        tokio::time::timeout_at(
            deadline,
            sink.send(Message::text(rpc::request(id, method, &params))),
        )
        .await
        .map_err(|_| format!("did not take {method} within 10 s"))?
        .map_err(ended)?;
        loop {
            let msg = tokio::time::timeout_at(deadline, stream.next())
                .await
                .map_err(|_| format!("no answer to {method} within 10 s"))?
                .ok_or_else(|| Ended::Gone("the connection closed".into()))?
                .map_err(ended)?;
            let Message::Text(text) = msg else { continue };
            match Received::parse(text.as_str()) {
                Ok(Received::Response { id: rid, result }) if rid == id => return Ok(result.read()),
                Ok(Received::Error { id: Some(rid), error }) if rid == id => {
                    return Err(Ended::Wrong(error.to_string()));
                }
                Ok(Received::Response { id: rid, result }) => {
                    let m = &mut *meanwhile;
                    answered(m.core, m.module, m.pending, rid, Ok(result));
                }
                Ok(Received::Error { id: Some(rid), error }) => {
                    let m = &mut *meanwhile;
                    answered(m.core, m.module, m.pending, rid, Err(error));
                }
                Ok(Received::Notification { method, .. }) if method == method::GAP => meanwhile.gap = true,
                Ok(Received::Notification { method, params }) => {
                    notification(meanwhile.core, meanwhile.module, &method, params)
                }
                _ => continue,
            }
        }
    }
    let mut meanwhile = Meanwhile {
        core,
        module: id,
        pending,
        gap: false,
    };
    // The values first, and the subscription from their cursor: a device that
    // joins between the two answers is in the inventory, and what it said
    // since is sent again. Asked the other way round, it would be in neither.
    let vals = ask(
        sink,
        stream,
        next_id,
        method::VALUES_SNAPSHOT,
        json!({}),
        &mut meanwhile,
    )
    .await?;
    let vals: proto::ValuesSnapshot = vals.map_err(|e| format!("its values cannot be read: {e}"))?;
    // What was lost before they were taken is in the snapshots.
    meanwhile.gap = false;
    let inv = ask(
        sink,
        stream,
        next_id,
        method::INVENTORY_SNAPSHOT,
        json!({}),
        &mut meanwhile,
    )
    .await?;
    let inv: proto::InventorySnapshot = inv.map_err(|e| format!("its inventory cannot be read: {e}"))?;
    core.module_devices(id, inv.devices, true);
    core.module_readings(id, vals.readings);
    let health = ask::<proto::Health>(sink, stream, next_id, method::HEALTH, json!({}), &mut meanwhile).await;
    if let Ok(Ok(h)) = health {
        apply_health(core, id, h);
    }
    let _ = ask::<IgnoredAny>(
        sink,
        stream,
        next_id,
        method::SUBSCRIBE,
        json!({ "from": vals.cursor }),
        &mut meanwhile,
    )
    .await?;
    // A module that hands its calendars over: the move (calendars/handover.rs).
    if core.host.offers(id, proto::offer::CALENDAR_HANDOVER) {
        let (core2, module) = (core.clone(), id.to_owned());
        tokio::spawn(async move {
            if Host::wait_running(&core2, &module, 10_000).await {
                crate::calendars::handover::run(&core2, &module).await;
            }
        });
    }
    // A module of synced calendars hears each calendar's settings after
    // each subscribe (module-protocol.md, "Calendars").
    if id == crate::calendars::SYNC_MODULE {
        let (core2, module) = (core.clone(), id.to_owned());
        tokio::spawn(async move {
            if Host::wait_running(&core2, &module, 10_000).await {
                crate::calendars::synced::configure_all(&core2, &module).await;
            }
        });
    }
    Ok(meanwhile.gap)
}

/// At most `count` texts of at most `chars` characters each.
fn bounded(list: &[String], count: usize, chars: usize) -> Vec<String> {
    list.iter()
        .take(count)
        .map(|s| s.chars().take(chars).collect())
        .collect()
}

/// The set-up conversations a developer module offers, as the core keeps
/// them: at most [`crate::developer::MAX_FLOWS`], each with an id of a
/// bounded length (one with a longer id is left out: cut, it would name
/// another conversation), a title cut as the program's name is, and its
/// other words bounded.
fn developer_flows(flows: &[proto::SetupFlow]) -> Vec<proto::SetupFlow> {
    use crate::developer as dev;
    let word = |w: &Option<String>| w.clone().filter(|w| w.chars().count() <= dev::MAX_OFFER);
    flows
        .iter()
        .filter(|f| !f.id.is_empty() && f.id.chars().count() <= dev::MAX_FLOW_ID)
        .take(dev::MAX_FLOWS)
        .map(|f| {
            let mut kept = f.clone();
            let title = dev::said(&f.title, dev::MAX_FLOW_TITLE);
            kept.title = if title.is_empty() { f.id.clone() } else { title };
            kept.purpose = word(&f.purpose);
            kept.connects = word(&f.connects);
            kept.possession = word(&f.possession);
            kept.networks = f
                .networks
                .iter()
                .filter(|n| n.chars().count() <= dev::MAX_FLOW_ID)
                .take(dev::MAX_FLOW_NETWORKS)
                .cloned()
                .collect();
            kept
        })
        .collect()
}

/// A module's answer to a call. One to `setup.start` or `setup.step` names a
/// set-up conversation, which becomes this module's; an answer that names
/// another module's conversation is an error to whoever asked, so that what
/// a person types next never goes to a module they did not choose.
fn answer(core: &Core, id: &str, method: &str, result: Contents) -> Result<Json, RpcError> {
    let result: Json = result
        .read()
        .map_err(|e| RpcError::new(code::INTERNAL, format!("the module's answer cannot be read: {e}")))?;
    if (method == method::SETUP_START || method == method::SETUP_STEP)
        && let Some(flow) = result.get("flow_id").and_then(Json::as_str)
        && !core.host.bind_flow(flow, id)
    {
        tracing::warn!("module {id} answered {method} with a set-up conversation that is not its own");
        return Err(RpcError::new(
            code::INTERNAL,
            "the module answered with a set-up conversation that is not its own",
        ));
    }
    Ok(result)
}

/// Drops the rooms of radios that are gone for good: a module whose health
/// is `ok` no longer reports their network (it was removed), or reports it
/// running without them (a radio replaced). While a module is off,
/// starting, restarting or failing, or a network is not running, they are
/// kept.
fn drop_gone_radios(core: &Core, module: &str, networks: &[proto::Network]) {
    let gone: Vec<RadioKey> = lock(&core.model)
        .radio_places
        .keys()
        .filter(|k| k.0 == module)
        .filter(|k| match networks.iter().find(|n| n.id == k.1) {
            None => true,
            Some(n) => n.state == proto::NetworkState::Running && !n.radios.iter().any(|r| r.id == k.2),
        })
        .cloned()
        .collect();
    if gone.is_empty() {
        return;
    }
    {
        let mut m = lock(&core.model);
        for k in &gone {
            m.radio_places.remove(k);
        }
    }
    core.db.post(move |dbs| {
        for (m, n, r) in &gone {
            if let Err(e) = dbs.home.execute(
                "DELETE FROM radio_place WHERE module = ?1 AND network = ?2 AND radio = ?3",
                rusqlite::params![m, n, r],
            ) {
                tracing::warn!("forgetting the room of radio {r} of {m}: {e}");
            }
        }
    });
}

fn apply_health(core: &Core, id: &str, h: proto::Health) {
    let mut networks: Vec<proto::Network> = h.networks.into_iter().take(proto::MAX_NETWORKS).collect();
    for n in &mut networks {
        n.radios.truncate(proto::MAX_RADIOS);
    }
    if h.state == proto::HealthState::Ok {
        drop_gone_radios(core, id, &networks);
        crate::networks::drop_gone(core, id, &networks);
    }
    let changed = {
        let mut mods = lock(&core.host.mods);
        match mods.get_mut(id) {
            Some(m) if m.networks != networks => {
                m.networks = networks;
                true
            }
            _ => false,
        }
    };
    let state = match h.state {
        proto::HealthState::Ok | proto::HealthState::Starting => "running",
        proto::HealthState::Degraded => "degraded",
        proto::HealthState::Failing => "failing",
    };
    // A change of networks alone (a network set up, a device joined) is
    // told as much as a change of state.
    let (same_state, same_detail) = lock(&core.host.mods)
        .get(id)
        .map_or((false, false), |m| (m.state == state, m.detail == h.detail));
    set_state(core, id, state, h.detail);
    if changed
        && same_state
        && same_detail
        && let Some(j) = core.host.json(core, id)
    {
        core.bus.send(Topic::Modules, json!([j]));
    }
    if changed {
        // A network a conversation set up a moment ago.
        crate::networks::health_changed(core, id);
    }
}

/// Whether a message of module `id` holds no more than one may (module
/// protocol, "Limits"). The module kit keeps to it for every module of
/// HomeSM's; one that does not is refused whole, so that no part of it is
/// taken for all of it.
fn within(core: &Core, id: &str, what: &str, n: usize, max: usize) -> bool {
    if n > max && core.host.may_warn(id) {
        tracing::warn!("module {id} sent {n} {what} in one message, more than the {max} it may: refused");
    }
    n <= max
}

fn notification(core: &Arc<Core>, id: &str, method: &str, params: Contents) {
    match method {
        method::VALUES_CHANGED => match params.read::<proto::ValuesChanged>() {
            Ok(v) if !within(core, id, "readings", v.readings.len(), proto::MAX_READINGS) => {}
            Ok(v) => core.module_readings(id, v.readings),
            Err(e) => tracing::warn!("module {id}: values.changed cannot be read: {e}"),
        },
        method::EVENTS => match params.read::<proto::Events>() {
            Ok(v) if !within(core, id, "events", v.events.len(), proto::MAX_EVENTS) => {}
            Ok(v) => core.module_events(id, v.events),
            Err(e) => tracing::warn!("module {id}: events cannot be read: {e}"),
        },
        method::CALENDAR_HORIZON => match params.read::<proto::CalendarHorizon>() {
            Ok(h) => crate::calendars::on_horizon(core, id, h),
            Err(e) => tracing::warn!("module {id}: calendar.horizon cannot be read: {e}"),
        },
        method::CALENDAR_STATE => match params.read::<proto::CalendarState>() {
            Ok(s) => crate::calendars::on_state(core, id, s),
            Err(e) => tracing::warn!("module {id}: calendar.state cannot be read: {e}"),
        },
        method::INVENTORY_CHANGED => match params.read::<proto::InventoryChanged>() {
            Ok(v) => {
                let mut devs = v.added;
                devs.extend(v.updated);
                if !devs.is_empty() {
                    core.module_devices(id, devs, false);
                }
                if !v.removed.is_empty() {
                    core.module_removed(id, v.removed);
                }
            }
            Err(e) => tracing::warn!("module {id}: inventory.changed cannot be read: {e}"),
        },
        method::OPERATION_UPDATED => match params.read::<proto::Operation>() {
            Ok(op) => crate::commands::module_operation(core, id, op),
            Err(e) => tracing::warn!("module {id}: operation.updated cannot be read: {e}"),
        },
        method::SETUP_UPDATED => {
            let params = match step_json(params.read()) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!("module {id}: setup.updated: {}", e.message);
                    return;
                }
            };
            let flow = params
                .get("flow_id")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned();
            // Only a conversation this module began moves by its word: a
            // step for another module's, or for one nobody began, is dropped.
            if core.host.flow_module(&flow).as_deref() != Some(id) {
                tracing::debug!("module {id}: setup.updated for a conversation that is not its own");
                return;
            }
            {
                let known: Vec<String> = lock(&core.host.flows).iter().map(|(f, _, _)| f.clone()).collect();
                let mut steps = lock(&core.host.flow_steps);
                // Steps of conversations no longer remembered go: what is
                // kept is one step each of at most FLOWS conversations.
                if steps.len() >= FLOWS {
                    steps.retain(|f, _| known.contains(f));
                }
                steps.insert(flow.clone(), params.clone());
            }
            crate::reconnect::step(core, &params);
            crate::networks::followed(core, id, None, &params);
            let person = core.host.flow_person(&flow);
            let mut params = params;
            if let Some(home) = lock(&core.adding).flow_home(&flow) {
                crate::building::step_for(&lock(&core.model), id, &home, &mut params);
            }
            core.bus.send(Topic::Setup { person }, params);
        }
        method::HEALTH_CHANGED => {
            if let Ok(h) = params.read::<proto::Health>() {
                apply_health(core, id, h);
            }
        }
        _ => {}
    }
}

/// The next line of `from`, without its end: at most its first
/// [`LOG_LINE_BYTES`], the rest read and passed over. None at the end.
async fn log_line(from: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut began = false;
    loop {
        let part = from.fill_buf().await?;
        if part.is_empty() {
            return Ok(began.then_some(line));
        }
        began = true;
        let end = part.iter().position(|b| *b == b'\n');
        let of_line = end.unwrap_or(part.len());
        let room = LOG_LINE_BYTES - line.len();
        line.extend(part.iter().take(of_line.min(room)));
        from.consume(end.map_or(of_line, |i| i + 1));
        if end.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Config;
    use homesm_base::{Data, Quality};
    use proto::Incoming;
    use proto::transport::{Listener, ws_server};

    /// A module's notification as the connection brings it.
    fn notified(core: &Arc<Core>, id: &str, method: &str, params: &Json) {
        let text = rpc::notification(method, params);
        let Ok(Received::Notification { method, params }) = Received::parse(&text) else {
            panic!("a notification: {text}");
        };
        notification(core, id, &method, params);
    }

    /// A module's error output without a line break is read to its end and
    /// held up to [`LOG_LINE_BYTES`] only; the lines after it, and bytes
    /// that are no UTF-8, are read as any other.
    #[tokio::test]
    async fn a_line_of_a_modules_log_is_held_to_its_limit() {
        let mut out = b"started\r\n\n".to_vec();
        out.extend(std::iter::repeat_n(b'x', 1024 * 1024));
        out.extend(b"\nbad \xff byte\nlast");
        let mut from = tokio::io::BufReader::new(out.as_slice());
        let mut lines = Vec::new();
        while let Some(l) = log_line(&mut from).await.unwrap() {
            assert!(l.capacity() <= 2 * LOG_LINE_BYTES, "{}", l.capacity());
            lines.push(l);
        }
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], b"started");
        assert!(lines[1].is_empty());
        assert_eq!(lines[2], vec![b'x'; LOG_LINE_BYTES]);
        assert_eq!(lines[3], b"bad \xff byte");
        assert_eq!(lines[4], b"last");
    }

    /// What one message and one device may hold is held to by the core too,
    /// not only by the module kit: a message of more readings or events than
    /// the contract allows is refused whole, and a device's part and value
    /// names, each kept for good under a number of its own, end at
    /// [`crate::core::MAX_VALUE_NAMES`], the rest of the message taken.
    #[tokio::test]
    async fn a_module_that_sends_more_than_it_may_is_held_to_the_limits() {
        let h = crate::api::tests::home().await;
        let core = &h.core;
        core.module_devices(
            "sim",
            ["plug", "lamp"]
                .into_iter()
                .map(|d| {
                    proto::Device::new(
                        d,
                        vec![proto::Identifier::new("zigbee_ieee", d)],
                        proto::Availability::Online,
                        vec![proto::Part::new(
                            "main",
                            vec![proto::PartCapability::new("onoff")],
                        )],
                    )
                })
                .collect(),
            false,
        );
        let id = |d: &str| lock(&core.model).device_id_for("sim", d).cloned().unwrap();
        let (plug, lamp) = (id("plug"), id("lamp"));
        let names = |d: &str| {
            let m = lock(&core.model);
            let n = m.value_ids.keys().filter(|k| k.0 == d).count();
            assert_eq!(m.values.keys().filter(|k| k.0 == d).count(), n);
            // The names of a value are in memory once for all three tables.
            for k in m.values.keys() {
                let (held, id) = m.value_ids.get_key_value(k).unwrap();
                assert!(std::ptr::eq(&**k, &**held) && std::ptr::eq(&**k, &*m.value_keys[id]));
            }
            n
        };
        let send = |parts: std::ops::Range<usize>, last: Option<proto::Reading>| {
            let readings: Vec<proto::Reading> = parts
                .map(|n| proto::Reading::new("plug", format!("p{n}"), "onoff", "on", Data::Bool(true)))
                .chain(last)
                .collect();
            let params = json!({"cursor": {"session": "s", "seq": 1}, "readings": readings});
            notified(core, "sim", method::VALUES_CHANGED, &params);
        };
        send(0..proto::MAX_READINGS + 1, None);
        assert_eq!(names(&plug), 0, "a message past the limit is refused whole");
        assert!(!core.host.may_warn("sim"), "said in the log, once a minute");
        send(0..proto::MAX_READINGS, None);
        assert_eq!(names(&plug), proto::MAX_READINGS);

        let press = || proto::Event::new("plug", "main", "button", "pressed");
        let events = |n: usize| {
            let events: Vec<proto::Event> = (0..n).map(|_| press()).collect();
            let params = json!({"cursor": {"session": "s", "seq": 1}, "events": events});
            notified(core, "sim", method::EVENTS, &params);
            lock(&core.model).devices[&plug].last_events.len()
        };
        assert_eq!(events(proto::MAX_EVENTS + 1), 0);
        assert_eq!(events(proto::MAX_EVENTS), 1);

        // New names past a device's most are left out; what it has already,
        // and another device's, are taken from the same message.
        for n in (0..10_000).step_by(400) {
            let on = proto::Reading::new("lamp", "main", "onoff", "on", Data::Bool(n % 800 == 0));
            send(n..n + 400, Some(on));
        }
        assert_eq!(names(&plug), crate::core::MAX_VALUE_NAMES);
        assert_eq!(names(&lamp), 1);
        let known = proto::Reading::new("plug", "p7", "onoff", "on", Data::Bool(false));
        send(20_000..20_100, Some(known));
        assert_eq!(names(&plug), crate::core::MAX_VALUE_NAMES);
        let key = (plug.clone(), "p7".to_owned(), "onoff".to_owned(), "on".to_owned());
        assert_eq!(lock(&core.model).values[&key].data, Data::Bool(false));
    }

    /// A module of a later release: every message it sends carries fields
    /// this core does not know (`future…`), at every level.
    async fn later_module(mut listener: Listener) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({"session": "s1", "seq": 1, "future": 1});
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => json!({"protocol": 1, "future": 1,
                    "module": {"id": "sim", "name": "Later", "version": "9", "offers": [], "future": 2}}),
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "future": 1, "devices": [{
                    "device": "lamp", "maker": "Later", "future": 2,
                    "identifiers": [{"scheme": "mac", "value": "aa", "future": 3}], "availability": "online",
                    "parts": [{"part": "main", "future": 4, "capabilities": [{"capability": "onoff", "future": 5}]}]}]}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "future": 1, "readings": [{
                    "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
                    "data": true, "at": 5, "quality": "fresh", "future": 2}]}),
                method::HEALTH => json!({"state": "ok", "future": 1,
                    "networks": [{"id": "n1", "state": "running", "future": 2}]}),
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
            if method == method::SUBSCRIBE {
                let changed = json!({"cursor": {"session": "s1", "seq": 2}, "future": 1, "readings": [{
                    "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
                    "data": false, "at": 6, "quality": "fresh", "future": 2}]});
                ws.send(Message::text(rpc::notification(method::VALUES_CHANGED, &changed)))
                    .await
                    .unwrap();
                let step = json!({"flow_id": "f_1", "future": 1, "step": {"kind": "done", "title": "Done", "future": 2}});
                ws.send(Message::text(rpc::notification(method::SETUP_UPDATED, &step)))
                    .await
                    .unwrap();
            }
        }
    }

    /// A module the service manager runs is connected to, never started:
    /// the core finds the process at the other end of its socket, and
    /// stopping it ends the connection while the module goes on listening.
    #[tokio::test]
    async fn a_module_the_service_manager_runs_is_connected_to() {
        let dir = std::env::temp_dir().join(format!("homesm-service-{}", homesm_base::ids::random(8)));
        let run_dir = dir.join("run");
        let core = Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: run_dir.clone(),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            // Started, this would fail: it is not this program's role.
            exe: dir.join("no such program"),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: vec!["sim".into()],
            developer: Default::default(),
            beside: Default::default(),
        })
        .await
        .unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "sim");
        let mut listener = Listener::bind(&endpoint).unwrap();
        let (ended_tx, mut ended) = mpsc::channel::<()>(4);
        tokio::spawn(async move {
            loop {
                let stream = listener.accept(None).await.unwrap();
                let mut ws = ws_server(stream).await.unwrap();
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else { continue };
                    let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                        continue;
                    };
                    let cursor = json!({"session": "s1", "seq": 1});
                    let result = match method.as_str() {
                        method::HELLO => json!({"protocol": 1,
                            "module": {"id": "sim", "name": "Service", "version": "2", "offers": []}}),
                        method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                        method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                        method::HEALTH => json!({"state": "ok"}),
                        _ => json!({}),
                    };
                    ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
                }
                let _ = ended_tx.send(()).await;
            }
        });
        Host::start(&core, "sim");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while lock(&core.host.mods)["sim"].state != "running" {
            assert!(tokio::time::Instant::now() < deadline, "not connected");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        {
            let mods = lock(&core.host.mods);
            assert_eq!(mods["sim"].version, "2");
            #[cfg(unix)]
            assert_eq!(mods["sim"].pid, Some(std::process::id()));
        }
        Host::stop(&core, "sim").await;
        tokio::time::timeout(Duration::from_secs(5), ended.recv())
            .await
            .expect("the connection ended")
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while lock(&core.host.mods)["sim"].state != "stopped" {
            assert!(tokio::time::Instant::now() < deadline, "not stopped");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The core understands a module of a later release: it reads every
    /// message and ignores the fields it does not know, and passes a set-up
    /// step on without them.
    #[tokio::test]
    async fn a_module_of_a_later_release_is_understood() {
        let dir = std::env::temp_dir().join(format!("homesm-later-{}", homesm_base::ids::random(8)));
        let run_dir = dir.join("run");
        let core = Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: run_dir.clone(),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: std::env::current_exe().unwrap(),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: Vec::new(),
            developer: Default::default(),
            beside: Default::default(),
        })
        .await
        .unwrap();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "sim");
        let listener = Listener::bind(&endpoint).unwrap();
        tokio::spawn(later_module(listener));
        // The conversation whose step the module sends by itself is one of its own.
        core.host.remember_flow("f_1", "sim", None);
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (_calls, mut calls_rx) = mpsc::channel(4);
        let core2 = core.clone();
        let session = tokio::spawn(async move { session(&core2, "sim", ws, &mut calls_rx).await });

        let key = |m: &crate::model::Model| {
            let did = m.by_module.get(&("sim".to_owned(), "lamp".to_owned()))?.clone();
            Some((did, "main".to_owned(), "onoff".to_owned(), "on".to_owned()))
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let off = {
                let m = lock(&core.model);
                key(&m).and_then(|k| m.values.get(&k).map(|v| v.data == Data::Bool(false)))
            };
            if off == Some(true) && lock(&core.host.flow_steps).contains_key("f_1") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the core did not take the module's messages"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        {
            let m = lock(&core.model);
            let did = m.by_module[&("sim".to_owned(), "lamp".to_owned())].clone();
            let d = &m.devices[&did];
            assert_eq!(d.info.maker.as_deref(), Some("Later"));
            assert_eq!(d.info.parts[0].capabilities[0].capability, "onoff");
        }
        assert_eq!(lock(&core.host.mods)["sim"].networks[0].id, "n1");
        assert_eq!(lock(&core.host.mods)["sim"].version, "9");
        assert_eq!(
            lock(&core.host.flow_steps)["f_1"],
            json!({"flow_id": "f_1", "step": {"kind": "done", "title": "Done"}})
        );
        session.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Three identical plugs are named by their model, numbered from the
    /// second; one that leaves its network says so, and joining again
    /// clears it.
    #[tokio::test]
    async fn identical_devices_are_numbered_and_leaving_is_kept() {
        let dir = std::env::temp_dir().join(format!("homesm-names-{}", homesm_base::ids::random(8)));
        let core = Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: dir.join("run"),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: std::env::current_exe().unwrap(),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: Vec::new(),
            developer: Default::default(),
            beside: Default::default(),
        })
        .await
        .unwrap();
        let plug = |id: &str| {
            proto::Device::new(
                id,
                vec![proto::Identifier::new(
                    "zigbee_ieee",
                    format!("00:00:00:00:00:00:00:{id}"),
                )],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("onoff")],
                )],
            )
            .maker("IKEA")
            .model("TRETAKT smart plug")
            .model_id("E22x4")
            .joined_at(1_000)
        };
        core.module_devices("zb", vec![plug("01"), plug("02")], false);
        core.module_devices("zb", vec![plug("03")], false);
        let name = |id: &str| {
            let m = lock(&core.model);
            let did = m.by_module[&("zb".to_owned(), id.to_owned())].clone();
            m.devices[&did].json()
        };
        assert_eq!(
            ["01", "02", "03"].map(|d| name(d)["name"].as_str().unwrap_or_default().to_owned()),
            [
                "TRETAKT smart plug",
                "TRETAKT smart plug 2",
                "TRETAKT smart plug 3"
            ]
        );
        let d = name("02");
        assert_eq!(d["model_id"], "E22x4");
        assert_eq!(d["identifiers"][0]["scheme"], "zigbee_ieee");
        assert!(d.get("left_at").is_none());

        let mut left = plug("02").left_at(2_000);
        left.availability = proto::Availability::Offline;
        core.module_devices("zb", vec![left], false);
        let d = name("02");
        assert_eq!(
            (d["availability"].as_str(), d["left_at"].is_string()),
            (Some("offline"), true)
        );
        core.module_devices("zb", vec![plug("02").joined_at(3_000)], false);
        let d = name("02");
        assert!(d.get("left_at").is_none());
        // What its module says of Reconnect is carried to the API's Device,
        // and goes again when the module leaves it out.
        assert!(d.get("reconnect").is_none());
        let mut held = plug("02").joined_at(3_000).reconnect(proto::Reconnect::Needed);
        held.availability = proto::Availability::Offline;
        core.module_devices("zb", vec![held], false);
        assert_eq!(name("02")["reconnect"], "needed");
        core.module_devices("zb", vec![plug("02").joined_at(3_000)], false);
        assert!(name("02").get("reconnect").is_none());
        assert_eq!(
            d["name"], "TRETAKT smart plug 2",
            "the same device, its name kept"
        );

        let long = "A".repeat(60);
        let mut taken = crate::model::Model {
            devices: lock(&core.model).devices.clone(),
            ..Default::default()
        };
        assert_eq!(taken.unique_name("p_home", &long), long);
        if let Some(d) = taken.devices.values_mut().next() {
            d.name = long.clone();
        }
        assert_eq!(
            taken.unique_name("p_home", &long),
            format!("{} 2", "A".repeat(58))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A radio's room stays while its network is away or not running, and
    /// goes with a network the module no longer has, or a radio a running
    /// network no longer has.
    #[tokio::test]
    async fn a_radio_keeps_its_room_until_it_is_gone() {
        let dir = std::env::temp_dir().join(format!("homesm-radios-{}", homesm_base::ids::random(8)));
        let core = Core::open(Config {
            data_dir: dir.clone(),
            runtime_dir: dir.join("run"),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: std::env::current_exe().unwrap(),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: Vec::new(),
            developer: Default::default(),
            beside: Default::default(),
        })
        .await
        .unwrap();
        let key = |n: &str, r: &str| ("zb".to_owned(), n.to_owned(), r.to_owned());
        {
            let mut m = lock(&core.model);
            for (n, r) in [("n1", "r1"), ("n2", "r2"), ("n3", "r3")] {
                m.radio_places.insert(key(n, r), "p_hall".into());
            }
        }
        let net = |id: &str, state, radios: &[&str]| {
            proto::Network::new(id, state).radios(
                radios
                    .iter()
                    .map(|r| proto::Radio::new(*r, "Radio", proto::NetworkState::Running))
                    .collect(),
            )
        };
        let networks = [
            net("n1", proto::NetworkState::Running, &["r9"]),
            net("n2", proto::NetworkState::Starting, &[]),
        ];
        drop_gone_radios(&core, "zb", &networks);
        let kept: Vec<RadioKey> = lock(&core.model).radio_places.keys().cloned().collect();
        assert_eq!(
            kept,
            [key("n2", "r2")],
            "n1 runs without r1; n3 is gone; n2 is starting"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A plug that offers its readings as the module kit does: it goes
    /// away (unavailable, no data) and comes back without a report, as the
    /// plugs did after a power cut. It answers `device.refresh` and tells
    /// the test.
    async fn plug_module(mut listener: Listener, refreshed: mpsc::Sender<String>) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let plug = |availability: &str| {
            json!({"device": "plug", "identifiers": [{"scheme": "zigbee_ieee", "value": "00:11"}],
                "availability": availability, "model": "TRETAKT smart plug",
                "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]})
        };
        let mut seq = 1;
        let mut cursor = || {
            seq += 1;
            json!({"session": "s1", "seq": seq})
        };
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => json!({"protocol": 1,
                    "module": {"id": "sim", "name": "Plugs", "version": "1", "offers": ["refresh"]}}),
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor(), "devices": [plug("online")]}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor(), "readings": [{
                    "device": "plug", "part": "main", "capability": "onoff", "value": "on",
                    "data": true, "at": 1_000, "quality": "fresh"}]}),
                method::HEALTH => json!({"state": "ok"}),
                method::DEVICE_REFRESH => {
                    let device = params["device"].as_str().unwrap_or_default().to_owned();
                    refreshed.send(device).await.unwrap();
                    json!({})
                }
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
            if method == method::SUBSCRIBE {
                let away = json!({"cursor": cursor(), "updated": [plug("offline")]});
                let gone = json!({"cursor": cursor(), "readings": [{
                    "device": "plug", "part": "main", "capability": "onoff", "value": "on",
                    "data": null, "at": 2_000, "quality": "unavailable"}]});
                let back = json!({"cursor": cursor(), "updated": [plug("online")]});
                for (m, p) in [
                    (method::INVENTORY_CHANGED, away),
                    (method::VALUES_CHANGED, gone),
                    (method::INVENTORY_CHANGED, back),
                ] {
                    ws.send(Message::text(rpc::notification(m, &p))).await.unwrap();
                }
            }
        }
    }

    /// A device that is back without a report keeps its last value as stale,
    /// not as unavailable; the module is asked once to read it, and a device
    /// that comes and goes is not read again within a minute. A core that
    /// starts with such a value from before reads it as stale too.
    #[tokio::test]
    async fn a_device_that_is_back_keeps_its_last_state_and_is_read_again_once() {
        let dir = std::env::temp_dir().join(format!("homesm-back-{}", homesm_base::ids::random(8)));
        let run_dir = dir.join("run");
        let config = Config {
            data_dir: dir.clone(),
            runtime_dir: run_dir.clone(),
            listen: "127.0.0.1:0".into(),
            link_listen: None,
            ui_dir: None,
            exe: std::env::current_exe().unwrap(),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: None,
            service_modules: Vec::new(),
            developer: Default::default(),
            beside: Default::default(),
        };
        let core = Core::open(config.clone()).await.unwrap();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "sim");
        let listener = Listener::bind(&endpoint).unwrap();
        let (refreshed_tx, mut refreshed) = mpsc::channel(4);
        tokio::spawn(plug_module(listener, refreshed_tx));
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (calls, mut calls_rx) = mpsc::channel(4);
        lock(&core.host.mods).get_mut("sim").unwrap().calls = Some(calls);
        let core2 = core.clone();
        let session = tokio::spawn(async move { session(&core2, "sim", ws, &mut calls_rx).await });

        let asked = tokio::time::timeout(Duration::from_secs(10), refreshed.recv())
            .await
            .expect("the module is asked to read the plug again");
        assert_eq!(asked.as_deref(), Some("plug"));
        let (did, value) = {
            let m = lock(&core.model);
            let did = m.by_module[&("sim".to_owned(), "plug".to_owned())].clone();
            let key = (
                did.clone(),
                "main".to_owned(),
                "onoff".to_owned(),
                "on".to_owned(),
            );
            (did, m.values[&key].clone())
        };
        assert_eq!(
            lock(&core.model).devices[&did].info.availability,
            proto::Availability::Online
        );
        assert_eq!(
            (value.quality, value.data, value.at),
            (Quality::Stale, Data::Bool(true), 1_000),
            "what it said before the power cut, as last known"
        );

        // Away and back again at once: not read again within the minute.
        let plug = |availability| {
            proto::Device::new(
                "plug",
                vec![proto::Identifier::new("zigbee_ieee", "00:11")],
                availability,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("onoff")],
                )],
            )
            .model("TRETAKT smart plug")
        };
        core.module_devices("sim", vec![plug(proto::Availability::Offline)], false);
        core.module_devices("sim", vec![plug(proto::Availability::Online)], false);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), refreshed.recv())
                .await
                .is_err(),
            "a second read within a minute"
        );
        assert!(!core.host.may_refresh("sim", "plug", now_ms()));
        assert!(core.host.may_refresh("sim", "plug", now_ms() + REFRESH_EVERY_MS));
        session.abort();

        // A value the core kept as unavailable for a device it last knew to
        // be online (the state before this was done) starts as stale.
        {
            let mut m = lock(&core.model);
            let key = (
                did.clone(),
                "main".to_owned(),
                "onoff".to_owned(),
                "on".to_owned(),
            );
            if let Some(v) = m.values.get_mut(&key) {
                v.quality = Quality::Unavailable;
            }
            let vid = m.value_ids[&key];
            lock(&core.dirty).insert(vid);
        }
        core.flush(true).await;
        drop(core);
        let again = Core::open(config).await.unwrap();
        let v = {
            let m = lock(&again.model);
            m.values[&(did, "main".to_owned(), "onoff".to_owned(), "on".to_owned())].clone()
        };
        assert_eq!((v.quality, v.data), (Quality::Stale, Data::Bool(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A module with a reconnect conversation for every device: the plug
    /// comes back during it; for the lamp a different device joins instead.
    /// A module that answers its set-up conversation with an error step.
    async fn refusing_module(mut listener: Listener) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({"session": "s1", "seq": 1});
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => {
                    json!({"protocol": 1, "module": {"id": "homes", "name": "Other homes", "version": "1",
                    "offers": ["setup"], "setup": [{"id": "show", "title": "Show a device"}]}})
                }
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                method::SETUP_START => {
                    json!({"flow_id": "f1", "step": {"kind": "progress", "title": "Asking"}})
                }
                method::SETUP_STEP => {
                    json!({"flow_id": "f1", "step": {"kind": "error", "title": "Amy's home is not reachable"}})
                }
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
        }
    }

    /// A module that answers `hello` as `said`, and every later request
    /// with an empty answer.
    async fn module_saying(mut listener: Listener, said: &'static str) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({"session": "s1", "seq": 1});
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => {
                    json!({"protocol": 1, "module": {"id": said, "name": "Tailscale", "version": "1", "offers": []}})
                }
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                _ => json!({}),
            };
            if ws.send(Message::text(rpc::response(id, &result))).await.is_err() {
                return;
            }
        }
    }

    /// The program of the WireGuard VPN, `tssm`, is the Tailscale module
    /// without `--id`: one that does not know the flag answers as
    /// `tailscale`, and is refused as `wireguard`, with the reason.
    #[tokio::test]
    async fn a_program_of_two_modules_that_answers_as_the_other_is_refused() {
        let h = crate::api::tests::home().await;
        let core = h.core.clone();
        let run_dir = core.cfg.runtime_dir.clone();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "wireguard");
        let listener = Listener::bind(&endpoint).unwrap();
        tokio::spawn(module_saying(listener, "tailscale"));
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (_calls, mut calls_rx) = mpsc::channel(4);
        let r = tokio::time::timeout(
            Duration::from_secs(5),
            session(&core, "wireguard", ws, &mut calls_rx),
        )
        .await
        .expect("refused at once");
        let Err(Ended::Wrong(e)) = r else {
            panic!("not refused as a wrong answer");
        };
        assert!(
            e.contains("'tailscale', not 'wireguard'") && e.contains("older than this HomeSM"),
            "{e}"
        );
    }

    /// A set-up answer is `{flow_id, step}`: the core's own conversation
    /// with the module of other homes says the module's error at once,
    /// instead of waiting for a device that will not come.
    #[tokio::test]
    async fn the_homes_modules_error_step_is_said() {
        let h = crate::api::tests::home().await;
        let core = h.core.clone();
        let run_dir = core.cfg.runtime_dir.clone();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "homes");
        let listener = Listener::bind(&endpoint).unwrap();
        tokio::spawn(refusing_module(listener));
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (calls, mut calls_rx) = mpsc::channel(4);
        lock(&core.host.mods).get_mut("homes").unwrap().calls = Some(calls);
        let core2 = core.clone();
        let running = tokio::spawn(async move { session(&core2, "homes", ws, &mut calls_rx).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !core.host.is_running("homes") {
            assert!(tokio::time::Instant::now() < deadline, "the module did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let e = crate::homes::module_flow(&core, "show", json!({}))
            .await
            .unwrap_err();
        assert_eq!(e.code, "invalid");
        assert_eq!(e.message, "Amy's home is not reachable");
        running.abort();
    }

    async fn reconnect_module(mut listener: Listener) {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let dev = |id: &str, availability: &str| {
            json!({"device": id, "identifiers": [{"scheme": "zigbee_ieee", "value": id}],
                "availability": availability, "model": "Plug",
                "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]})
        };
        let mut seq = 1;
        let mut cursor = || {
            seq += 1;
            json!({"session": "s1", "seq": seq})
        };
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => {
                    json!({"protocol": 1, "module": {"id": "sim", "name": "Plugs", "version": "1",
                    "offers": ["setup"], "setup": [{"id": "reconnect", "title": "Reconnect", "purpose": "reconnect"}]}})
                }
                method::INVENTORY_SNAPSHOT => {
                    json!({"cursor": cursor(), "devices": [dev("plug", "offline"), dev("lamp", "offline")]})
                }
                method::VALUES_SNAPSHOT => json!({"cursor": cursor(), "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                method::SETUP_START => {
                    let flow = format!("f_{}", params["device"].as_str().unwrap_or_default());
                    json!({"flow_id": flow, "step": {"kind": "progress", "title": "Waiting"}})
                }
                method::SETUP_STEP => {
                    json!({"flow_id": params["flow_id"], "step": {"kind": "progress", "title": "Waiting"}})
                }
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
            if method == method::SETUP_START {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let (back, answered) = match params["device"].as_str() {
                    Some("plug") => (
                        json!({"cursor": cursor(), "updated": [dev("plug", "online")]}),
                        "plug",
                    ),
                    _ => (
                        json!({"cursor": cursor(), "added": [dev("plug2", "online")]}),
                        "plug2",
                    ),
                };
                let flow = format!("f_{}", params["device"].as_str().unwrap_or_default());
                let done =
                    json!({"flow_id": flow, "step": {"kind": "done", "title": "Done", "device": answered}});
                for (m, p) in [(method::INVENTORY_CHANGED, back), (method::SETUP_UPDATED, done)] {
                    ws.send(Message::text(rpc::notification(m, &p))).await.unwrap();
                }
            }
        }
    }

    /// Reconnecting through the API: configuring the device is enough to
    /// start it and answer its steps, controlling it is not; the device that
    /// comes back keeps its id and is recorded as reconnected once; another
    /// device answering is no reconnection; a module without the
    /// conversation, a device of the core's own and a stopped module are
    /// refused.
    #[tokio::test]
    async fn a_device_is_reconnected_through_its_modules_conversation() {
        use crate::api::tests::{As, call, home, person};
        use crate::model::{Right, Rights};
        use axum::http::StatusCode;

        let h = home().await;
        let core = h.core.clone();
        let run_dir = core.cfg.runtime_dir.clone();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "sim");
        let listener = Listener::bind(&endpoint).unwrap();
        tokio::spawn(reconnect_module(listener));
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (calls, mut calls_rx) = mpsc::channel(4);
        lock(&core.host.mods).get_mut("sim").unwrap().calls = Some(calls);
        let core2 = core.clone();
        let running = tokio::spawn(async move { session(&core2, "sim", ws, &mut calls_rx).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !core.host.is_running("sim") || lock(&core.model).by_module.len() < 2 {
            assert!(tokio::time::Instant::now() < deadline, "the module did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let id_of = |mdev: &str| lock(&core.model).by_module[&("sim".to_owned(), mdev.to_owned())].clone();
        let (plug, lamp) = (id_of("plug"), id_of("lamp"));

        let ben = person(
            &core,
            "ben",
            Rights {
                home: Right::See,
                devices: [(plug.clone(), Right::Configure), (lamp.clone(), Right::Configure)].into(),
                ..Default::default()
            },
        )
        .await;
        let eva = person(
            &core,
            "eva",
            Rights {
                home: Right::Control,
                ..Default::default()
            },
        )
        .await;
        let (sb, se) = (
            crate::api::tests::session(&core, &ben),
            crate::api::tests::session(&core, &eva),
        );
        let post = |s: &str, path: String, body: Option<Json>| {
            let core = core.clone();
            let s = s.to_owned();
            async move { call(&core, As::Cookie(&s), None, "POST", &path, body, &[]).await }
        };

        let r = post(&se, format!("/devices/{plug}/reconnect"), None).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        let r = post(&sb, format!("/devices/{plug}/reconnect"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert_eq!(r.json["flow_id"], "f_plug");
        let step = json!({"input": {}});
        let r = post(&se, "/setup/f_plug/step".into(), Some(step.clone())).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);

        let reconnected = |device: &str| -> Vec<Json> {
            lock(&core.history)
                .pending_activity()
                .iter()
                .map(|a| a.json())
                .filter(|a| a["what"] == "reconnected" && a["device"] == device)
                .collect()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while reconnected(&plug).is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "no reconnected entry");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let r = post(&sb, "/setup/f_plug/step".into(), Some(step)).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "configuring the device answers its steps: {}",
            r.json
        );
        let entries = reconnected(&plug);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0]["cause"]["id"], json!(ben));
        assert_eq!(id_of("plug"), plug, "the same device");
        assert_eq!(
            lock(&core.model).devices[&plug].info.availability,
            proto::Availability::Online
        );

        // A device that answers already is not reconnected: nothing is recorded.
        let r = post(&sb, format!("/devices/{plug}/reconnect"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(reconnected(&plug).len(), 1, "the plug answered already");

        // For the lamp another device answers: no reconnection of the lamp.
        let r = post(&sb, format!("/devices/{lamp}/reconnect"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !lock(&core.model)
            .by_module
            .contains_key(&("sim".to_owned(), "plug2".to_owned()))
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the other device did not join"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(reconnected(&lamp).is_empty());

        // Without the conversation; a device of the core's own; a stopped module.
        lock(&core.host.mods).get_mut("sim").unwrap().setup.clear();
        let r = post(&sb, format!("/devices/{plug}/reconnect"), None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_command")
        );
        let amy = person(&core, "amy", Rights::administrator()).await;
        let sa = crate::api::tests::session(&core, &amy);
        let machine = lock(&core.model)
            .devices
            .values()
            .find(|d| d.module == crate::machine::MODULE)
            .map(|d| d.id.clone());
        if let Some(m) = machine {
            let r = post(&sa, format!("/devices/{m}/reconnect"), None).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid")
            );
        }
        running.abort();
        lock(&core.host.mods).get_mut("sim").unwrap().state = "stopped".into();
        let r = post(&sb, format!("/devices/{plug}/reconnect"), None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::SERVICE_UNAVAILABLE, "module_unavailable")
        );
    }

    /// A module that says it is failing still takes requests (a network to
    /// restart, a conversation to set its radio up again); one starting or
    /// stopped does not.
    #[tokio::test]
    async fn a_failing_module_is_still_asked() {
        let h = crate::api::tests::home().await;
        let core = &h.core;
        let (calls, mut asked) = mpsc::channel::<Call>(4);
        tokio::spawn(async move {
            while let Some(c) = asked.recv().await {
                let _ = c.reply.send(Ok(json!({ "asked": c.method })));
            }
        });
        lock(&core.host.mods).get_mut("sim").unwrap().calls = Some(calls);
        for (state, answered) in [
            ("running", true),
            ("degraded", true),
            ("failing", true),
            ("starting", false),
            ("stopped", false),
        ] {
            lock(&core.host.mods).get_mut("sim").unwrap().state = state.into();
            let r = core
                .host
                .call("sim", method::OPERATION_START, json!({}), 1000)
                .await;
            assert_eq!(r.is_ok(), answered, "{state}: {r:?}");
            if let Err(e) = r {
                assert_eq!(e.code, code::NOT_READY, "{state}");
            }
        }
    }

    /// The module table's flags: a tunnel module is told where the tunnel
    /// door is, and only it; a program that serves two modules is told which
    /// one it is started as; Tailscale is told neither `--core-http` nor
    /// `--id`; the InfluxDB export keeps `--core-http`. The Tailscale and
    /// WireGuard modules are the same program, found the same way.
    #[test]
    fn the_module_table_says_what_a_module_is_told() {
        let dir = std::env::temp_dir().join(format!("homesm-flags-{}", homesm_base::ids::random(8)));
        let tssm = dir.join("tssm");
        let cfg = Config {
            data_dir: dir.clone(),
            runtime_dir: dir.join("run"),
            listen: "0.0.0.0:8080".into(),
            link_listen: None,
            ui_dir: None,
            exe: dir.join("homesm"),
            safe_mode: false,
            remote_link: Default::default(),
            zeesm: None,
            zwsm: None,
            mtsm: None,
            thsm: None,
            tssm: Some(tssm.clone()),
            service_modules: Vec::new(),
            developer: Default::default(),
            beside: Default::default(),
        };
        let door: std::net::SocketAddr = "127.0.0.1:41999".parse().unwrap();
        let told = |id: &str, door: Option<std::net::SocketAddr>| {
            more_arguments(id, &cfg, door).map(|v| {
                v.into_iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect::<Vec<String>>()
            })
        };
        assert_eq!(
            told("tailscale", Some(door)).unwrap(),
            ["--core-tunnel", "127.0.0.1:41999"]
        );
        assert_eq!(
            told("wireguard", Some(door)).unwrap(),
            ["--id", "wireguard", "--core-tunnel", "127.0.0.1:41999"]
        );
        assert_eq!(
            told("influxdb", Some(door)).unwrap(),
            ["--core-http", "0.0.0.0:8080"]
        );
        for id in ["sim", "zigbee", "online", "phones", "commands"] {
            assert!(told(id, Some(door)).unwrap().is_empty(), "{id}");
        }
        // A door on IPv6's loopback (a machine without IPv4 there).
        assert_eq!(
            told("wireguard", Some("[::1]:41999".parse().unwrap())).unwrap(),
            ["--id", "wireguard", "--core-tunnel", "[::1]:41999"]
        );
        // A tunnel module does not start while the door is not open.
        assert!(told("tailscale", None).is_err());
        assert!(told("wireguard", None).is_err());
        assert!(told("influxdb", None).is_ok());
        // The table: tunnel modules, the one that is told its id, the caps.
        let tunnels: Vec<&str> = KNOWN.iter().filter(|k| k.tunnel).map(|k| k.id).collect();
        assert_eq!(tunnels, ["tailscale", "wireguard"]);
        let named: Vec<&str> = KNOWN.iter().filter(|k| k.names_id).map(|k| k.id).collect();
        assert_eq!(named, ["wireguard"]);
        let wg = KNOWN.iter().find(|k| k.id == "wireguard").unwrap();
        assert_eq!((wg.role, wg.memory_mib, wg.connects.len()), (None, 16, 0));
        assert!(own_id("wireguard"));
        // Both found as tssm, off until someone turns them on.
        let host = Host::new(&cfg, Vec::new());
        let mods = lock(&host.mods);
        for id in ["tailscale", "wireguard"] {
            assert_eq!(mods[id].program.as_deref(), Some(tssm.as_path()), "{id}");
            assert!(!mods[id].enabled, "{id}");
            assert_eq!(mods[id].cap_mib, 16, "{id}");
        }
        drop(mods);
        // Without tssm neither is listed.
        let none = Host::new(
            &Config {
                tssm: None,
                ..cfg.clone()
            },
            Vec::new(),
        );
        let mods = lock(&none.mods);
        assert!(!mods.contains_key("tailscale") && !mods.contains_key("wireguard"));
    }

    /// A running module that puts its `private/` folder into its backup:
    /// the core leaves it out all the same.
    #[tokio::test]
    async fn a_running_modules_private_folder_is_left_out_of_its_backup() {
        let h = crate::api::tests::home().await;
        let core = h.core.clone();
        let run_dir = core.cfg.runtime_dir.clone();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "homes");
        let mut listener = Listener::bind(&endpoint).unwrap();
        tokio::spawn(async move {
            let stream = listener.accept(None).await.unwrap();
            let mut ws = ws_server(stream).await.unwrap();
            let cursor = json!({"session": "s1", "seq": 1});
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(text) = msg else { continue };
                let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                    continue;
                };
                let result = match method.as_str() {
                    method::HELLO => json!({"protocol": 1, "module": {"id": "homes", "name": "Other homes",
                        "version": "1", "offers": ["backup"]}}),
                    method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                    method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                    method::HEALTH => json!({"state": "ok"}),
                    method::BACKUP => {
                        let folder = std::path::PathBuf::from(params["folder"].as_str().unwrap());
                        std::fs::create_dir_all(folder.join("private")).unwrap();
                        std::fs::write(folder.join("links.json"), b"[]").unwrap();
                        std::fs::write(folder.join("private/token"), b"a token").unwrap();
                        json!({"files": [{"path": "links.json", "bytes": 2, "sha256": "x"}]})
                    }
                    _ => json!({}),
                };
                ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
            }
        });
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (calls, mut calls_rx) = mpsc::channel(4);
        lock(&core.host.mods).get_mut("homes").unwrap().calls = Some(calls);
        let core2 = core.clone();
        let running = tokio::spawn(async move { session(&core2, "homes", ws, &mut calls_rx).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !core.host.is_running("homes") {
            assert!(tokio::time::Instant::now() < deadline, "the module did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let id = crate::backup::make(&core).await.unwrap();
        let tar = core.cfg.data_dir.join("backups").join(format!("{id}.tar"));
        let names = crate::backup::read_tar(&tar, &core.cfg.data_dir.join("unpacked")).unwrap();
        assert!(names.iter().any(|n| n == "modules/homes/links.json"), "{names:?}");
        assert!(names.iter().all(|n| !n.contains("private")), "{names:?}");
        running.abort();
    }

    /// A set-up conversation through the API: a multi-line field's value of
    /// 4,096 characters reaches the module as it was typed, line ends and
    /// all; a person who started it through a tunnel's door is given no
    /// `client_address`, one straight from the home network is.
    #[tokio::test]
    async fn a_multiline_value_reaches_the_module_as_typed() {
        use crate::api::tests::{As, call, person, session as signed_in};
        let h = crate::api::tests::home().await;
        let core = h.core.clone();
        let run_dir = core.cfg.runtime_dir.clone();
        std::fs::create_dir_all(&run_dir).unwrap();
        let endpoint = proto::transport::endpoint_for(&run_dir, "wled");
        let mut listener = Listener::bind(&endpoint).unwrap();
        let (got_tx, mut got) = mpsc::channel::<(String, Json)>(8);
        tokio::spawn(async move {
            let stream = listener.accept(None).await.unwrap();
            let mut ws = ws_server(stream).await.unwrap();
            let cursor = json!({"session": "s1", "seq": 1});
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(text) = msg else { continue };
                let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                    continue;
                };
                let result = match method.as_str() {
                    method::HELLO => json!({"protocol": 1, "module": {"id": "wled", "name": "WLED",
                        "version": "1", "offers": ["setup"], "setup": [{"id": "connect", "title": "Set up"}]}}),
                    method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                    method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                    method::HEALTH => json!({"state": "ok"}),
                    method::SETUP_START => {
                        json!({"flow_id": "f_5d81", "step": {"kind": "form", "title": "Paste",
                        "form": {"type": "object", "required": ["config"], "properties": {"config": {
                            "type": "string", "format": "multiline", "minLength": 1, "maxLength": 4096}}}}})
                    }
                    method::SETUP_STEP => {
                        json!({"flow_id": "f_5d81", "step": {"kind": "done", "title": "Done"}})
                    }
                    _ => json!({}),
                };
                if matches!(method.as_str(), method::SETUP_START | method::SETUP_STEP) {
                    got_tx.send((method.clone(), params.clone())).await.unwrap();
                }
                ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
            }
        });
        let stream = proto::transport::connect(&endpoint).await.unwrap();
        let ws = proto::transport::ws_client(stream).await.unwrap();
        let (calls, mut calls_rx) = mpsc::channel(4);
        lock(&core.host.mods).get_mut("wled").unwrap().calls = Some(calls);
        let core2 = core.clone();
        let running = tokio::spawn(async move { session(&core2, "wled", ws, &mut calls_rx).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !core.host.is_running("wled") {
            assert!(tokio::time::Instant::now() < deadline, "the module did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let amy = person(&core, "amy", crate::model::Rights::administrator()).await;
        let sa = signed_in(&core, &amy);
        for (from, told) in [
            ("tunnel:192.168.1.20", None),
            ("192.168.1.20", Some("192.168.1.20")),
        ] {
            let r = call(
                &core,
                As::Cookie(&sa),
                Some(from),
                "POST",
                "/modules/wled/setup",
                Some(json!({ "flow": "connect" })),
                &[],
            )
            .await;
            assert_eq!(r.status, axum::http::StatusCode::OK, "{from}: {}", r.json);
            assert_eq!(
                r.json["step"]["form"]["properties"]["config"]["format"],
                "multiline"
            );
            let (m, params) = got.recv().await.unwrap();
            assert_eq!(m, method::SETUP_START);
            assert_eq!(params["client_address"].as_str(), told, "{from}: {params}");
        }
        // A pasted configuration file: CRLF and LF lines, tabs, text beyond
        // ASCII, 4,096 characters (code points, as `maxLength` counts them)
        // in many more bytes.
        let mut text = String::from(
            "[Interface]\r\nPrivateKey = made-up\r\nAddress = 10.8.0.2/24\n\n[Peer]\n\t# note\n",
        );
        while text.chars().count() < 4096 {
            text.push_str("# the server's file, \u{dc}berlingen, \u{41a}\u{438}\u{457}\u{432} \u{1f511}\n");
        }
        let text: String = text.chars().take(4096).collect();
        assert!(text.len() > 4096 && text.chars().count() == 4096);
        let r = call(
            &core,
            As::Cookie(&sa),
            Some("192.168.1.20"),
            "POST",
            "/setup/f_5d81/step",
            Some(json!({ "input": { "config": text } })),
            &[],
        )
        .await;
        assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.json);
        assert_eq!(r.json["step"]["kind"], "done");
        let (m, params) = got.recv().await.unwrap();
        assert_eq!(m, method::SETUP_STEP);
        assert_eq!(params["input"]["config"].as_str(), Some(text.as_str()));
        running.abort();
    }

    /// A module started from this program commits its allocator's pages as it uses them, so
    /// that its memory cap counts what it uses (`ALLOCATOR_ENV`); its role and nothing else on
    /// the command line before the host's own options.
    #[test]
    fn a_module_of_this_program_has_its_allocator_commit_as_it_uses() {
        use std::ffi::OsStr;
        let c = own_module(std::path::Path::new("/opt/homesm/bin/homesm"), "sim");
        let c = c.as_std();
        assert_eq!(c.get_program(), OsStr::new("/opt/homesm/bin/homesm"));
        assert_eq!(
            c.get_args().collect::<Vec<_>>(),
            [OsStr::new("module"), OsStr::new("sim")]
        );
        let mut envs: Vec<_> = c.get_envs().collect();
        envs.sort();
        // The allocator's option, and none of what the program a service manager started told
        // the core about an update: those are removed from the module's environment.
        assert_eq!(
            envs,
            [
                (OsStr::new("HOMESM_ENTRY"), None),
                (OsStr::new("HOMESM_INSTALLED_AS"), None),
                (OsStr::new("HOMESM_LAUNCHED"), None),
                (
                    OsStr::new("MIMALLOC_PAGE_COMMIT_ON_DEMAND"),
                    Some(OsStr::new("1"))
                ),
            ]
        );
        // A module's own program is started without them too.
        let other = module_command(std::path::Path::new("/opt/homesm/bin/zeesm"));
        let removed: Vec<_> = other
            .as_std()
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k)
            .collect();
        assert_eq!(removed.len(), crate::update::LAUNCH_ENV.len());
        for name in crate::update::LAUNCH_ENV {
            assert!(removed.contains(&OsStr::new(name)), "{name}");
        }
    }

    /// The module of this program that a service manager starts, not the core (the phones
    /// module, for its right of its own), has the allocator's option of [`ALLOCATOR_ENV`] in
    /// the service files of both service managers, as the modules the core starts have it.
    #[test]
    fn a_module_a_service_manager_starts_has_the_allocator_option_too() {
        let (name, value) = ALLOCATOR_ENV;
        let systemd = include_str!("../../../packaging/linux/homesm-phones.service");
        let line = format!("Environment={name}={value}");
        assert!(systemd.lines().any(|l| l == line), "{line}");
        let openrc = include_str!("../../../packaging/smhub/CONTROL/openrc-phones");
        let line = format!("export {name}={value}");
        assert!(openrc.lines().any(|l| l == line), "{line}");
    }
}

#[cfg(test)]
mod calls_tests;
#[cfg(test)]
mod developer_tests;
#[cfg(test)]
mod frozen_tests;
