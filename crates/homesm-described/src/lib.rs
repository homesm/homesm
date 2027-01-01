//! The module for devices described in a file (`described`): simple HTTP,
//! MQTT and Modbus TCP devices that need no code of their own, following
//! the device description format (`docs/contracts/device-descriptions.md`).
//! How it works, what it supports and its limits are in
//! `docs/modules/described.md`.
//!
//! The `homesm` program runs it as `homesm module described --endpoint
//! <socket or pipe> --data <folder>`, through [`run`].

#[cfg(test)]
mod broken_tests;
mod convert;
mod desc;
mod describe;
mod device;
mod find;
mod guard;
mod http;
mod modbus;
mod mqtt;
mod pattern;
mod setup;
pub mod share;
mod store;
#[cfg(test)]
mod testdevice;
mod tester;
mod topic;
pub mod written;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use homesm_base::Data;
use homesm_base::catalogue::{ArgDef, ArgMax, ValueType};
use homesm_modkit::{Notifier, Reply, Request};
use homesm_protocol::{
    Availability, CommandParams, Health, HealthState, ModuleInfo, Network, NetworkState, OpState, Operation,
    RpcError, SetupFlow, SetupStep, SetupStepParams, Step, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::desc::{Library, LimitUse, Model, Protocol};
use crate::device::{DeviceMsg, Driver, Instance, Settings};
use crate::mqtt::{BrokerHandle, BrokerState};
use crate::setup::{Flows, Stage};
use crate::store::{Broker, Configured, Store};

/// Every limit of the module, in one place (`docs/modules/described.md`).
pub mod limits {
    use std::time::Duration;

    /// Devices one module holds.
    pub const DEVICES: usize = 100;
    /// Description files read from `<data>/descriptions/`.
    pub const DESCRIPTION_FILES: usize = 200;
    /// The size of one description file.
    pub const DESCRIPTION_BYTES: u64 = 256 * 1024;
    /// The shortest interval of a poll or a Modbus read.
    pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
    /// An HTTP answer, at most.
    pub const HTTP_BODY: usize = 64 * 1024;
    /// An HTTP request's time-out when the description gives none, and the
    /// longest a description may give.
    pub const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
    pub const HTTP_TIMEOUT_MAX: Duration = Duration::from_secs(30);
    /// Connecting to an HTTP device, and its TLS handshake: each at most
    /// this long, inside the request's time-out.
    pub const CONNECT: Duration = Duration::from_secs(3);
    /// The shortest time between two polls of a device at an address the
    /// person entered over HTTPS: the cost of a handshake on a small board
    /// is not measured.
    pub const HTTPS_EVERY: Duration = Duration::from_secs(5);
    /// The shortest time between two polls of a host a description writes
    /// out, for every description.
    pub const FIXED_HOST_EVERY: Duration = Duration::from_secs(60);
    /// The longest wait an answer 429 with `Retry-After` puts on a device's
    /// polls; a longer one counts as this.
    pub const RETRY_AFTER_MAX: Duration = Duration::from_secs(3600);
    /// An MQTT packet the connection accepts, and a message a device reads.
    pub const MQTT_PACKET: usize = 128 * 1024;
    pub const MQTT_PAYLOAD: usize = 64 * 1024;
    /// Topics one MQTT device listens on.
    pub const MQTT_TOPICS_PER_DEVICE: usize = 32;
    /// Requests waiting for the broker task, and in the MQTT client's queue.
    pub const BROKER_QUEUE: usize = 64;
    /// How soon after a message the broker's copies of it are expected (one
    /// for each other subscription it matches); they are dropped.
    pub const MQTT_COPIES: Duration = Duration::from_millis(100);
    /// MQTT topics added with "Add an MQTT topic" (each one subscription;
    /// they count among the devices), and the longest topic, in characters.
    pub const TOPICS: usize = 50;
    pub const TOPIC_LENGTH: usize = 256;
    /// A topic's message as text, in characters; a longer one is cut.
    pub const TOPIC_TEXT: usize = 1000;
    /// Messages one topic takes: this many a second, and this many at once
    /// after a quiet spell. The others are dropped and counted, and the
    /// count is reported this long after the first one dropped.
    pub const TOPIC_RATE: f64 = 10.0;
    pub const TOPIC_BURST: f64 = 10.0;
    pub const TOPIC_DROP_REPORT: Duration = Duration::from_secs(1);
    /// A topic's values (`text`, `number`) go out at most this often; the
    /// latest message of the stretch when it ends. Events go out at once.
    pub const TOPIC_VALUES_EVERY: Duration = Duration::from_secs(1);
    /// Dropped messages are logged at most this often for one topic.
    pub const TOPIC_DROP_WARN: Duration = Duration::from_secs(600);
    /// A Modbus request's time-out, connecting included.
    pub const MODBUS_TIMEOUT: Duration = Duration::from_secs(3);
    /// Values read together: at most this many unused registers between
    /// them, and this many registers in one read.
    pub const MODBUS_GAP: u32 = 8;
    pub const MODBUS_SPAN: u16 = 64;
    /// Messages and commands waiting for one device.
    pub const DEVICE_QUEUE: usize = 16;
    /// Entries of a description's `match`.
    pub const MATCH_ENTRIES: usize = 50;
    /// Finding a device on the network (`find.rs`): service types asked in
    /// one search, how long it listens, and entries found kept in one
    /// conversation, never stored. The service types past the first 16 are
    /// named in the module's health.
    pub const SEARCH_SERVICES: usize = 16;
    pub const SEARCH_WAIT: Duration = Duration::from_secs(3);
    pub const FOUND: usize = 64;
    /// The steps of the patterns of `match` that matching the answers of
    /// one search may take, all its answers together; past them the rest
    /// of the answers are left out. It is done in the search's task, never
    /// on the module's own loop.
    pub const MATCH_STEPS: u64 = 2_000_000;
    /// One search of the network is under way at a time; conversations
    /// that start one meanwhile share the next question, so the module asks
    /// at most once in each wait.
    pub const SEARCHES: usize = 1;
    /// Addresses whose pace the module keeps beside its devices': one asked
    /// from a conversation (a device being added, a try) and a host written
    /// out, by the address, so that an answer 429's wait and a host written
    /// out's minute hold for a person's own Add and Try too, and for a device
    /// removed and added again. Those whose waits are over go first.
    pub const PACES: usize = 100;
    /// Open set-up conversations, and how long one waits for an answer.
    pub const FLOWS: usize = 8;
    pub const FLOW_IDLE: Duration = Duration::from_secs(600);
    /// How long trying a device or a broker may take in a set-up step
    /// (a step is answered within the protocol's 5 s).
    pub const TRY: Duration = Duration::from_millis(4500);
    /// How long accepting a device's certificate in Reconnect may take: a
    /// handshake alone, which learns it, and then a try with only that one
    /// accepted. The step answers at once that it is accepting, and the
    /// outcome follows (`setup.updated`).
    pub const RECONNECT_ACCEPT: Duration = CONNECT.saturating_add(TRY);
    /// Addresses found under a device's announced name where Reconnect
    /// completes a handshake, all together and within [`CONNECT`], for a
    /// device with a remembered certificate: only one that shows it there
    /// is offered. A handshake alone; nothing else is sent.
    pub const RECONNECT_HANDSHAKES: usize = 4;
    /// How long an MQTT device has to say something when it is added or
    /// tried.
    pub const MQTT_LISTEN: Duration = Duration::from_secs(3);
    /// Messages kept while a device is tried, and how much of an answer a
    /// try shows.
    pub const LISTEN_MESSAGES: usize = 64;
    pub const TRY_ANSWER: usize = 2000;
}

/// The module's id, name, version and what it offers.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("described", "Described devices", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove", "descriptions"])
        .setup(vec![
            SetupFlow::new("add", "Add a described device").purpose(purpose::ADD),
            SetupFlow::new("broker", "Set the MQTT broker"),
            SetupFlow::new("topic", "Add an MQTT topic"),
            SetupFlow::new("describe", "Describe a device"),
            SetupFlow::new("reconnect", "Reconnect a described device").purpose(purpose::RECONNECT),
        ])
        .connects(&[connects::LAN])
        .brands(&["Modbus", "MQTT", "Eastron"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: homesm_modkit::Args) -> std::io::Result<()> {
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let (internal_tx, internal_rx) = mpsc::channel(limits::FLOWS * 2);
    let (broker_tx, broker_rx) = mpsc::channel(8);
    let (problems_tx, problems_rx) = mpsc::channel(limits::DEVICES);
    let mut module = Module {
        data: args.data_dir.clone(),
        notifier,
        lib: Library::default(),
        store: Store::default(),
        store_problem: None,
        devices: BTreeMap::new(),
        missing: Vec::new(),
        flows: Flows::default(),
        broker: None,
        broker_gen: 0,
        broker_state: None,
        internal: internal_tx,
        broker_tx,
        problems_tx,
        mqtt_socket: mqtt_socket(&args),
        finder: find::Finder::default(),
        searches: Searches::default(),
        paces: BTreeMap::new(),
    };
    module.start();
    let task = tokio::spawn(module.serve(requests, internal_rx, broker_rx, problems_rx));
    let result = runner.run(&args).await;
    task.abort();
    result
}

/// HomeSM's own broker's socket, which the core names with `--mqtt`.
fn mqtt_socket(args: &homesm_modkit::Args) -> Option<PathBuf> {
    let i = args.rest.iter().position(|a| a == "--mqtt")?;
    args.rest.get(i + 1).map(PathBuf::from)
}

/// A set-up step's attempt to reach a device or a broker, finished.
enum Internal {
    /// `reply`: the step's answer; none when the step answered already that
    /// the module is at it, and the outcome follows as `setup.updated`.
    Tried {
        flow: String,
        result: Tried,
        reply: Option<Reply<SetupStep>>,
    },
    /// A description tried on a device (`describe`).
    Tested(Box<describe::Tested>),
    /// The search of the network ended (`find.rs`): what it kept, for the
    /// conversations it was asked for.
    Found { seen: Vec<find::Seen> },
    /// Reconnect's handshakes at the addresses found under a device's
    /// announced name ended: the first, in the order found, that shows the
    /// device's remembered certificate.
    Shown {
        flow: String,
        device: String,
        found: Option<Settings>,
    },
}

enum Tried {
    /// `Ok(true)`: the device answered; `Ok(false)`: an MQTT device said
    /// nothing yet.
    Device {
        model: Arc<Model>,
        settings: Settings,
        /// The certificate an HTTPS device showed, to be remembered for it.
        pin: Option<String>,
        /// What an HTTP device answered, which its task starts from.
        asked: Option<http::Asked>,
        /// The name it announced on the network, when it was chosen from what
        /// a search found and added at the found address.
        announced: Option<String>,
        outcome: Result<bool, String>,
    },
    Broker {
        cfg: Broker,
        outcome: Result<(), String>,
    },
    /// Reconnect, once the person chose: a device's new certificate
    /// accepted, or the device asked again at its address or at a new one.
    /// `settings` are the ones it is kept with when it answered; the
    /// outcome, the certificate to remember and what it answered.
    Reconnected {
        device: String,
        settings: Settings,
        back: Back,
        /// The address found under its name, when the person chose it.
        found: Option<Settings>,
        outcome: Result<(Option<String>, Option<http::Asked>), String>,
    },
}

/// How a device came back in Reconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    /// The person accepted its new certificate, or plain HTTP.
    Accepted,
    /// It answered again at its address.
    Again,
    /// It answered at the new address the person entered.
    Moved,
}

struct DeviceHandle {
    inst: Arc<Instance>,
    tx: Option<mpsc::Sender<DeviceMsg>>,
    task: Option<JoinHandle<()>>,
    /// Why the device cannot run, when it cannot.
    problem: Option<String>,
    /// What keeps a running device from being reached that the person can
    /// mend: another certificate (Reconnect).
    trouble: Option<String>,
    /// When an HTTP device may be asked again, kept across a new start of
    /// its task.
    pace: http::Paced,
    /// Whether the device answers, as its task last found.
    reached: Arc<std::sync::atomic::AtomicBool>,
}

struct Module {
    /// HomeSM's own broker's socket on this machine, when the core named one.
    mqtt_socket: Option<PathBuf>,
    data: PathBuf,
    notifier: Notifier,
    lib: Library,
    store: Store,
    store_problem: Option<String>,
    devices: BTreeMap<String, DeviceHandle>,
    /// Configured devices whose description is not loaded.
    missing: Vec<Configured>,
    flows: Flows,
    broker: Option<(BrokerHandle, JoinHandle<()>)>,
    broker_gen: u64,
    broker_state: Option<BrokerState>,
    internal: mpsc::Sender<Internal>,
    broker_tx: mpsc::Sender<(u64, BrokerState)>,
    /// Device tasks tell their problems here: a device's id and its problem.
    problems_tx: mpsc::Sender<(String, Option<String>)>,
    /// Where a conversation's search of the network asks (`find.rs`).
    finder: find::Finder,
    /// The search under way and the conversations waiting for the next.
    searches: Searches,
    /// The paces kept by address ([`limits::PACES`]).
    paces: BTreeMap<String, http::Paced>,
}

/// A conversation that waits for a search, with the descriptions it looks
/// for.
type Wanting = (String, Vec<Arc<Model>>);

/// The searches of the network: one under way at a time
/// ([`limits::SEARCHES`]), with the conversations it answers; conversations
/// that ask meanwhile wait, and share the next question. A search whose
/// conversations all ended is stopped.
#[derive(Default)]
struct Searches {
    running: Option<(JoinHandle<()>, Vec<Wanting>)>,
    waiting: Vec<Wanting>,
}

fn fail(back: Stage, title: &str, text: String) -> (Option<Stage>, Step) {
    (
        Some(Stage::Failed(Box::new(back))),
        setup::error_step(title, text),
    )
}

fn unheard_step(model: &Model) -> Step {
    Step::choice(
        "Nothing heard from the device yet",
        Some(format!(
            "The broker took the subscription, but the {} said nothing within 3 seconds. Check the \
             topic; a device that reports rarely can be added anyway.",
            model.label()
        )),
        vec![
            homesm_protocol::Choice::new("add", "Add it anyway"),
            homesm_protocol::Choice::new("back", "Go back"),
        ],
    )
}

fn done_step(model: &Model, pinned: bool) -> Step {
    let certificate = if pinned {
        " Its certificate is remembered: HomeSM takes only this one from it. If it ever shows another, it goes \
         offline and its page offers Reconnect."
    } else {
        ""
    };
    Step::done(
        "Device added",
        Some(format!(
            "The {} answered and is added.{certificate} It is listed with the other devices, where it can be \
             given a name and a room.",
            model.label()
        )),
    )
}

/// The done step after "Add it anyway": the device is added, and nothing was
/// heard from it yet.
fn added_unheard_step(model: &Model) -> Step {
    Step::done(
        "Device added",
        Some(format!(
            "The {} is added. Nothing was heard from it yet: its values appear when it reports. It is listed \
             with the other devices, where it can be given a name and a room.",
            model.label()
        )),
    )
}

/// The health's detail from its problems: a problem of several lines stands
/// apart from the others on lines of its own, the others are joined by
/// "; ". At most 2000 bytes, cut at a character.
fn health_detail(problems: &[String]) -> String {
    let mut detail = String::new();
    for (i, p) in problems.iter().enumerate() {
        if i > 0 {
            detail.push_str(if p.contains('\n') || problems[i - 1].contains('\n') {
                "\n"
            } else {
                "; "
            });
        }
        detail.push_str(p);
    }
    if detail.len() > 2000 {
        let mut cut = 2000;
        while !detail.is_char_boundary(cut) {
            cut -= 1;
        }
        detail.truncate(cut);
    }
    detail
}

/// A device as the person knows it: its description's name and, for an HTTP
/// or a Modbus device, where it is asked.
fn device_name(inst: &Instance) -> String {
    match address_of(inst) {
        Some(at) => format!("The {} at {at}", inst.model.label()),
        None => format!("The {} ({})", inst.model.label(), inst.id),
    }
}

/// Where an HTTP or a Modbus device is asked: its host and port.
fn address_of(inst: &Instance) -> Option<String> {
    let conn = inst.model.desc.connection.as_ref()?;
    if let Some(h) = &conn.http {
        return inst.fill(h.authority()).ok();
    }
    let m = conn.modbus.as_ref()?;
    let host = inst.fill(m.host.as_deref()?).ok()?;
    let port = m.port.as_ref().and_then(|p| inst.number(p).ok()).unwrap_or(502);
    Some(format!("{host}:{port}"))
}

/// The setting that is a device's whole host, which "Enter another address"
/// changes: the one setting of an HTTP address the person entered, or of a
/// Modbus host.
fn host_setting(inst: &Instance) -> Option<String> {
    desc::host_setting(&inst.model.desc).map(str::to_owned)
}

/// A description's maker or model as a found entry shows it: without a
/// control or hidden character (a description from the marketplace has none
/// already).
fn shown_text(s: &str) -> String {
    s.chars().filter(|c| !homesm_lists::share::hidden(*c)).collect()
}

/// The first step of the `add` conversation while it asks the network.
fn searching_step() -> Step {
    Step::waiting(
        "Looking on your network",
        Some(format!(
            "HomeSM asks your network for {} seconds for the devices its descriptions say how to find.",
            convert::num(limits::SEARCH_WAIT.as_secs_f64())
        )),
    )
}

/// What a search found, each entry under its description's maker, and
/// "Enter an address", which leads to every description.
fn found_step(found: &[find::Found]) -> Step {
    let mut choices: Vec<homesm_protocol::Choice> = found
        .iter()
        .map(|f| {
            // The address and the announced name between quotes, so that it
            // cannot pass for the words around it; whose description it is
            // the app says by its label, from `description`. One already
            // added shows as added by its id.
            let text = format!("{} · “{}”", f.ip, f.name);
            let group: String = shown_text(&f.model.desc.maker).chars().take(60).collect();
            homesm_protocol::Choice::new(f.id.clone(), shown_text(&f.model.label()))
                .text(text)
                .group(group)
                .description(f.model.desc.id.clone())
        })
        .collect();
    choices.push(
        homesm_protocol::Choice::new("address", "Enter an address")
            .text("For a device that was not found: every description, by maker and model".to_owned()),
    );
    let (title, text) = if found.is_empty() {
        (
            "Nothing found on your network",
            "No device that a description says how to find answered. Enter its address to choose from every \
             description.",
        )
    } else {
        (
            "Found on your network",
            "Choose the device to add: its address is put in the form, where you can change it. Or enter an \
             address to choose from every description.",
        )
    };
    Step::choice(title, Some(text.into()), choices)
}

/// Whether a description sends a sign-in over plain HTTP: to whatever
/// address the device is asked at.
fn sign_in_in_plain(inst: &Instance) -> bool {
    inst.model
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.http.as_ref())
        .is_some_and(|h| !h.https() && h.auth.is_some_and(|a| a != desc::Auth::None))
}

/// The first step of Reconnect for a device that does not answer and is
/// not held back: where it was asked, and what the person can do. `found`:
/// its settings at the address a search found under its announced `name`,
/// which the person confirms by choosing it. `secure`: its secure
/// connection failed, so it answered, but not as it should. A host its
/// description writes out has no other address: once more, or stop.
fn unanswered_step(inst: &Instance, found: Option<&Settings>, name: Option<&str>, secure: bool) -> Step {
    let device = device_name(inst);
    let at = address_of(inst).unwrap_or_default();
    let fixed = !inst.has_address();
    let plain = sign_in_in_plain(inst);
    let mut choices = Vec::new();
    if let (Some(settings), Some(name)) = (found, name) {
        let there = address_of(&moved(inst, settings.clone())).unwrap_or_default();
        let http = inst.model.desc.connection.as_ref().and_then(|c| c.http.as_ref());
        let text = match http {
            Some(h) if h.https() && inst.pin.is_some() => {
                format!(
                    "Found on your network under its name {name}, where it shows its remembered certificate."
                )
            }
            _ if plain => format!(
                "Found on your network under its name {name}. Choosing it sends the device's sign-in there over \
                 plain HTTP; HomeSM takes this address only when the device answers there."
            ),
            _ => format!(
                "Found on your network under its name {name}. HomeSM takes this address only when the device \
                 answers there."
            ),
        };
        choices.push(homesm_protocol::Choice::new("found", format!("Use {there}")).text(text));
    }
    let looked = match (found, name) {
        (None, Some(name)) => format!(
            " HomeSM looked on your network for {name}, the name it announced, and did not find it at another \
             address."
        ),
        _ => String::new(),
    };
    if !fixed {
        let text = if plain {
            "Its new address, as your router or the device shows it. HomeSM sends the device's sign-in there over \
             plain HTTP, and takes the address only when the device answers there."
        } else {
            "Its new address, as your router or the device shows it. HomeSM takes it only when the device answers \
             there."
        };
        choices.push(homesm_protocol::Choice::new("address", "Enter another address").text(text.to_owned()));
    }
    choices.extend([
        homesm_protocol::Choice::new("again", "Try again").text(format!("HomeSM asks it once more at {at}.")),
        homesm_protocol::Choice::new("stop", "Stop").text("Nothing changes.".to_owned()),
    ]);
    let (title, text) = if secure {
        (
            "The device's secure connection failed",
            format!(
                "{device} answered, but its secure connection failed. Nothing was sent to it. This can follow a \
                 firmware update, or something else may be answering at its address.{looked} If it got another \
                 address, enter the new one; it keeps its name, its rules and its history."
            ),
        )
    } else if fixed {
        (
            "The service does not answer",
            format!(
                "{device} does not answer: HomeSM asked it there. Its description names that address, so there \
                 is no other to enter; HomeSM asks it again by itself."
            ),
        )
    } else {
        (
            "The device does not answer",
            format!(
                "{device} does not answer: HomeSM asked it there.{looked} If it got another address, enter the \
                 new one; it keeps its name, its rules and its history."
            ),
        )
    };
    Step::choice(title, Some(text), choices)
}

/// The form of a device's new address: its host setting, with what it is
/// now.
fn new_address_step(inst: &Instance) -> Step {
    let Some(name) = host_setting(inst) else {
        return Step::error(
            "No address to change",
            Some("This device has no address of its own.".into()),
        );
    };
    let title = inst
        .model
        .desc
        .settings
        .get(&name)
        .map_or_else(|| "Address".to_owned(), |s| s.title.clone());
    let mut field = serde_json::json!({
        "type": "string",
        "title": title,
        "maxLength": convert::MAX_TEXT,
        "description": "A host name or an address, such as plug.local or 192.168.1.20.",
    });
    if let Some(now) = inst.setting(&name) {
        field["default"] = now.into();
    }
    let now = address_of(inst).unwrap_or_default();
    let text = if sign_in_in_plain(inst) {
        format!(
            "HomeSM sends the device's sign-in to this address over plain HTTP, and takes it only when the device \
             answers there; otherwise it keeps {now}."
        )
    } else {
        format!("HomeSM takes the new address only when the device answers there; otherwise it keeps {now}.")
    };
    Step::form(
        "Enter another address",
        Some(text),
        serde_json::json!({"type": "object", "required": [name.clone()], "properties": {name: field}}),
    )
}

/// Reconnect: at a new address the person entered, something shows another
/// certificate than the device had. It may be another device, so Stop
/// stands first. An address found under the device's announced name never
/// leads here: it is offered only where it shows the remembered one.
fn moved_certificate_step(inst: &Instance, there: &Instance) -> Step {
    let device = format!("the {}", inst.model.label());
    let new = address_of(there).unwrap_or_default();
    let old = address_of(inst).unwrap_or_default();
    Step::choice(
        "Another certificate at the new address",
        Some(format!(
            "At {new} something answers, but it shows another certificate than {device} had at {old}. It may be \
             another device. Accept it only if you reset or updated this one. Nothing was sent there with its \
             password or key, and nothing is sent before you accept."
        )),
        vec![
            homesm_protocol::Choice::new("stop", "Stop")
                .text(format!("Nothing changes; the device stays at {old}.")),
            homesm_protocol::Choice::new("accept", "Accept the new certificate").text(format!(
                "HomeSM remembers the certificate shown at {new}, asks it there with that one and takes the new \
                 address; its password or key goes there then. The device keeps its name, its rules and its \
                 history."
            )),
        ],
    )
}

/// A device's name inside a sentence: "the ..." for "The ...".
fn lowered(name: &str) -> String {
    match name.strip_prefix("The ") {
        Some(rest) => format!("the {rest}"),
        None => name.to_owned(),
    }
}

/// The first step of Reconnect for a device with a certificate problem,
/// which it names as it is.
fn reconnect_step(inst: &Instance, trouble: http::Trouble) -> Step {
    let name = device_name(inst);
    let keeps = "The device keeps its name, its rules and its history.";
    let (title, text, accept, does) = match trouble {
        http::Trouble::Other => (
            "The device shows another certificate",
            format!(
                "{name} shows another certificate than when it was added. This happens after a reset or a \
                 firmware update; if neither happened, something else may be answering at its address. Nothing \
                 was sent to it with its password or key, and nothing is sent before you accept."
            ),
            "Accept the new certificate",
            format!("HomeSM remembers the certificate it shows now and asks the device with it. {keeps}"),
        ),
        http::Trouble::None => (
            "The device is now reached over HTTPS",
            format!(
                "The description of {} now reaches it over HTTPS, and no certificate of it is remembered yet. \
                 Nothing is sent to it before you accept.",
                lowered(&name)
            ),
            "Accept the certificate it shows",
            format!("HomeSM remembers the certificate it shows now and asks the device with it. {keeps}"),
        ),
        http::Trouble::Plain => (
            "The device is no longer reached over HTTPS",
            format!(
                "The description of {} now reaches it over plain HTTP, so what is sent to it, its password or \
                 key too, could be read on your network. Nothing was sent to it since, and nothing is sent \
                 before you accept.",
                lowered(&name)
            ),
            "Use plain HTTP",
            format!(
                "HomeSM forgets the certificate it remembered and asks the device over plain HTTP. {keeps}"
            ),
        ),
    };
    Step::choice(
        title,
        Some(text),
        vec![
            homesm_protocol::Choice::new("accept", accept).text(does),
            homesm_protocol::Choice::new("stop", "Stop")
                .text("Nothing changes; the device stays offline.".to_owned()),
        ],
    )
}

/// A device's certificate problem, if it has one.
fn trouble_of(d: &DeviceHandle) -> Option<http::Trouble> {
    d.trouble
        .as_deref()
        .and_then(http::trouble)
        .or_else(|| d.problem.as_deref().and_then(http::trouble))
}

/// Where a device's description and what is remembered of it disagree,
/// before its task has found it: the description says `https://` and no
/// certificate is remembered, or it says `http://` and one is. The same
/// problems [`trouble_of`] names once the device was asked.
fn mismatch(inst: &Instance) -> Option<http::Trouble> {
    let https = inst
        .model
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.http.as_ref())
        .map(|h| h.https())?;
    match (https, inst.pin.is_some()) {
        (true, false) => Some(http::Trouble::None),
        (false, true) => Some(http::Trouble::Plain),
        _ => None,
    }
}

/// A command's argument against the catalogue and the model's limits.
fn check_arg(def: &ArgDef, v: &Data, limit: Option<&LimitUse>) -> Result<(), String> {
    let id = &def.id;
    match def.kind {
        ValueType::Boolean => v
            .as_bool()
            .map(drop)
            .ok_or_else(|| format!("{id} must be true or false")),
        ValueType::Integer | ValueType::Number => {
            let n = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("{id} must be a number"))?;
            if def.kind == ValueType::Integer && n.fract() != 0.0 {
                return Err(format!("{id} must be a whole number"));
            }
            let def_max = match &def.max {
                Some(ArgMax::Number(m)) => Some(*m),
                _ => None,
            };
            let lo = [def.min, limit.and_then(|l| l.min)]
                .into_iter()
                .flatten()
                .reduce(f64::max);
            let hi = [def_max, limit.and_then(|l| l.max)]
                .into_iter()
                .flatten()
                .reduce(f64::min);
            if lo.is_some_and(|lo| n < lo) || hi.is_some_and(|hi| n > hi) {
                let show =
                    |x: Option<f64>| x.map_or_else(|| "any".to_string(), |x| convert::num(x).to_string());
                return Err(format!("{id} must be from {} to {}", show(lo), show(hi)));
            }
            Ok(())
        }
        ValueType::Enum => {
            let s = v
                .as_str()
                .ok_or_else(|| format!("{id} must be one of its options"))?;
            let from_limit = limit.and_then(|l| l.options.as_ref());
            let options: &[String] = if def.options.is_empty() {
                from_limit.map_or(&[], |o| o.as_slice())
            } else {
                &def.options
            };
            if s.len() > 64 || (!options.is_empty() && !options.iter().any(|o| o == s)) {
                return Err(format!("{id} must be one of: {}", options.join(", ")));
            }
            Ok(())
        }
        // A text argument's `max` is its longest length in characters;
        // without one, it is a reading's longest.
        ValueType::Text => match (v.as_str(), &def.max) {
            (Some(s), Some(ArgMax::Number(m))) if s.chars().count() as f64 <= *m => Ok(()),
            (_, Some(ArgMax::Number(m))) => Err(format!(
                "{id} must be a text of at most {} characters",
                convert::num(*m)
            )),
            (Some(s), _) if s.len() <= convert::MAX_TEXT => Ok(()),
            _ => Err(format!("{id} must be a text of at most 256 bytes")),
        },
        ValueType::Duration => {
            let ms = v
                .as_str()
                .and_then(homesm_base::time::parse_duration)
                .ok_or_else(|| format!("{id} must be a duration such as PT2S"))?;
            if let Some(ArgMax::Duration(max)) = &def.max
                && homesm_base::time::parse_duration(max).is_some_and(|m| ms > m)
            {
                return Err(format!("{id} must be at most {max}"));
            }
            Ok(())
        }
        ValueType::Color => match v {
            Data::Color(c) if c.is_valid() => Ok(()),
            _ => Err(format!("{id} must be a colour")),
        },
        ValueType::Instant => match v.as_f64() {
            Some(n) if n >= 0.0 => Ok(()),
            _ => Err(format!("{id} must be a time")),
        },
        ValueType::TimeOfDay => match v.as_str().and_then(homesm_base::time::parse_time_of_day) {
            Some(_) => Ok(()),
            None => Err(format!("{id} must be a time of day such as 07:30")),
        },
    }
}

impl Module {
    /// Reads the descriptions and the devices, and starts them.
    fn start(&mut self) {
        self.lib = Library::load(Some(&self.data.join("descriptions")));
        let (store, problem) = Store::load(&self.data);
        self.store = store;
        self.store_problem = problem;
        if let Some(b) = self.store.broker.clone() {
            self.start_broker(b);
        }
        for c in self.store.devices.clone() {
            self.start_configured(c);
        }
        self.health();
    }

    fn start_configured(&mut self, c: Configured) {
        let model = if c.description == topic::DESCRIPTION {
            topic::model_for(&c.settings)
                .inspect_err(|e| tracing::warn!("{}: {e}", c.id))
                .ok()
        } else {
            self.lib.get(&c.description).cloned()
        };
        match model {
            Some(model) => self.spawn(Arc::new(Instance {
                id: c.id,
                model,
                settings: c.settings,
                pin: c.tls_sha256,
            })),
            None => {
                tracing::warn!("{}: the description {} is not loaded", c.id, c.description);
                self.missing.push(c);
            }
        }
    }

    async fn serve(
        mut self,
        mut requests: mpsc::Receiver<Request>,
        mut internal: mpsc::Receiver<Internal>,
        mut broker: mpsc::Receiver<(u64, BrokerState)>,
        mut problems: mpsc::Receiver<(String, Option<String>)>,
    ) {
        loop {
            tokio::select! {
                req = requests.recv() => match req {
                    None | Some(Request::Shutdown { .. }) => break,
                    Some(r) => self.request(r),
                },
                Some(i) = internal.recv() => match i {
                    Internal::Tried { flow, result, reply } => self.tried(flow, result, reply),
                    Internal::Tested(t) => self.tested(*t),
                    Internal::Found { seen } => drop(self.searched(seen)),
                    Internal::Shown { flow, device, found } => drop(self.shown(flow, device, found)),
                },
                Some((id, problem)) = problems.recv() => {
                    if let Some(d) = self.devices.get_mut(&id)
                        && d.trouble != problem
                    {
                        d.trouble = problem;
                        self.health();
                    }
                }
                Some((generation, state)) = broker.recv() => {
                    if generation == self.broker_gen && self.broker_state.as_ref() != Some(&state) {
                        self.broker_state = Some(state);
                        self.health();
                    }
                }
            }
        }
        // Everything is saved at each change; stop the tasks.
        for d in self.devices.values_mut() {
            if let Some(t) = d.task.take() {
                t.abort();
            }
        }
        if let Some((t, _)) = self.searches.running.take() {
            t.abort();
        }
        if let Some((_, t)) = self.broker.take() {
            t.abort();
        }
        drop(requests);
    }

    fn request(&mut self, r: Request) {
        match r {
            Request::Command { params, reply } => {
                let r = self.command(params);
                let _ = reply.send(r);
            }
            Request::OperationStart { reply, .. } => {
                let e = RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the described-devices module has no long operations",
                );
                let _ = reply.send(Err(e));
            }
            Request::OperationCancel { reply, .. } => drop(reply.send(Ok(()))),
            Request::SetupStart { params, reply } => {
                let r = self.setup_start(&params.flow, params.device_id());
                let _ = reply.send(r);
                self.prune_searches();
            }
            Request::SetupStep { params, reply } => {
                self.setup_step(params, reply);
                self.prune_searches();
            }
            Request::RemoveDevice { device, reply } => {
                let r = self.remove(&device);
                let _ = reply.send(r);
            }
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.data, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("the backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { .. } => {}
            other => other.refuse(),
        }
    }

    // ------------------------------------------------------------ devices

    fn broker_handle(&self) -> Option<BrokerHandle> {
        self.broker.as_ref().map(|(h, _)| h.clone())
    }

    /// Starts a device's task and reports the device.
    fn spawn(&mut self, inst: Arc<Instance>) {
        self.spawn_from(inst, None);
    }

    /// Starts a device's task from what it answered when it was added or
    /// reconnected (an HTTP device): it is not asked again before its floor.
    fn spawn_from(&mut self, inst: Arc<Instance>, asked: Option<http::Asked>) {
        self.notifier.device(inst.inventory(Availability::Unknown));
        // A host written out keeps the pace of its address, whichever device
        // asks it; another device keeps its own across a new start of its
        // task, and a new one starts from its address's.
        let pace = match self.devices.get(&inst.id) {
            Some(d) if !inst.fixed_host() => d.pace.clone(),
            _ => self.address_pace(&inst),
        };
        let reached = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = mpsc::channel(limits::DEVICE_QUEUE);
        let driver = match inst.model.desc.protocol {
            _ if inst.model.desc.id == topic::DESCRIPTION => {
                topic::TopicDriver::new(&inst, self.broker_handle(), tx.clone()).map(Driver::Topic)
            }
            Protocol::Http => http::HttpDriver::starting(&inst, pace.clone(), asked).map(Driver::Http),
            Protocol::Modbus => modbus::ModbusDriver::new(&inst).map(Driver::Modbus),
            Protocol::Mqtt => {
                mqtt::MqttDriver::new(&inst, self.broker_handle(), tx.clone()).map(Driver::Mqtt)
            }
            p => Err(format!("{} devices are not run by this module", p.as_str())),
        };
        let handle = match driver {
            Ok(driver) => {
                let ctx = device::Ctx::new(inst.clone(), self.notifier.clone())
                    .telling(self.problems_tx.clone())
                    .watching(reached.clone());
                let task = tokio::spawn(device::run(ctx, driver, rx));
                DeviceHandle {
                    inst: inst.clone(),
                    tx: Some(tx),
                    task: Some(task),
                    problem: None,
                    trouble: None,
                    pace,
                    reached,
                }
            }
            Err(e) => {
                tracing::warn!("{} cannot run: {e}", inst.id);
                self.notifier.availability(&inst.id, Availability::Offline);
                // Held back until a person confirms in Reconnect: its
                // description now reaches it otherwise than when it was
                // added.
                if http::is_certificate_problem(&e) {
                    self.notifier
                        .reconnect(&inst.id, Some(homesm_protocol::Reconnect::Needed));
                }
                DeviceHandle {
                    inst: inst.clone(),
                    tx: None,
                    task: None,
                    problem: Some(e),
                    trouble: None,
                    pace,
                    reached,
                }
            }
        };
        if let Some(old) = self.devices.insert(inst.id.clone(), handle)
            && let Some(t) = old.task
        {
            t.abort();
        }
    }

    /// The pace of an address ([`limits::PACES`]).
    fn address_pace(&mut self, inst: &Instance) -> http::Paced {
        let Some(key) = address_of(inst) else {
            return http::pace();
        };
        if let Some(p) = self.paces.get(&key) {
            return p.clone();
        }
        if self.paces.len() >= limits::PACES {
            let now = Instant::now();
            self.paces
                .retain(|_, p| p.lock().is_ok_and(|p| p.floor > now || p.asked_later > now));
            if self.paces.len() >= limits::PACES
                && let Some(k) = self.paces.keys().next().cloned()
            {
                self.paces.remove(&k);
            }
        }
        let p = http::pace();
        self.paces.insert(key, p.clone());
        p
    }

    /// Why a device cannot be added, if it cannot.
    fn cannot_add(&self, model: &Model, settings: &Settings) -> Option<String> {
        if self.store.devices.len() >= limits::DEVICES {
            return Some(format!("This module holds at most {} devices.", limits::DEVICES));
        }
        let me = setup::identity(model, settings);
        let same = self
            .store
            .devices
            .iter()
            .any(|d| d.description == model.desc.id && setup::identity(model, &d.settings) == me);
        same.then(|| "This device is already added.".to_string())
    }

    fn add_device(
        &mut self,
        model: Arc<Model>,
        settings: Settings,
        pin: Option<String>,
        asked: Option<http::Asked>,
        announced: Option<String>,
    ) -> Result<String, String> {
        if let Some(why) = self.cannot_add(&model, &settings) {
            return Err(why);
        }
        let id = loop {
            let id = homesm_base::ids::new("dev_");
            if !self.store.devices.iter().any(|d| d.id == id) {
                break id;
            }
        };
        self.store.devices.push(Configured {
            id: id.clone(),
            description: model.desc.id.clone(),
            settings: settings.clone(),
            tls_sha256: pin.clone(),
            mdns_name: announced,
        });
        if let Err(e) = self.store.save(&self.data) {
            self.store.devices.pop();
            return Err(format!("The device could not be saved: {e}."));
        }
        tracing::info!("added {id}, a {}", model.label());
        self.spawn_from(
            Arc::new(Instance {
                id: id.clone(),
                model,
                settings,
                pin,
            }),
            asked,
        );
        self.health();
        Ok(id)
    }

    fn topics_added(&self) -> usize {
        self.store
            .devices
            .iter()
            .filter(|d| d.description == topic::DESCRIPTION)
            .count()
    }

    /// Why no more topics can be added, if none can.
    fn topics_full(&self) -> Option<String> {
        if self.store.devices.len() >= limits::DEVICES {
            return Some(format!("This module holds at most {} devices.", limits::DEVICES));
        }
        (self.topics_added() >= limits::TOPICS)
            .then(|| format!("At most {} MQTT topics can be added.", limits::TOPICS))
    }

    fn add_topic(&mut self, settings: Settings) -> Result<String, String> {
        if let Some(why) = self.topics_full() {
            return Err(why);
        }
        let listen = topic::Topics::of(&settings).listen;
        let twice =
            self.store.devices.iter().any(|d| {
                d.description == topic::DESCRIPTION && topic::Topics::of(&d.settings).listen == listen
            });
        if twice {
            return Err(format!("{listen} is already added."));
        }
        let model = topic::model_for(&settings)?;
        let id = loop {
            let id = homesm_base::ids::new("dev_");
            if !self.store.devices.iter().any(|d| d.id == id) {
                break id;
            }
        };
        self.store.devices.push(Configured {
            id: id.clone(),
            description: topic::DESCRIPTION.to_owned(),
            settings: settings.clone(),
            tls_sha256: None,
            mdns_name: None,
        });
        if let Err(e) = self.store.save(&self.data) {
            self.store.devices.pop();
            return Err(format!("The topic could not be saved: {e}."));
        }
        tracing::info!("added {id}, the MQTT topic {listen}");
        self.spawn(Arc::new(Instance {
            id: id.clone(),
            model,
            settings,
            pin: None,
        }));
        self.health();
        Ok(id)
    }

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let known = self.devices.contains_key(device) || self.missing.iter().any(|c| c.id == device);
        if !known {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")));
        }
        if let Some(h) = self.devices.remove(device)
            && let Some(t) = h.task
        {
            t.abort();
        }
        if let Some((b, _)) = &self.broker {
            b.unregister(device);
        }
        self.missing.retain(|c| c.id != device);
        self.store.devices.retain(|d| d.id != device);
        if let Err(e) = self.store.save(&self.data) {
            tracing::warn!("devices.json could not be saved: {e}");
        }
        self.notifier.removed(device);
        self.health();
        Ok(())
    }

    fn start_broker(&mut self, cfg: Broker) {
        self.broker_gen += 1;
        if let Some((_, t)) = self.broker.take() {
            t.abort();
        }
        self.broker = Some(mqtt::start(
            cfg,
            self.mqtt_socket.clone(),
            self.broker_gen,
            self.broker_tx.clone(),
        ));
        self.broker_state = None;
    }

    /// Saves a new broker and moves every MQTT device to it.
    fn set_broker(&mut self, cfg: Broker) -> Result<(), String> {
        let before = self.store.broker.replace(cfg.clone());
        if let Err(e) = self.store.save(&self.data) {
            self.store.broker = before;
            return Err(format!("The broker could not be saved: {e}."));
        }
        self.start_broker(cfg);
        let mqtt: Vec<Arc<Instance>> = self
            .devices
            .values()
            .filter(|d| d.inst.model.desc.protocol == Protocol::Mqtt)
            .map(|d| d.inst.clone())
            .collect();
        for inst in mqtt {
            self.spawn(inst);
        }
        self.health();
        Ok(())
    }

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let r = self.check_command(&p).and_then(|tx| {
            tx.try_send(DeviceMsg::Command(Box::new(p.clone()), Instant::now()))
                .map_err(|_| RpcError::new(code::BUSY, "the device has 16 commands waiting"))
        });
        if let Err(e) = &r {
            // The kit counts a command as in progress until an outcome
            // arrives, a refused one too: end it.
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(e.message.clone()));
        }
        r
    }

    /// A command is checked at once: the device, the command, its arguments.
    fn check_command(&self, p: &CommandParams) -> Result<mpsc::Sender<DeviceMsg>, RpcError> {
        let dev = self
            .devices
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let model = &dev.inst.model;
        let b = model.command(&p.part, &p.capability, &p.command).ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!(
                    "{} has no command {}.{} on part {}",
                    model.label(),
                    p.capability,
                    p.command,
                    p.part
                ),
            )
        })?;
        for (k, v) in &p.args {
            let def = b.def.args.iter().find(|a| a.id == *k).ok_or_else(|| {
                RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("{} has no argument {k}", p.command),
                )
            })?;
            check_arg(def, v, model.limits(&p.part, &p.capability, k))
                .map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?;
        }
        if let Some(a) = b
            .def
            .args
            .iter()
            .find(|a| a.required && !p.args.contains_key(&a.id))
        {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!("{} is needed", a.id),
            ));
        }
        match &dev.tx {
            Some(tx) => Ok(tx.clone()),
            None => Err(RpcError::new(
                code::NOT_READY,
                dev.problem
                    .clone()
                    .unwrap_or_else(|| "the device cannot run".into()),
            )),
        }
    }

    fn health(&self) {
        let problems = self.problems();
        self.report_health(problems);
    }

    /// What the health says is wrong: descriptions that were not read,
    /// devices that cannot run, service types not looked for.
    fn problems(&self) -> Vec<String> {
        // The files not loaded first, as one problem of several lines.
        let mut problems: Vec<String> = self.lib.not_loaded().into_iter().collect();
        problems.extend(self.lib.problems.iter().cloned());
        problems.extend(self.store_problem.iter().cloned());
        for c in &self.missing {
            problems.push(format!(
                "{}: the description {} is not loaded",
                c.id, c.description
            ));
        }
        for d in self.devices.values() {
            if let Some(p) = d.problem.as_ref().or(d.trouble.as_ref()) {
                problems.push(format!("{}: {p}", device_name(&d.inst)));
            }
        }
        let (_, rest) = find::wanted(self.lib.models.iter().flat_map(|m| m.finds.iter()));
        if !rest.is_empty() {
            problems.push(format!(
                "a search of the network asks for at most {} service types, so these are not looked for: {}",
                limits::SEARCH_SERVICES,
                rest.join(", ")
            ));
        }
        problems
    }

    fn report_health(&self, problems: Vec<String>) {
        let mut networks = Vec::new();
        if self.broker.is_some() {
            let (state, detail) = match &self.broker_state {
                None => (NetworkState::Starting, None),
                Some(Ok(())) => (NetworkState::Running, None),
                Some(Err(e)) => (NetworkState::Failed, Some(e.clone())),
            };
            networks.push(Network::new("mqtt", state).detail(detail));
        }
        let degraded = !problems.is_empty() || matches!(self.broker_state, Some(Err(_)));
        let detail = health_detail(&problems);
        self.notifier.health(
            Health::new(if degraded {
                HealthState::Degraded
            } else {
                HealthState::Ok
            })
            .detail((!detail.is_empty()).then_some(detail))
            .networks(networks),
        );
    }

    // ------------------------------------------------------------ set-up

    /// A description chosen from the list, or a maker picked in "Add a
    /// device": its form, or why not; `back` is where an error goes back to.
    fn chosen(&self, back: Stage, choice: Option<&str>) -> (Option<Stage>, Step) {
        match choice.and_then(|c| self.lib.get(c)).cloned() {
            None => fail(back, "Choose a device", "That device is not in the list.".into()),
            Some(m) if m.desc.protocol == Protocol::Mqtt && self.store.broker.is_none() => fail(
                back,
                "Set the MQTT broker first",
                "MQTT devices are reached through a broker. Set it with \"Set the MQTT broker\", then add the \
                 device."
                    .into(),
            ),
            Some(model) => {
                let step = setup::form_step(&model, &Settings::new());
                (
                    Some(Stage::Form {
                        model,
                        entered: Settings::new(),
                        found: None,
                    }),
                    step,
                )
            }
        }
    }

    /// Asks the network for what the entries of `models` find, for the open
    /// conversation `flow`: at once when no search is under way, otherwise
    /// with the next one, which every conversation that waits for it shares.
    /// What was kept follows as [`Internal::Found`].
    fn search(&mut self, flow: &str, models: Vec<Arc<Model>>) {
        let waiting = &mut self.searches.waiting;
        waiting.retain(|(f, _)| f != flow);
        if waiting.len() >= limits::FLOWS {
            waiting.remove(0);
        }
        waiting.push((flow.to_owned(), models));
        self.next_search();
    }

    /// Starts the next search, for every open conversation that waits, when
    /// none is under way.
    fn next_search(&mut self) {
        if self.searches.running.is_some() {
            return;
        }
        let flows = &self.flows;
        let batch: Vec<Wanting> = std::mem::take(&mut self.searches.waiting)
            .into_iter()
            .filter(|(f, _)| flows.is_open(f))
            .collect();
        if batch.is_empty() {
            return;
        }
        let mut models: Vec<Arc<Model>> = Vec::new();
        for m in batch.iter().flat_map(|(_, ms)| ms) {
            if !models.iter().any(|k| Arc::ptr_eq(k, m)) {
                models.push(m.clone());
            }
        }
        let tx = self.internal.clone();
        let finder = self.finder;
        let task = tokio::spawn(async move {
            let seen = find::listen(finder, models).await;
            let _ = tx.send(Internal::Found { seen }).await;
        });
        self.searches.running = Some((task, batch));
    }

    /// Stops the search under way when every conversation it answers ended
    /// (stopped, finished, or closed for a newer one) and none waits for the
    /// next, and forgets the conversations that wait and ended.
    fn prune_searches(&mut self) {
        let flows = &self.flows;
        self.searches.waiting.retain(|(f, _)| flows.is_open(f));
        let ended = self
            .searches
            .running
            .as_ref()
            .is_some_and(|(_, batch)| !batch.iter().any(|(f, _)| flows.is_open(f)));
        // A search nobody waits for stops; one that ends meanwhile is let
        // finish, so that a burst of conversations shares the next question.
        if ended
            && self.searches.waiting.is_empty()
            && let Some((task, _)) = self.searches.running.take()
        {
            task.abort();
        }
        self.next_search();
    }

    /// The search under way ended: each of its conversations takes what its
    /// own descriptions matched, and the next search starts. Answers the
    /// steps sent, for the tests.
    fn searched(&mut self, seen: Vec<find::Seen>) -> Vec<SetupStep> {
        let batch = self
            .searches
            .running
            .take()
            .map(|(_, batch)| batch)
            .unwrap_or_default();
        let mut steps = Vec::new();
        for (flow, models) in batch {
            let mine: Vec<find::Seen> = seen
                .iter()
                .filter_map(|s| {
                    let ms: Vec<Arc<Model>> = s
                        .models
                        .iter()
                        .filter(|m| models.iter().any(|k| Arc::ptr_eq(k, m)))
                        .cloned()
                        .collect();
                    (!ms.is_empty()).then(|| find::Seen {
                        heard: s.heard.clone(),
                        models: ms,
                    })
                })
                .collect();
            steps.extend(self.found(flow, &mine));
        }
        self.next_search();
        steps
    }

    /// Reconnect's step for a device that does not answer, with what the
    /// module knows of it: the address found under its name, the name, and
    /// whether its secure connection failed.
    fn unanswered(&self, device: &str, found: Option<&Settings>) -> Step {
        match self.devices.get(device) {
            Some(d) => {
                let secure = d
                    .trouble
                    .as_deref()
                    .or(d.problem.as_deref())
                    .is_some_and(|p| p.contains(http::SECURE_FAILED));
                unanswered_step(&d.inst, found, self.announced(device).as_deref(), secure)
            }
            None => Step::error("The device is gone", Some("It was removed meanwhile.".into())),
        }
    }

    /// The name a device announced when it was added from what a search
    /// found.
    fn announced(&self, device: &str) -> Option<String> {
        self.store
            .devices
            .iter()
            .find(|d| d.id == device)
            .and_then(|d| d.mdns_name.clone())
    }

    /// The device added with this description at the address and port of
    /// `found` (the settings a found entry fills), if one is.
    fn added_at(&self, model: &Model, found: &Settings) -> Option<String> {
        self.store
            .devices
            .iter()
            .find(|d| {
                d.description == model.desc.id
                    && found.iter().all(|(k, v)| {
                        let have = d.settings.get(k);
                        have == Some(v)
                            || have.and_then(serde_json::Value::as_str) == v.as_str().map(str::trim)
                    })
            })
            .map(|d| d.id.clone())
    }

    /// Whether another device of this module with the same description is
    /// at the address of `settings`.
    fn at_another(&self, inst: &Instance, settings: &Settings) -> bool {
        let me = setup::identity(&inst.model, settings);
        self.store.devices.iter().any(|d| {
            d.id != inst.id
                && d.description == inst.model.desc.id
                && setup::identity(&inst.model, &d.settings) == me
        })
    }

    /// A conversation's search ended: its next step, sent as
    /// `setup.updated` and answered for the tests. Nothing when the
    /// conversation ended or moved on meanwhile.
    fn found(&mut self, flow: String, seen: &[find::Seen]) -> Option<SetupStep> {
        let stage = self
            .flows
            .get_mut(&flow)
            .map(|f| std::mem::replace(&mut f.stage, Stage::Trying))?;
        let (next, step) = match stage {
            Stage::Searching => {
                let found = find::entries(seen, |m, s| self.added_at(m, s));
                let step = found_step(&found);
                (Some(Stage::Found(found)), step)
            }
            Stage::Looking { device } => match self.devices.get(&device) {
                None => (
                    None,
                    Step::error("The device is gone", Some("It was removed meanwhile.".into())),
                ),
                Some(d) => {
                    let inst = d.inst.clone();
                    // Its description and what is remembered of it
                    // disagree: the person confirms that first, at its
                    // address, and no found address is offered.
                    if let Some(trouble) = mismatch(&inst) {
                        let step = reconnect_step(&inst, trouble);
                        (
                            Some(Stage::Reconnect {
                                device,
                                settings: None,
                            }),
                            step,
                        )
                    } else {
                        let found = self.named_elsewhere(&device, &inst, seen);
                        match inst.pin.clone() {
                            // A remembered certificate: offered only where a
                            // handshake shows it; the step follows the handshakes.
                            Some(pin) if !found.is_empty() => {
                                self.handshakes(flow.clone(), device.clone(), &inst, pin, found);
                                if let Some(f) = self.flows.get_mut(&flow) {
                                    f.stage = Stage::Looking { device };
                                }
                                return None;
                            }
                            _ => {
                                let found = found.into_iter().next();
                                let step = self.unanswered(&device, found.as_ref());
                                (Some(Stage::Unanswered { device, found }), step)
                            }
                        }
                    }
                }
            },
            Stage::Describe(d) if matches!(d.as_ref(), describe::Stage::Searching(..)) => {
                self.describe_found(*d, seen)
            }
            other => {
                if let Some(f) = self.flows.get_mut(&flow) {
                    f.stage = other;
                }
                return None;
            }
        };
        let step = SetupStep::new(flow.clone(), step);
        match next {
            Some(stage) => {
                if let Some(f) = self.flows.get_mut(&flow) {
                    f.stage = stage;
                }
            }
            None => self.flows.close(&flow),
        }
        self.notifier.setup_updated(step.clone());
        Some(step)
    }

    /// The settings of a device at each address a search found under its
    /// announced name, with its own description, in the order found: at
    /// another address than it has, where no other device of this module
    /// with that description is, each address once.
    fn named_elsewhere(&self, device: &str, inst: &Instance, seen: &[find::Seen]) -> Vec<Settings> {
        let Some(name) = self.announced(device) else {
            return Vec::new();
        };
        let now = address_of(inst);
        let mut out: Vec<(Option<String>, Settings)> = Vec::new();
        for h in seen
            .iter()
            .filter(|s| s.models.iter().any(|m| Arc::ptr_eq(m, &inst.model)))
            .map(|s| &s.heard)
            .filter(|h| h.name.eq_ignore_ascii_case(&name))
        {
            let mut s = inst.settings.clone();
            s.extend(find::settings_for(&inst.model.desc, h.ip, h.port));
            let there = address_of(&moved(inst, s.clone()));
            if there != now && !self.at_another(inst, &s) && !out.iter().any(|(a, _)| *a == there) {
                out.push((there, s));
            }
        }
        out.into_iter().map(|(_, s)| s).collect()
    }

    /// Completes a handshake at each address found under a device's
    /// announced name, at most [`limits::RECONNECT_HANDSHAKES`], all
    /// together and within [`limits::CONNECT`], in tasks of their own, and
    /// tells as [`Internal::Shown`] the first, in the order found, that
    /// shows the device's remembered certificate. A handshake alone: no
    /// request and no secret goes to any of them.
    fn handshakes(&self, flow: String, device: String, inst: &Instance, pin: String, found: Vec<Settings>) {
        let tx = self.internal.clone();
        let mut set = tokio::task::JoinSet::new();
        for (i, settings) in found.into_iter().take(limits::RECONNECT_HANDSHAKES).enumerate() {
            let there = moved(inst, settings.clone());
            set.spawn(async move {
                let shown = http::learn_certificate(&there).await.ok().flatten();
                (i, settings, shown)
            });
        }
        tokio::spawn(async move {
            let mut shown = Vec::new();
            let _ = tokio::time::timeout(limits::CONNECT, async {
                while let Some(done) = set.join_next().await {
                    if let Ok(done) = done {
                        shown.push(done);
                    }
                }
            })
            .await;
            set.abort_all();
            shown.sort_by_key(|(i, ..)| *i);
            let found = shown
                .into_iter()
                .find(|(_, _, c)| c.as_deref() == Some(pin.as_str()))
                .map(|(_, s, _)| s);
            let _ = tx.send(Internal::Shown { flow, device, found }).await;
        });
    }

    /// Reconnect's handshakes ended: the step of a device that does not
    /// answer, with the address where it shows its remembered certificate,
    /// if one does, sent as `setup.updated` and answered for the tests.
    /// Nothing when the conversation ended or moved on meanwhile.
    fn shown(&mut self, flow: String, device: String, found: Option<Settings>) -> Option<SetupStep> {
        let waits = self
            .flows
            .get_mut(&flow)
            .is_some_and(|f| matches!(&f.stage, Stage::Looking { device: d } if *d == device));
        if !waits {
            return None;
        }
        let step = SetupStep::new(flow.clone(), self.unanswered(&device, found.as_ref()));
        if let Some(f) = self.flows.get_mut(&flow) {
            f.stage = Stage::Unanswered { device, found };
        }
        self.notifier.setup_updated(step.clone());
        Some(step)
    }

    fn setup_start(&mut self, flow: &str, device: Option<&str>) -> Result<SetupStep, RpcError> {
        match flow {
            "reconnect" => {
                let Some(device) = device else {
                    let id = self.flows.open(Stage::Choose);
                    self.flows.close(&id);
                    let text = "Reconnecting is started from the device that does not answer.".into();
                    return Ok(SetupStep::new(id, Step::error("Which device?", Some(text))));
                };
                let d = self
                    .devices
                    .get(device)
                    .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))?;
                // A device held back for a certificate problem: what
                // changed, and the person decides.
                if let Some(trouble) = trouble_of(d).or_else(|| mismatch(&d.inst)) {
                    let step = reconnect_step(&d.inst, trouble);
                    let id = self.flows.open(Stage::Reconnect {
                        device: device.to_owned(),
                        settings: None,
                    });
                    return Ok(SetupStep::new(id, step));
                }
                // One that has an address and does not answer: another
                // address (for one the person entered), or once more.
                if !d.inst.has_address() && !d.inst.fixed_host() {
                    return Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "this device has no address of its own to look for: an MQTT device or topic",
                    ));
                }
                if d.reached.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(RpcError::new(code::UNSUPPORTED_COMMAND, "the device answers"));
                }
                // One added from what a search found: looked for first under
                // the name it announced, with its description.
                let announced = self.announced(device);
                if let Some(name) = announced.filter(|_| !d.inst.model.finds.is_empty()) {
                    let model = d.inst.model.clone();
                    let id = self.flows.open(Stage::Looking {
                        device: device.to_owned(),
                    });
                    self.search(&id, vec![model]);
                    let step = Step::waiting(
                        "Looking for the device",
                        Some(format!(
                            "HomeSM asks your network for {name}, the name the device announced when it was added, \
                             for {} seconds.",
                            convert::num(limits::SEARCH_WAIT.as_secs_f64())
                        )),
                    );
                    return Ok(SetupStep::new(id, step));
                }
                let step = self.unanswered(device, None);
                let id = self.flows.open(Stage::Unanswered {
                    device: device.to_owned(),
                    found: None,
                });
                Ok(SetupStep::new(id, step))
            }
            "add" => {
                // Files put in the folder since the start are offered too.
                self.reload_library();
                if self.lib.models.is_empty() {
                    let id = self.flows.open(Stage::Choose);
                    self.flows.close(&id);
                    let text = "No device descriptions are loaded; the module's health says why.".into();
                    return Ok(SetupStep::new(id, Step::error("No devices to add", Some(text))));
                }
                // A description that says how its device is found: the
                // network is asked first, while this conversation is open.
                if self.lib.models.iter().all(|m| m.finds.is_empty()) {
                    let id = self.flows.open(Stage::Choose);
                    return Ok(SetupStep::new(id, setup::choose_step(&self.lib)));
                }
                let id = self.flows.open(Stage::Searching);
                self.search(&id, self.lib.models.clone());
                Ok(SetupStep::new(id, searching_step()))
            }
            "broker" => {
                let stage = if self.mqtt_socket.is_some() {
                    Stage::BrokerChoice
                } else {
                    Stage::BrokerForm
                };
                let step = self.step_for(&stage);
                let id = self.flows.open(stage);
                Ok(SetupStep::new(id, step))
            }
            "topic" => {
                let refused = match (&self.store.broker, self.topics_full()) {
                    (None, _) => Some(Step::error(
                        "Set the MQTT broker first",
                        Some(
                            "Topics are listened to on the MQTT broker. Set it with \"Set the MQTT broker\", \
                             then add the topic."
                                .into(),
                        ),
                    )),
                    (Some(_), Some(why)) => Some(Step::error("No more topics", Some(why))),
                    (Some(_), None) => None,
                };
                if let Some(step) = refused {
                    let id = self.flows.open(Stage::Choose);
                    self.flows.close(&id);
                    return Ok(SetupStep::new(id, step));
                }
                let entered = Settings::new();
                let step = topic::form_step(&entered);
                let id = self.flows.open(Stage::TopicForm { entered });
                Ok(SetupStep::new(id, step))
            }
            "describe" => Ok(self.describe_start()),
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("there is no set-up conversation {other}"),
            )),
        }
    }

    fn step_for(&self, stage: &Stage) -> Step {
        match stage {
            Stage::Choose => setup::choose_step(&self.lib),
            Stage::Searching => searching_step(),
            Stage::Found(found) => found_step(found),
            Stage::Form { model, entered, .. } => setup::form_step(model, entered),
            Stage::Unheard { model, .. } => unheard_step(model),
            Stage::BrokerChoice => setup::broker_choice_step(self.store.broker.as_ref()),
            Stage::BrokerForm => setup::broker_step(self.store.broker.as_ref()),
            Stage::TopicForm { entered } => topic::form_step(entered),
            Stage::Describe(d) => self.describe_step_for(d),
            Stage::Reconnect { device, settings } => match self.devices.get(device) {
                Some(d) => match settings {
                    // At a new address a person entered, another certificate.
                    Some(s) => moved_certificate_step(&d.inst, &moved(&d.inst, s.clone())),
                    None => reconnect_step(
                        &d.inst,
                        trouble_of(d)
                            .or_else(|| mismatch(&d.inst))
                            .unwrap_or(http::Trouble::Other),
                    ),
                },
                None => Step::error("The device is gone", Some("It was removed meanwhile.".into())),
            },
            Stage::Looking { .. } => Step::waiting(
                "Looking for the device",
                Some("HomeSM is still asking your network.".into()),
            ),
            Stage::Unanswered { device, found } => self.unanswered(device, found.as_ref()),
            Stage::NewAddress { device } => match self.devices.get(device) {
                Some(d) => new_address_step(&d.inst),
                None => Step::error("The device is gone", Some("It was removed meanwhile.".into())),
            },
            Stage::Trying | Stage::Failed(_) => {
                Step::progress("Trying", Some("The module is still trying.".into()), 50.0)
            }
        }
    }

    fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let SetupStepParams { flow_id, input, .. } = p;
        let taken = self
            .flows
            .get_mut(&flow_id)
            .map(|f| std::mem::replace(&mut f.stage, Stage::Trying));
        let Some(stage) = taken else {
            let e = RpcError::new(
                code::INVALID_PARAMS,
                "this set-up conversation has ended or is unknown; start it again",
            );
            let _ = reply.send(Err(e));
            return;
        };
        let (next, step) = match stage {
            Stage::Describe(d) => {
                self.describe_answer(flow_id, *d, input, reply);
                return;
            }
            Stage::Trying => {
                let _ = reply.send(Err(RpcError::new(code::BUSY, "the module is still trying")));
                return;
            }
            Stage::Failed(back) => {
                let step = self.step_for(&back);
                (Some(*back), step)
            }
            Stage::Choose => self.chosen(Stage::Choose, setup::choice(&input)),
            // Still asking the network: the same step.
            Stage::Searching => (Some(Stage::Searching), searching_step()),
            Stage::Found(found) => match setup::choice(&input) {
                Some("address") => (Some(Stage::Choose), setup::choose_step(&self.lib)),
                // An entry by its id; a description picked in "Add a device"
                // takes the entry the search found for it, when it found one
                // that is not added yet.
                Some(c) => match found
                    .iter()
                    .find(|f| f.id == c)
                    .or_else(|| found.iter().find(|f| f.added.is_none() && f.model.desc.id == c))
                    .cloned()
                {
                    Some(f) if f.added.is_some() => fail(
                        Stage::Found(found),
                        "This device is already added",
                        format!(
                            "The {} at {} is added already, with this description: it is listed with your devices.",
                            f.model.label(),
                            f.ip
                        ),
                    ),
                    // The found address stands in the form's field, where
                    // the person sees it and may change it; nothing is sent
                    // before Add.
                    Some(f) => {
                        let entered = find::settings_for(&f.model.desc, f.ip, f.port);
                        let found = desc::host_setting(&f.model.desc)
                            .and_then(|h| entered.get(h))
                            .and_then(|v| {
                                v.as_str().map(|host| setup::FoundName {
                                    name: f.name.clone(),
                                    host: host.to_owned(),
                                })
                            });
                        let step = setup::form_step(&f.model, &entered);
                        (
                            Some(Stage::Form {
                                model: f.model,
                                entered,
                                found,
                            }),
                            step,
                        )
                    }
                    // A maker picked in "Add a device" that the search did
                    // not find: its form, as from the list.
                    None => self.chosen(Stage::Found(found), Some(c)),
                },
                None => {
                    let step = found_step(&found);
                    (Some(Stage::Found(found)), step)
                }
            },
            Stage::Form {
                model,
                entered,
                found,
            } => match setup::settings_from(&model, &input) {
                Err(problems) => fail(
                    Stage::Form {
                        model,
                        entered,
                        found,
                    },
                    "Check what was entered",
                    format!("{}.", problems.join(". ")),
                ),
                Ok(settings) => match self.cannot_add(&model, &settings) {
                    Some(why) => fail(
                        Stage::Form {
                            model,
                            entered: settings,
                            found,
                        },
                        "The device cannot be added",
                        why,
                    ),
                    None => {
                        // The announced name is kept only for the address it
                        // was found at.
                        let announced = found
                            .filter(|f| {
                                desc::host_setting(&model.desc)
                                    .and_then(|h| settings.get(h))
                                    .and_then(serde_json::Value::as_str)
                                    == Some(f.host.as_str())
                            })
                            .map(|f| f.name);
                        self.try_device(flow_id, model, settings, announced, reply);
                        return;
                    }
                },
            },
            Stage::Reconnect { device, settings } => {
                match setup::choice(&input) {
                    Some("accept") => match self.devices.get(&device) {
                        Some(d) => {
                            let inst = match settings {
                                Some(s) => Arc::new(moved(&d.inst, s)),
                                None => d.inst.clone(),
                            };
                            // The step says at once that the module is at it;
                            // the outcome follows within its own budget.
                            let step = Step::waiting(
                                "Accepting the new certificate",
                                Some(
                                    "HomeSM learns the certificate the device shows and asks it with that one."
                                        .into(),
                                ),
                            );
                            if let Some(f) = self.flows.get_mut(&flow_id) {
                                f.stage = Stage::Trying;
                            }
                            let _ = reply.send(Ok(SetupStep::new(flow_id.clone(), step)));
                            self.accept(flow_id, device, inst);
                            return;
                        }
                        None => (
                            None,
                            Step::error("The device is gone", Some("It was removed meanwhile.".into())),
                        ),
                    },
                    Some("stop") => (
                        None,
                        Step::done(
                            "Stopped",
                            Some("Nothing changed: the device stays offline until you accept.".into()),
                        ),
                    ),
                    _ => {
                        let stage = Stage::Reconnect { device, settings };
                        let step = self.step_for(&stage);
                        (Some(stage), step)
                    }
                }
            }
            Stage::Looking { device } => (
                Some(Stage::Looking { device }),
                self.step_for(&Stage::Looking {
                    device: String::new(),
                }),
            ),
            Stage::Unanswered { device, found } => match (setup::choice(&input), self.devices.get(&device)) {
                (_, None) => (
                    None,
                    Step::error("The device is gone", Some("It was removed meanwhile.".into())),
                ),
                // The address found under its name: taken only when the
                // device answers there, as an address the person enters.
                (Some("found"), Some(d)) if found.is_some() => {
                    let inst = Arc::new(moved(&d.inst, found.clone().unwrap_or_default()));
                    self.ask_again(flow_id, device, inst, (Back::Moved, found), reply);
                    return;
                }
                (Some("again"), Some(d)) => {
                    let inst = d.inst.clone();
                    self.ask_again(flow_id, device, inst, (Back::Again, found), reply);
                    return;
                }
                (Some("address"), Some(d)) if d.inst.has_address() => {
                    let step = new_address_step(&d.inst);
                    (Some(Stage::NewAddress { device }), step)
                }
                (Some("stop"), _) => (None, Step::done("Stopped", Some("Nothing changed.".into()))),
                (_, Some(_)) => {
                    let step = self.unanswered(&device, found.as_ref());
                    (Some(Stage::Unanswered { device, found }), step)
                }
            },
            Stage::NewAddress { device } => match self.devices.get(&device).map(|d| d.inst.clone()) {
                None => (
                    None,
                    Step::error("The device is gone", Some("It was removed meanwhile.".into())),
                ),
                Some(inst) => match self.address_entered(&inst, &input) {
                    Err(why) => fail(Stage::NewAddress { device }, "Check the address", why),
                    Ok(settings) => {
                        let inst = Arc::new(moved(&inst, settings));
                        self.ask_again(flow_id, device, inst, (Back::Moved, None), reply);
                        return;
                    }
                },
            },
            Stage::Unheard { model, settings } => match setup::choice(&input) {
                Some("add") => match self.add_device(model.clone(), settings.clone(), None, None, None) {
                    Ok(_) => (None, added_unheard_step(&model)),
                    Err(why) => fail(
                        Stage::Form {
                            model,
                            entered: settings,
                            found: None,
                        },
                        "The device could not be added",
                        why,
                    ),
                },
                _ => {
                    let step = setup::form_step(&model, &settings);
                    (
                        Some(Stage::Form {
                            model,
                            entered: settings,
                            found: None,
                        }),
                        step,
                    )
                }
            },
            Stage::TopicForm { .. } => {
                let (entered, problems) = topic::settings_from(&input);
                if !problems.is_empty() {
                    fail(
                        Stage::TopicForm { entered },
                        "Check the topic",
                        format!("{}.", problems.join(". ")),
                    )
                } else {
                    match self.add_topic(entered.clone()) {
                        Ok(_) => (None, topic::done_step(&entered)),
                        Err(why) => fail(Stage::TopicForm { entered }, "The topic cannot be added", why),
                    }
                }
            }
            Stage::BrokerChoice => {
                match setup::choice(&input) {
                    Some("other") => (
                        Some(Stage::BrokerForm),
                        setup::broker_step(self.store.broker.as_ref()),
                    ),
                    Some("home") => {
                        let cfg = Broker {
                            home: true,
                            host: String::new(),
                            port: 0,
                            user: String::new(),
                            password: String::new(),
                        };
                        let tx = self.internal.clone();
                        let socket = self.mqtt_socket.clone();
                        tokio::spawn(async move {
                            let outcome = mqtt::test(&cfg, socket.as_deref()).await.map_err(|why| {
                            format!("{why}; turn on the module \"MQTT broker\" first, or choose another broker")
                        });
                            let result = Tried::Broker { cfg, outcome };
                            let _ = tx
                                .send(Internal::Tried {
                                    flow: flow_id,
                                    result,
                                    reply: Some(reply),
                                })
                                .await;
                        });
                        return;
                    }
                    _ => fail(
                        Stage::BrokerChoice,
                        "Choose a broker",
                        "Choose HomeSM's broker or another one.".into(),
                    ),
                }
            }
            Stage::BrokerForm => match setup::broker_from(&input, self.store.broker.as_ref()) {
                Err(problems) => fail(
                    Stage::BrokerForm,
                    "Check the broker's settings",
                    format!("{}.", problems.join(". ")),
                ),
                Ok(cfg) => {
                    let tx = self.internal.clone();
                    let socket = self.mqtt_socket.clone();
                    tokio::spawn(async move {
                        let outcome = mqtt::test(&cfg, socket.as_deref()).await;
                        let result = Tried::Broker { cfg, outcome };
                        let _ = tx
                            .send(Internal::Tried {
                                flow: flow_id,
                                result,
                                reply: Some(reply),
                            })
                            .await;
                    });
                    return;
                }
            },
        };
        self.finish_step(&flow_id, next, step, Some(reply));
    }

    /// The next step of a conversation: the answer to the step, or, when
    /// the step answered already that the module is at it, `setup.updated`.
    fn finish_step(
        &mut self,
        flow_id: &str,
        next: Option<Stage>,
        step: Step,
        reply: Option<Reply<SetupStep>>,
    ) {
        match next {
            None => self.flows.close(flow_id),
            Some(stage) => {
                if let Some(f) = self.flows.get_mut(flow_id) {
                    f.stage = stage;
                }
            }
        }
        let step = SetupStep::new(flow_id.to_owned(), step);
        match reply {
            Some(reply) => drop(reply.send(Ok(step))),
            None => self.notifier.setup_updated(step),
        }
    }

    /// What a person entered as a device's new address, checked as the
    /// form that adds a device checks it: the device's settings with that
    /// one changed. Refused when another device of this module with the
    /// same description is at that address.
    fn address_entered(
        &self,
        inst: &Instance,
        input: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Settings, String> {
        let name = host_setting(inst).ok_or("This device has no address of its own.")?;
        let text = input
            .get(&name)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if text.is_empty() || text.len() > convert::MAX_TEXT || !convert::valid_host(text) {
            return Err(
                "The address must be a host name or an address, such as plug.local or 192.168.1.20.".into(),
            );
        }
        let mut settings = inst.settings.clone();
        settings.insert(name, serde_json::Value::from(text));
        if self.at_another(inst, &settings) {
            return Err("Another device of this module is at that address already.".into());
        }
        Ok(settings)
    }

    /// Tries the device in a task of its own; the answer to the step
    /// follows from [`Module::tried`].
    fn try_device(
        &mut self,
        flow: String,
        model: Arc<Model>,
        settings: Settings,
        announced: Option<String>,
        reply: Reply<SetupStep>,
    ) {
        let tx = self.internal.clone();
        let broker = self.broker_handle();
        let inst = Instance {
            id: "new".into(),
            model: model.clone(),
            settings: settings.clone(),
            pin: None,
        };
        let pace = self.address_pace(&inst);
        tokio::spawn(async move {
            let attempt = async {
                match model.desc.protocol {
                    Protocol::Http => http::ask(&inst, &pace)
                        .await
                        .map(|(pin, asked)| (true, pin, Some(asked))),
                    Protocol::Modbus => modbus::probe(&inst).await.map(|()| (true, None, None)),
                    Protocol::Mqtt => {
                        let broker = broker.ok_or("no MQTT broker is set")?;
                        let topics = mqtt::topics(&inst)?;
                        broker
                            .probe(topics, limits::MQTT_LISTEN)
                            .await
                            .map(|heard| (heard.is_some(), None, None))
                    }
                    p => Err(format!("{} devices are not run by this module", p.as_str())),
                }
            };
            let outcome = tokio::time::timeout(limits::TRY, attempt)
                .await
                .unwrap_or_else(|_| Err(not_within(limits::TRY)));
            let (outcome, pin, asked) = match outcome {
                Ok((heard, pin, asked)) => (Ok(heard), pin, asked),
                Err(e) => (Err(e), None, None),
            };
            let result = Tried::Device {
                model,
                settings,
                pin,
                asked,
                announced,
                outcome,
            };
            let _ = tx
                .send(Internal::Tried {
                    flow,
                    result,
                    reply: Some(reply),
                })
                .await;
        });
    }

    /// Accepts what the person accepted, in a task of its own
    /// ([`http::accept_anew`]), within [`limits::RECONNECT_ACCEPT`]: the
    /// certificate a device shows now, learnt by a handshake alone, then the
    /// device asked with only that one accepted; or plain HTTP. The step
    /// answered already; the outcome follows from [`Module::tried`] as
    /// `setup.updated`.
    fn accept(&mut self, flow: String, device: String, inst: Arc<Instance>) {
        let tx = self.internal.clone();
        let pace = self
            .devices
            .get(&device)
            .map_or_else(http::pace, |d| d.pace.clone());
        tokio::spawn(async move {
            let outcome = tokio::time::timeout(limits::RECONNECT_ACCEPT, http::accept_anew(&inst, &pace))
                .await
                .unwrap_or_else(|_| Err(not_within(limits::RECONNECT_ACCEPT)))
                .map(|(pin, asked)| (pin, Some(asked)));
            let result = Tried::Reconnected {
                device,
                settings: inst.settings.clone(),
                back: Back::Accepted,
                found: None,
                outcome,
            };
            let _ = tx
                .send(Internal::Tried {
                    flow,
                    result,
                    reply: None,
                })
                .await;
        });
    }

    /// Asks a device that does not answer once more, at its address or at
    /// the new one in `inst`, as when it was added, within 4.5 s: over HTTPS
    /// with only its remembered certificate accepted (another one leads to
    /// the certificate's step), otherwise the description's polls must read.
    /// The device's pace holds: while an answer 429's wait holds nothing is
    /// asked; while its floor holds (5 s over HTTPS) the step says at once
    /// that it waits, and the outcome follows as `setup.updated`. Its task
    /// asks nothing meanwhile. `back`: how it came back, and the address
    /// found under its name when that was chosen, for the way back.
    fn ask_again(
        &mut self,
        flow: String,
        device: String,
        inst: Arc<Instance>,
        (back, found): (Back, Option<Settings>),
        reply: Reply<SetupStep>,
    ) {
        let pace = self
            .devices
            .get(&device)
            .map_or_else(http::pace, |d| d.pace.clone());
        let now = Instant::now();
        let (later, floor) = pace
            .lock()
            .map(|p| (p.asked_later, p.floor))
            .unwrap_or((now, now));
        if later > now {
            let secs = later.saturating_duration_since(now).as_secs_f64().ceil();
            let (next, step) = fail(
                Stage::Unanswered { device, found },
                "The device asked to be asked less often",
                format!(
                    "It answered HTTP 429 and is asked again in {} s.",
                    convert::num(secs)
                ),
            );
            self.finish_step(&flow, next, step, Some(reply));
            return;
        }
        let http = inst.model.desc.protocol == Protocol::Http;
        let wait = if http {
            floor.saturating_duration_since(now)
        } else {
            std::time::Duration::ZERO
        };
        // Its task asks nothing while Reconnect asks: one request at a time.
        if http && let Ok(mut p) = pace.lock() {
            p.floor = p.floor.max(now + wait + limits::TRY);
        }
        let reply = if wait.is_zero() {
            Some(reply)
        } else {
            let step = Step::waiting(
                "Asking the device",
                Some(format!(
                    "HomeSM asks it in {} s, when it may be asked again.",
                    convert::num(wait.as_secs_f64().ceil())
                )),
            );
            if let Some(f) = self.flows.get_mut(&flow) {
                f.stage = Stage::Trying;
            }
            let _ = reply.send(Ok(SetupStep::new(flow.clone(), step)));
            None
        };
        let tx = self.internal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let attempt = async {
                match inst.model.desc.protocol {
                    Protocol::Http => http::ask(&inst, &pace)
                        .await
                        .map(|(pin, asked)| (pin, Some(asked))),
                    Protocol::Modbus => modbus::probe(&inst).await.map(|()| (inst.pin.clone(), None)),
                    p => Err(format!("{} devices are not run by this module", p.as_str())),
                }
            };
            let outcome = tokio::time::timeout(limits::TRY, attempt)
                .await
                .unwrap_or_else(|_| Err(not_within(limits::TRY)));
            let result = Tried::Reconnected {
                device,
                settings: inst.settings.clone(),
                back,
                found,
                outcome,
            };
            let _ = tx.send(Internal::Tried { flow, result, reply }).await;
        });
    }

    /// Keeps a device that answered in Reconnect with its certificate
    /// (none: plain HTTP) and its settings, and runs it with them: the same
    /// device, with its id, so the home keeps its name, rules and history.
    fn reinstate(
        &mut self,
        device: &str,
        pin: Option<String>,
        settings: Settings,
        asked: Option<http::Asked>,
    ) -> Result<(), String> {
        let Some(c) = self.store.devices.iter_mut().find(|d| d.id == device) else {
            return Err("The device was removed meanwhile.".into());
        };
        let before = (
            std::mem::replace(&mut c.tls_sha256, pin.clone()),
            std::mem::replace(&mut c.settings, settings.clone()),
        );
        if let Err(e) = self.store.save(&self.data) {
            if let Some(c) = self.store.devices.iter_mut().find(|d| d.id == device) {
                (c.tls_sha256, c.settings) = before;
            }
            return Err(format!("The change could not be saved: {e}."));
        }
        let Some(old) = self.devices.get(device).map(|d| d.inst.clone()) else {
            return Ok(());
        };
        tracing::info!("{device}: brought back in Reconnect");
        self.spawn_from(
            Arc::new(Instance {
                id: old.id.clone(),
                model: old.model.clone(),
                settings,
                pin,
            }),
            asked,
        );
        self.health();
        Ok(())
    }

    fn tried(&mut self, flow: String, result: Tried, reply: Option<Reply<SetupStep>>) {
        let (next, step) = match result {
            Tried::Device {
                model,
                settings,
                pin,
                asked,
                announced,
                outcome: Ok(true),
            } => {
                let pinned = pin.is_some();
                match self.add_device(model.clone(), settings.clone(), pin, asked, announced) {
                    Ok(_) => (None, done_step(&model, pinned)),
                    Err(why) => fail(
                        Stage::Form {
                            model,
                            entered: settings,
                            found: None,
                        },
                        "The device could not be added",
                        why,
                    ),
                }
            }
            Tried::Reconnected {
                device,
                settings,
                back,
                found,
                outcome: Ok((pin, asked)),
            } => {
                let at = self
                    .devices
                    .get(&device)
                    .and_then(|d| address_of(&moved(&d.inst, settings.clone())))
                    .unwrap_or_default();
                let how = match back {
                    Back::Accepted if pin.is_some() => "Its new certificate is remembered.".to_owned(),
                    Back::Accepted => "It is asked over plain HTTP from now on.".to_owned(),
                    Back::Again => format!("It answers at {at} again."),
                    Back::Moved => format!("It answers at {at}, which HomeSM uses from now on."),
                };
                // Back at its address, nothing changed but that it answers.
                let back_from = back_stage(&device, back, found);
                match self.reinstate(&device, pin, settings, asked) {
                    Ok(()) => (
                        None,
                        Step::done(
                            "The device answers again",
                            Some(format!("{how} It keeps its name, its rules and its history.")),
                        )
                        .device(device),
                    ),
                    Err(why) => fail(back_from, "The change could not be kept", why),
                }
            }
            // At the address found under its name, where a handshake showed
            // its remembered certificate, another one now: never the
            // certificate's step, which follows only an address a person
            // entered. That address is not offered again.
            Tried::Reconnected {
                device,
                back: Back::Moved,
                found: Some(_),
                outcome: Err(why),
                ..
            } if http::trouble(&why) == Some(http::Trouble::Other) => fail(
                Stage::Unanswered { device, found: None },
                "Another certificate at that address",
                "There the device showed its remembered certificate a moment ago, and something shows another one \
                 now, so HomeSM did not take that address. Nothing was sent there."
                    .to_owned(),
            ),
            // Asked again, it shows another certificate: what that means,
            // and the person decides, the new address they entered kept
            // with it.
            Tried::Reconnected {
                device,
                settings,
                back: back @ (Back::Again | Back::Moved),
                outcome: Err(why),
                ..
            } if http::trouble(&why) == Some(http::Trouble::Other) => {
                let settings = (back == Back::Moved).then_some(settings);
                let stage = Stage::Reconnect { device, settings };
                let step = self.step_for(&stage);
                (Some(stage), step)
            }
            Tried::Reconnected {
                device,
                back,
                found,
                outcome: Err(why),
                ..
            } => fail(
                back_stage(&device, back, found),
                "The device did not answer as expected",
                format!("{}.", capitalise(why.trim_end_matches('.'))),
            ),
            Tried::Device {
                model,
                settings,
                outcome: Ok(false),
                ..
            } => {
                let step = unheard_step(&model);
                (Some(Stage::Unheard { model, settings }), step)
            }
            Tried::Device {
                model,
                settings,
                announced,
                outcome: Err(why),
                ..
            } => {
                let text = format!(
                    "{}{}",
                    capitalise(&why),
                    if why.ends_with('.') { "" } else { "." }
                );
                let found = announced.and_then(|name| {
                    let host = desc::host_setting(&model.desc)
                        .and_then(|h| settings.get(h))
                        .and_then(serde_json::Value::as_str)?
                        .to_owned();
                    Some(setup::FoundName { name, host })
                });
                fail(
                    Stage::Form {
                        model,
                        entered: settings,
                        found,
                    },
                    "The device did not answer as expected",
                    text,
                )
            }
            Tried::Broker { cfg, outcome: Ok(()) } => {
                let back = if cfg.home {
                    Stage::BrokerChoice
                } else {
                    Stage::BrokerForm
                };
                match self.set_broker(cfg) {
                    Ok(()) => (
                        None,
                        Step::done(
                            "The MQTT broker is set",
                            Some("HomeSM connected to the broker. MQTT devices can be added now.".into()),
                        ),
                    ),
                    Err(why) => fail(back, "The broker could not be saved", why),
                }
            }
            Tried::Broker {
                cfg,
                outcome: Err(why),
            } => fail(
                if cfg.home {
                    Stage::BrokerChoice
                } else {
                    Stage::BrokerForm
                },
                "The broker could not be reached",
                format!("{}.", capitalise(&why)),
            ),
        };
        self.finish_step(&flow, next, step, reply);
    }
}

/// Where Reconnect goes back to when bringing a device back failed: the
/// certificate's step, the choice it was made from (with the address found
/// under its name, when that was chosen), or the new address's form.
fn back_stage(device: &str, back: Back, found: Option<Settings>) -> Stage {
    let device = device.to_owned();
    match back {
        Back::Accepted => Stage::Reconnect {
            device,
            settings: None,
        },
        Back::Again => Stage::Unanswered { device, found },
        Back::Moved if found.is_some() => Stage::Unanswered { device, found },
        Back::Moved => Stage::NewAddress { device },
    }
}

/// What a set-up step says when trying a device took longer than it may,
/// built from that limit.
fn not_within(limit: std::time::Duration) -> String {
    format!(
        "the device did not answer within {} seconds",
        convert::num(limit.as_secs_f64())
    )
}

/// A device with other settings: the address the person entered in
/// Reconnect, with everything else as it is.
fn moved(inst: &Instance, settings: Settings) -> Instance {
    Instance {
        id: inst.id.clone(),
        model: inst.model.clone(),
        settings,
        pin: inst.pin.clone(),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;

    /// The row's detail: the files not loaded as a block of lines, then the
    /// other problems on the line after it, joined by "; "; at most 2000
    /// bytes, cut at a character.
    #[test]
    fn the_files_not_loaded_stand_apart_from_the_other_problems() {
        let block = "1 description not loaded:\ndescriptions/broken.device.yaml: id: x".to_owned();
        let device = "The Example HTTPS plug at 192.168.1.20:8443: no answer".to_owned();
        let other = "dev_x: the description a.b is not loaded".to_owned();
        assert_eq!(
            health_detail(&[block.clone(), device.clone(), other.clone()]),
            format!("{block}\n{device}; {other}")
        );
        assert_eq!(
            health_detail(&[device.clone(), other.clone()]),
            format!("{device}; {other}")
        );
        assert_eq!(health_detail(std::slice::from_ref(&block)), block);
        assert_eq!(health_detail(&[]), "");
        let long = health_detail(&[block, "é".repeat(1500)]);
        assert!(long.len() <= 2000 && long.len() >= 1998, "{}", long.len());
        assert!(long.starts_with("1 description not loaded:\n"));
    }

    #[test]
    fn info_lists_the_flows() {
        let i = info();
        assert_eq!(i.id, "described");
        let flows: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(flows, vec!["add", "broker", "topic", "describe", "reconnect"]);
    }

    #[test]
    fn reconnect_names_the_device_and_its_problem_as_it_is() {
        let text =
            include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");
        let inst = Instance {
            id: "dev_t".into(),
            model: Arc::new(desc::parse(text, "test").unwrap().unwrap()),
            settings: [("host".to_string(), serde_json::Value::from("192.168.1.20"))].into(),
            pin: None,
        };
        let said = |t| {
            let step = serde_json::to_value(reconnect_step(&inst, t)).unwrap();
            format!("{} {}", step["title"], step["text"])
        };
        let other = said(http::Trouble::Other);
        assert!(
            other.contains("The Example HTTPS plug at 192.168.1.20:8443 shows another certificate"),
            "{other}"
        );
        assert!(other.contains("firmware update"), "{other}");
        // No certificate was ever remembered: no reset, no "nothing was sent".
        let none = said(http::Trouble::None);
        assert!(none.contains("now reaches it over HTTPS"), "{none}");
        assert!(!none.contains("firmware") && !none.contains("was sent"), "{none}");
        let plain = said(http::Trouble::Plain);
        assert!(plain.contains("plain HTTP"), "{plain}");
        assert!(!plain.contains("firmware"), "{plain}");
        assert_eq!(
            not_within(limits::TRY),
            "the device did not answer within 4.5 seconds"
        );
        assert_eq!(
            not_within(limits::RECONNECT_ACCEPT),
            "the device did not answer within 7.5 seconds"
        );
    }

    #[test]
    fn arguments_are_checked() {
        let cat = Catalogue::get();
        let level = &cat
            .capability("level")
            .unwrap()
            .command("set_level")
            .unwrap()
            .args;
        let l = level.iter().find(|a| a.id == "level").unwrap();
        assert!(check_arg(l, &Data::Number(50.0), None).is_ok());
        assert!(check_arg(l, &Data::Number(101.0), None).is_err());
        assert!(check_arg(l, &Data::Text("x".into()), None).is_err());
        let t = level.iter().find(|a| a.id == "transition").unwrap();
        assert!(check_arg(t, &Data::Text("PT2S".into()), None).is_ok());
        assert!(check_arg(t, &Data::Text("PT20M".into()), None).is_err());
        let ct = &cat
            .capability("color_temperature")
            .unwrap()
            .command("set_color_temperature")
            .unwrap()
            .args[0];
        let limit = LimitUse {
            min: Some(2200.0),
            max: Some(4000.0),
            step: None,
            options: None,
        };
        assert!(check_arg(ct, &Data::Number(3000.0), Some(&limit)).is_ok());
        let e = check_arg(ct, &Data::Number(5000.0), Some(&limit)).unwrap_err();
        assert_eq!(e, "kelvin must be from 2200 to 4000");
        // A text with a `max` of its own: characters, not bytes.
        let publish = &cat
            .capability("message_topic")
            .unwrap()
            .command("publish")
            .unwrap()
            .args;
        let text = publish.iter().find(|a| a.id == "text").unwrap();
        assert!(check_arg(text, &Data::Text("ž".repeat(1000)), None).is_ok());
        let e = check_arg(text, &Data::Text("x".repeat(1001)), None).unwrap_err();
        assert_eq!(e, "text must be a text of at most 1000 characters");
    }
}

/// The conversations that find a device on the network, as the core would
/// hold them: a plug of the tests' own that announces itself, asked on a
/// port of its own on this machine (`find::Finder`), whose address the
/// tests take as the home network's.
#[cfg(test)]
mod finding {
    use super::*;
    use crate::testdevice::{Announcer, Device, Identity, Mode};
    use serde_json::{Value, json};
    use std::time::Duration;

    const KEY: &str = "k3y-of-the-plug";
    const NAME: &str = "example-plug-1a2b3c";
    const EXAMPLE: &str =
        include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");

    struct Run {
        m: Module,
        internal: mpsc::Receiver<Internal>,
        dir: PathBuf,
        _keep: Box<dyn std::any::Any>,
    }

    fn finder(to: std::net::SocketAddr) -> find::Finder {
        find::Finder {
            to,
            own: |_| false,
            home: |ip| ip.is_loopback() || find::home_network(ip),
        }
    }

    fn run(finder: find::Finder) -> Run {
        let dir = std::env::temp_dir().join(format!("described-find-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(dir.join("descriptions")).unwrap();
        let (notifier, requests, runner) = homesm_modkit::start(info());
        let (internal_tx, internal) = mpsc::channel(limits::FLOWS * 2);
        let (broker_tx, broker_rx) = mpsc::channel(8);
        let (problems_tx, problems_rx) = mpsc::channel(limits::DEVICES);
        let mut m = Module {
            data: dir.clone(),
            notifier,
            lib: Library::default(),
            store: Store::default(),
            store_problem: None,
            devices: BTreeMap::new(),
            missing: Vec::new(),
            flows: Flows::default(),
            broker: None,
            broker_gen: 0,
            broker_state: None,
            internal: internal_tx,
            broker_tx,
            problems_tx,
            mqtt_socket: None,
            finder,
            searches: Searches::default(),
            paces: BTreeMap::new(),
        };
        m.start();
        Run {
            m,
            internal,
            dir,
            _keep: Box::new((requests, runner, broker_rx, problems_rx)),
        }
    }

    impl Run {
        fn describe(&self, port: u16) {
            let text = EXAMPLE.replace("https://{host}:8443", &format!("https://{{host}}:{port}"));
            std::fs::write(self.dir.join("descriptions/plug.device.yaml"), text).unwrap();
        }

        fn start(&mut self, flow: &str, device: Option<&str>) -> Value {
            serde_json::to_value(self.m.setup_start(flow, device).unwrap()).unwrap()
        }

        fn handle(&mut self, i: Internal) -> Option<SetupStep> {
            match i {
                Internal::Tried { flow, result, reply } => self.m.tried(flow, result, reply),
                Internal::Tested(t) => self.m.tested(*t),
                Internal::Found { seen } => return self.m.searched(seen).into_iter().next(),
                Internal::Shown { flow, device, found } => return self.m.shown(flow, device, found),
            }
            None
        }

        /// The step a search ended with, as `setup.updated` carries it.
        async fn found(&mut self) -> Value {
            loop {
                let i = tokio::time::timeout(Duration::from_secs(10), self.internal.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if let Some(step) = self.handle(i) {
                    return serde_json::to_value(step).unwrap();
                }
            }
        }

        async fn answer(&mut self, flow: &str, input: Value) -> Value {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            let input = input.as_object().cloned().unwrap_or_default();
            self.m.setup_step(SetupStepParams::new(flow, input), tx);
            loop {
                if let Ok(r) = rx.try_recv() {
                    return serde_json::to_value(r.unwrap()).unwrap();
                }
                let i = tokio::time::timeout(Duration::from_secs(10), self.internal.recv())
                    .await
                    .unwrap()
                    .unwrap();
                self.handle(i);
            }
        }

        /// The step a step settles on: a progress step's outcome follows as
        /// `setup.updated`.
        async fn settled(&mut self, step: Value) -> Value {
            if step["step"]["kind"] != "progress" {
                return step;
            }
            loop {
                let i = tokio::time::timeout(Duration::from_secs(15), self.internal.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if let Internal::Tried {
                    flow,
                    result,
                    reply: None,
                } = i
                {
                    // What `finish_step` would send as setup.updated.
                    let (tx, mut rx) = tokio::sync::oneshot::channel();
                    self.m.tried(flow, result, Some(tx));
                    return serde_json::to_value(rx.try_recv().unwrap().unwrap()).unwrap();
                }
                self.handle(i);
            }
        }

        fn stored(&self) -> Value {
            serde_json::from_str(&std::fs::read_to_string(self.dir.join("devices.json")).unwrap()).unwrap()
        }
    }

    fn ids(step: &Value) -> Vec<String> {
        step["step"]["choices"]
            .as_array()
            .map(|c| c.iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_plug_found_on_the_network_is_added_with_its_address_in_the_form_and_found_again_by_its_name() {
        let first = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &first, KEY).await;
        let port = plug.addr.port();
        let announcer =
            Announcer::start("127.0.0.1:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        let mut r = run(finder(announcer.addr));

        // No description says how its device is found: today's list, and
        // nobody is asked.
        let list = r.start("add", None);
        assert_eq!(list["step"]["kind"], "choice", "{list}");
        assert!(!ids(&list).contains(&"address".to_owned()));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            announcer.questions(),
            0,
            "nothing listens without such a description"
        );

        // With one, the conversation asks the network first.
        r.describe(port);
        let searching = r.start("add", None);
        assert_eq!(searching["step"]["kind"], "progress", "{searching}");
        let flow = searching["flow_id"].as_str().unwrap().to_owned();
        let still = r.answer(&flow, json!({})).await;
        assert_eq!(
            still["step"]["kind"], "progress",
            "an answer while it asks: the same step"
        );
        let found = r.found().await;
        assert_eq!(announcer.questions(), 1);
        let entry = &found["step"]["choices"][0];
        assert_eq!(entry["title"], "Example HTTPS plug", "{found}");
        // Its address and the name it announced; whose description it is, the
        // app says by that description's label.
        assert_eq!(entry["text"], format!("127.0.0.1 · “{NAME}”"));
        assert_eq!(entry["description"], "example.https_plug", "{found}");
        assert_eq!(
            entry["group"], "Example",
            "it stands under its description's maker"
        );
        assert_eq!(ids(&found).last().map(String::as_str), Some("address"));
        // The found address stands in the form; nothing was sent yet.
        let form = r.answer(&flow, json!({"choice": entry["id"]})).await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        assert_eq!(form["step"]["form"]["properties"]["host"]["default"], "127.0.0.1");
        assert!(
            form["step"]["text"]
                .as_str()
                .unwrap()
                .contains("at the address you enter")
        );
        assert!(plug.seen().is_empty(), "nothing is sent before Add");
        let done = r
            .answer(&flow, json!({"host": "127.0.0.1", "api_key": KEY}))
            .await;
        assert_eq!(done["step"]["kind"], "done", "{done}");
        let stored = r.stored();
        let device = stored["devices"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            stored["devices"][0]["mdns_name"], NAME,
            "the announced name, beside the device"
        );
        assert_eq!(
            stored["devices"][0].as_object().unwrap().len(),
            5,
            "nothing else of what was found is kept: {stored}"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            announcer.questions(),
            1,
            "nothing listens once the conversation is over"
        );

        // Found again: listed as added, by the device's id, and refused.
        let again = r.start("add", None);
        let flow = again["flow_id"].as_str().unwrap().to_owned();
        let found = r.found().await;
        assert_eq!(found["step"]["choices"][0]["id"], device.as_str());
        let refused = r.answer(&flow, json!({"choice": device})).await;
        assert_eq!(refused["step"]["kind"], "error");
        assert_eq!(refused["step"]["title"], "This device is already added");
        // A maker picked in "Add a device" still reaches its form, and so
        // does "Enter an address", through the list.
        let back = r.answer(&flow, json!({})).await;
        let form = r
            .answer(
                back["flow_id"].as_str().unwrap(),
                json!({"choice": "example.https_plug"}),
            )
            .await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        assert!(
            form["step"]["form"]["properties"]["host"]
                .get("default")
                .is_none()
        );
        let other = r.start("add", None);
        let flow = other["flow_id"].as_str().unwrap().to_owned();
        r.found().await;
        let list = r.answer(&flow, json!({"choice": "address"})).await;
        assert!(ids(&list).contains(&"example.https_plug".to_owned()), "{list}");

        // It goes away and comes back at another address, with its name:
        // Reconnect offers that address and asks nothing there before the
        // person chooses it.
        plug.answer(Mode::Gone);
        let moved = Device::start(&format!("127.0.0.2:{port}"), &first, KEY).await;
        let there = Announcer::start("127.0.0.2:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        r.m.finder = finder(there.addr);
        r.m.devices[&device]
            .reached
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let looking = r.start("reconnect", Some(&device));
        assert_eq!(looking["step"]["kind"], "progress", "{looking}");
        assert!(looking["step"]["text"].as_str().unwrap().contains(NAME));
        let flow = looking["flow_id"].as_str().unwrap().to_owned();
        let offer = r.found().await;
        assert_eq!(ids(&offer), ["found", "address", "again", "stop"], "{offer}");
        assert_eq!(
            offer["step"]["choices"][0]["title"],
            format!("Use 127.0.0.2:{port}")
        );
        assert!(
            offer["step"]["choices"][0]["text"]
                .as_str()
                .unwrap()
                .contains(&format!(
                    "under its name {NAME}, where it shows its remembered certificate"
                ))
        );
        assert!(
            moved.seen().is_empty(),
            "nothing is sent there before the person chooses it"
        );
        let back = r.answer(&flow, json!({"choice": "found"})).await;
        let back = r.settled(back).await;
        assert_eq!(back["step"]["kind"], "done", "{back}");
        assert_eq!(
            back["step"]["device"],
            device.as_str(),
            "the same device, with its id"
        );
        assert_eq!(moved.seen()[0].headers["x-api-key"], KEY);
        let stored = r.stored();
        assert_eq!(stored["devices"][0]["id"], device.as_str());
        assert_eq!(stored["devices"][0]["settings"]["host"], "127.0.0.2");
        assert_eq!(stored["devices"][0]["mdns_name"], NAME);

        // At yet another address something announces its name and shows
        // another certificate: a handshake alone shows it there, so that
        // address is not offered, and it gets no request.
        moved.answer(Mode::Gone);
        let other = Identity::own(&["localhost"]);
        let impostor = Device::start(&format!("127.0.0.3:{port}"), &other, KEY).await;
        let third = Announcer::start("127.0.0.3:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        r.m.finder = finder(third.addr);
        r.m.devices[&device]
            .reached
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let looking = r.start("reconnect", Some(&device));
        let flow = looking["flow_id"].as_str().unwrap().to_owned();
        let offer = r.found().await;
        assert_eq!(ids(&offer), ["address", "again", "stop"], "not offered: {offer}");
        assert!(impostor.seen().is_empty(), "a handshake alone, no request");
        // Entered by the person, that address leads to the certificate's
        // step, which names no announced name; the key is not sent there.
        let form = r.answer(&flow, json!({"choice": "address"})).await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let step = r.answer(&flow, json!({"host": "127.0.0.3"})).await;
        let step = r.settled(step).await;
        assert_eq!(
            step["step"]["title"], "Another certificate at the new address",
            "{step}"
        );
        let text = step["step"]["text"].as_str().unwrap();
        assert!(
            text.contains(&format!("At 127.0.0.3:{port} something answers"))
                && text.contains(&format!("than the Example HTTPS plug had at 127.0.0.2:{port}"))
                && !text.contains(NAME),
            "{text}"
        );
        assert_eq!(ids(&step), ["stop", "accept"], "Stop first");
        assert!(impostor.seen().is_empty(), "the key went nowhere");
        assert_eq!(r.stored()["devices"][0]["settings"]["host"], "127.0.0.2");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Two descriptions match one plug that announces itself. Added with the
    /// second, it is listed once, as added, under its own id, and choosing
    /// it is refused; the same address at another port is another device,
    /// listed for each description; and "Enter an address" still adds it
    /// with the first description.
    #[tokio::test(flavor = "current_thread")]
    async fn a_found_device_added_with_one_description_is_listed_once_by_the_module() {
        let identity = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &identity, KEY).await;
        let port = plug.addr.port();
        let announcer =
            Announcer::start("127.0.0.1:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        let mut r = run(finder(announcer.addr));
        r.describe(port);
        let second = EXAMPLE
            .replace("https://{host}:8443", &format!("https://{{host}}:{port}"))
            .replace("id: example.https_plug", "id: example.https_plug_b")
            .replace("model: HTTPS plug", "model: HTTPS plug B");
        std::fs::write(r.dir.join("descriptions/plug-b.device.yaml"), second).unwrap();

        let searching = r.start("add", None);
        let flow = searching["flow_id"].as_str().unwrap().to_owned();
        let found = r.found().await;
        let described: Vec<&str> = found["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["description"].as_str())
            .collect();
        assert_eq!(
            described,
            ["example.https_plug", "example.https_plug_b"],
            "{found}"
        );
        let b = found["step"]["choices"][1]["id"].clone();
        let form = r.answer(&flow, json!({"choice": b})).await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let done = r
            .answer(&flow, json!({"host": "127.0.0.1", "api_key": KEY}))
            .await;
        let done = r.settled(done).await;
        assert_eq!(done["step"]["kind"], "done", "{done}");
        let device = r.stored()["devices"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(r.stored()["devices"][0]["description"], "example.https_plug_b");

        // Found again: one entry, the device's own, and "Enter an address".
        let again = r.start("add", None);
        let flow = again["flow_id"].as_str().unwrap().to_owned();
        let found = r.found().await;
        assert_eq!(ids(&found), [device.as_str(), "address"], "{found}");
        assert_eq!(found["step"]["choices"][0]["description"], "example.https_plug_b");
        let refused = r.answer(&flow, json!({"choice": device})).await;
        assert_eq!(refused["step"]["kind"], "error", "{refused}");
        assert_eq!(refused["step"]["title"], "This device is already added");

        // The same address announces another port: another device, which
        // neither description has added, listed for each.
        let elsewhere = Announcer::start(
            "127.0.0.1:0",
            "_example-plug._tcp",
            NAME,
            port ^ 1,
            &["model=EP1"],
        )
        .await;
        r.m.finder = finder(elsewhere.addr);
        let other = r.start("add", None);
        let flow = other["flow_id"].as_str().unwrap().to_owned();
        let found = r.found().await;
        let listed: Vec<(&str, bool)> = found["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| Some((c["description"].as_str()?, c["id"] == device.as_str())))
            .collect();
        assert_eq!(
            listed,
            [("example.https_plug", false), ("example.https_plug_b", false)],
            "{found}"
        );

        // "Enter an address" leads to every description: the same plug is
        // added with the first one too.
        let list = r.answer(&flow, json!({"choice": "address"})).await;
        assert!(ids(&list).contains(&"example.https_plug".to_owned()), "{list}");
        let form = r
            .answer(
                list["flow_id"].as_str().unwrap(),
                json!({"choice": "example.https_plug"}),
            )
            .await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let flow = form["flow_id"].as_str().unwrap().to_owned();
        let step = r
            .answer(&flow, json!({"host": "127.0.0.1", "api_key": KEY}))
            .await;
        let mut step = r.settled(step).await;
        // A certificate seen for the first time at an address the person
        // entered is accepted first.
        if ids(&step).contains(&"accept".to_owned()) {
            step = r.answer(&flow, json!({"choice": "accept"})).await;
            step = r.settled(step).await;
        }
        assert_eq!(step["step"]["kind"], "done", "{step}");
        let stored = r.stored();
        let described: Vec<&str> = stored["devices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["description"].as_str())
            .collect();
        assert_eq!(described, ["example.https_plug_b", "example.https_plug"]);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Over plain HTTP the person sees the address found and is told that
    /// the sign-in goes there before choosing it.
    #[test]
    fn over_plain_http_the_address_found_says_the_sign_in_goes_there() {
        let text =
            include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml");
        let inst = Instance {
            id: "dev_t".into(),
            model: Arc::new(desc::parse(text, "test").unwrap().unwrap()),
            settings: [("host".to_string(), Value::from("192.168.1.30"))].into(),
            pin: None,
        };
        let found: Settings = [("host".to_string(), Value::from("192.168.1.31"))].into();
        let step = serde_json::to_value(unanswered_step(
            &inst,
            Some(&found),
            Some("tasmota-1A2B3C"),
            false,
        ))
        .unwrap();
        assert_eq!(step["choices"][0]["title"], "Use 192.168.1.31");
        let text = step["choices"][0]["text"].as_str().unwrap();
        assert!(text.contains("tasmota-1A2B3C"), "{text}");
        assert!(
            text.contains("sends the device's sign-in there over plain HTTP"),
            "{text}"
        );
        // An address the person enters is told the same.
        let address = step["choices"][1]["text"].as_str().unwrap();
        assert!(address.contains("sign-in there over plain HTTP"), "{address}");
        let form = serde_json::to_value(new_address_step(&inst)).unwrap();
        let form_text = form["text"].as_str().unwrap();
        assert!(
            form_text.contains("sends the device's sign-in to this address over plain HTTP")
                && form_text.ends_with("otherwise it keeps 192.168.1.30."),
            "{form_text}"
        );
        // Looked for and not found elsewhere: said so, and not offered.
        let step = serde_json::to_value(unanswered_step(&inst, None, Some("tasmota-1A2B3C"), false)).unwrap();
        assert_eq!(step["choices"][0]["id"], "address");
        assert!(
            step["text"]
                .as_str()
                .unwrap()
                .contains("did not find it at another address")
        );
        // A secure connection that failed is said as it is.
        let step = serde_json::to_value(unanswered_step(&inst, None, None, true)).unwrap();
        assert_eq!(step["title"], "The device's secure connection failed");
        assert!(
            step["text"]
                .as_str()
                .unwrap()
                .contains("answered, but its secure connection failed. Nothing was sent to it."),
            "{step}"
        );
    }

    /// The example without its match, at a port of the tests: added by its
    /// address, with no search first.
    fn by_address(port: u16) -> String {
        let mut out = String::new();
        for line in EXAMPLE.lines() {
            if line == "match:" || line.starts_with("  - {mdns_service") {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        out.replace("https://{host}:8443", &format!("https://{{host}}:{port}"))
    }

    /// Adds the plug at `host` through the add conversation's list; its id.
    async fn add_at(r: &mut Run, host: &str) -> String {
        let list = r.start("add", None);
        let flow = list["flow_id"].as_str().unwrap().to_owned();
        let form = r.answer(&flow, json!({"choice": "example.https_plug"})).await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let done = r.answer(&flow, json!({"host": host, "api_key": KEY})).await;
        assert_eq!(done["step"]["kind"], "done", "{done}");
        let stored = r.stored();
        let ids: Vec<&str> = stored["devices"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["settings"]["host"] == host)
            .map(|d| d["id"].as_str().unwrap())
            .collect();
        ids[0].to_owned()
    }

    /// "Try on a device" offers what the draft's match finds, and its
    /// report begins with it; nothing is stored, and the network is asked
    /// once.
    #[tokio::test(flavor = "current_thread")]
    async fn try_on_a_device_offers_what_the_draft_finds_and_says_so() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let announcer =
            Announcer::start("127.0.0.1:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        let mut r = run(finder(announcer.addr));
        let list = r.start("describe", None);
        let flow = list["flow_id"].as_str().unwrap().to_owned();
        let form = r.answer(&flow, json!({"choice": "new"})).await;
        assert_eq!(form["step"]["kind"], "form", "{form}");
        let draft = EXAMPLE.replace("https://{host}:8443", &format!("https://{{host}}:{port}"));
        let checked = r.answer(&flow, json!({"document": draft})).await;
        assert_eq!(
            checked["step"]["title"], "The description is correct",
            "{checked}"
        );
        let searching = r.answer(&flow, json!({"choice": "try"})).await;
        assert_eq!(searching["step"]["kind"], "progress", "{searching}");
        assert!(
            searching["step"].get("progress").is_none(),
            "a search says no number: {searching}"
        );
        let found = r.found().await;
        assert_eq!(announcer.questions(), 1);
        let choices = ids(&found);
        assert_eq!(choices.len(), 2, "{found}");
        assert!(choices[0].starts_with("fd_"), "{found}");
        assert_eq!(choices[1], "address");
        let summary = format!("The draft's match found on your network: 127.0.0.1 ({NAME}).");
        assert_eq!(found["step"]["text"], summary.as_str());
        let settings = r.answer(&flow, json!({"choice": choices[0]})).await;
        assert_eq!(settings["step"]["kind"], "form", "{settings}");
        assert_eq!(
            settings["step"]["form"]["properties"]["host"]["default"],
            "127.0.0.1"
        );
        assert!(plug.seen().is_empty(), "nothing is asked before the try");
        let report = r
            .answer(&flow, json!({"host": "127.0.0.1", "api_key": KEY}))
            .await;
        let text = report["step"]["text"].as_str().unwrap_or_default();
        assert!(text.starts_with(&summary), "{report}");
        assert!(!plug.seen().is_empty(), "the try read the plug");
        assert!(!r.dir.join("devices.json").exists(), "nothing is stored");
        assert_eq!(announcer.questions(), 1);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Twenty add conversations opened at once share the module's
    /// searches: the network is asked at most twice.
    #[tokio::test(flavor = "current_thread")]
    async fn twenty_add_conversations_ask_the_network_at_most_twice() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let announcer =
            Announcer::start("127.0.0.1:0", "_example-plug._tcp", NAME, port, &["model=EP1"]).await;
        let mut r = run(finder(announcer.addr));
        r.describe(port);
        let mut last = String::new();
        for _ in 0..20 {
            last = r.start("add", None)["flow_id"].as_str().unwrap().to_owned();
            r.m.prune_searches();
        }
        // The last one opened hears what was found.
        loop {
            let i = tokio::time::timeout(Duration::from_secs(10), r.internal.recv())
                .await
                .unwrap()
                .unwrap();
            let steps = match i {
                Internal::Found { seen } => r.m.searched(seen),
                other => {
                    r.handle(other);
                    Vec::new()
                }
            };
            if steps.iter().any(|s| s.flow_id == last) {
                break;
            }
        }
        assert!(announcer.questions() <= 2, "{} questions", announcer.questions());
        assert!(r.m.searches.running.is_none() && r.m.searches.waiting.is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Reconnect keeps a device's pace: after an answer 429 with
    /// Retry-After nothing is asked until the wait ends, and the found
    /// address of the choice it was made from comes back with Back. An
    /// address another device of the description holds is refused, and
    /// Reconnect by name passes over an instance its description does not
    /// match and an address another device holds.
    #[tokio::test(flavor = "current_thread")]
    async fn reconnect_keeps_the_pace_and_the_rules_of_an_address() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let other = Device::start(&format!("127.0.0.4:{port}"), &own, KEY).await;
        let mut r = run(finder(plug.addr));
        std::fs::write(r.dir.join("descriptions/plug.device.yaml"), by_address(port)).unwrap();
        r.m.start();
        let device = add_at(&mut r, "127.0.0.1").await;
        let second = add_at(&mut r, "127.0.0.4").await;
        let quiet = |r: &Run, d: &str| {
            r.m.devices[d]
                .reached
                .store(false, std::sync::atomic::Ordering::Relaxed)
        };

        // An address the other plug holds is refused.
        quiet(&r, &device);
        let start = r.start("reconnect", Some(&device));
        let flow = start["flow_id"].as_str().unwrap().to_owned();
        assert_eq!(ids(&start), ["address", "again", "stop"], "{start}");
        r.answer(&flow, json!({"choice": "address"})).await;
        let taken = r.answer(&flow, json!({"host": "127.0.0.4"})).await;
        assert_eq!(taken["step"]["kind"], "error", "{taken}");
        assert!(
            taken["step"]["text"]
                .as_str()
                .unwrap()
                .contains("Another device of this module is at that address already"),
            "{taken}"
        );

        // It answers 429 with Retry-After: the wait holds for Try again.
        plug.answer(Mode::TooMany(30));
        let start = r.start("reconnect", Some(&device));
        let flow = start["flow_id"].as_str().unwrap().to_owned();
        let asked = r.answer(&flow, json!({"choice": "again"})).await;
        let asked = r.settled(asked).await;
        assert_eq!(asked["step"]["kind"], "error", "{asked}");
        assert!(asked["step"]["text"].as_str().unwrap().contains("429"), "{asked}");
        let count = plug.seen().len();
        r.answer(&flow, json!({})).await;
        let again = r.answer(&flow, json!({"choice": "again"})).await;
        assert_eq!(again["step"]["kind"], "error", "{again}");
        assert!(
            again["step"]["text"]
                .as_str()
                .unwrap()
                .contains("is asked again in"),
            "{again}"
        );
        assert_eq!(plug.seen().len(), count, "nothing was sent while the wait holds");

        // Found under its name: an address another device holds, and an
        // instance its description does not match, are passed over; the
        // found address the choice holds comes back after the 429 refusal.
        if let Some(c) = r.m.store.devices.iter_mut().find(|d| d.id == device) {
            c.mdns_name = Some(NAME.to_owned());
        }
        let model = r.m.devices[&device].inst.model.clone();
        let heard = |ip: [u8; 4], model_txt: &str| find::Heard {
            ip: std::net::Ipv4Addr::from(ip),
            service: "_example-plug._tcp".into(),
            name: NAME.into(),
            port: Some(port),
            txt: [("model".to_owned(), model_txt.to_owned())].into(),
        };
        // The description without its match finds nothing: give the
        // device's model the example's match, as one added from a search.
        let with_match: Arc<desc::Model> = Arc::new(
            desc::parse(
                &EXAMPLE.replace("https://{host}:8443", &format!("https://{{host}}:{port}")),
                "descriptions/plug.device.yaml",
            )
            .unwrap()
            .unwrap(),
        );
        assert!(model.finds.is_empty());
        let looking = |r: &mut Run| {
            r.m.flows.open(Stage::Looking {
                device: device.clone(),
            })
        };
        let id = looking(&mut r);
        let seen = find::seen(
            std::slice::from_ref(&with_match),
            &[heard([127, 0, 0, 4], "EP1"), heard([127, 0, 0, 9], "EP2")],
        );
        assert_eq!(seen.len(), 1, "the description matches EP1 only");
        let swap = |r: &mut Run, m: &Arc<desc::Model>| {
            let d = r.m.devices.get_mut(&device).unwrap();
            d.inst = Arc::new(Instance {
                id: d.inst.id.clone(),
                model: m.clone(),
                settings: d.inst.settings.clone(),
                pin: d.inst.pin.clone(),
            });
        };
        swap(&mut r, &with_match);
        let step = serde_json::to_value(r.m.found(id, &seen).unwrap()).unwrap();
        assert_eq!(
            ids(&step),
            ["address", "again", "stop"],
            "the address another device holds is not offered: {step}"
        );
        // Where it is found, it shows its remembered certificate: offered,
        // once the handshake there showed it.
        let ninth = Device::start(&format!("127.0.0.9:{port}"), &own, KEY).await;
        let id = looking(&mut r);
        let seen = find::seen(std::slice::from_ref(&with_match), &[heard([127, 0, 0, 9], "EP1")]);
        assert!(
            r.m.found(id.clone(), &seen).is_none(),
            "the step follows the handshake"
        );
        let step = r.found().await;
        assert_eq!(ids(&step), ["found", "address", "again", "stop"], "{step}");
        assert!(ninth.seen().is_empty(), "a handshake alone");
        let refused = r.answer(&id, json!({"choice": "found"})).await;
        assert_eq!(refused["step"]["kind"], "error", "{refused}");
        let back = r.answer(&id, json!({})).await;
        assert_eq!(
            ids(&back),
            ["found", "address", "again", "stop"],
            "the found address is offered again: {back}"
        );
        drop(second);
        drop(other);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// A plug added by its address at 127.0.0.1, given the example's match
    /// and its announced name, as one added from a search, and quiet: what
    /// Reconnect looks for by its name. Its id and the run.
    async fn quiet_found_plug(port: u16, plug: &Device, text: Option<String>) -> (Run, String) {
        let mut r = run(finder(plug.addr));
        std::fs::write(r.dir.join("descriptions/plug.device.yaml"), by_address(port)).unwrap();
        r.m.start();
        let device = add_at(&mut r, "127.0.0.1").await;
        if let Some(c) = r.m.store.devices.iter_mut().find(|d| d.id == device) {
            c.mdns_name = Some(NAME.to_owned());
        }
        let text = text
            .unwrap_or_else(|| EXAMPLE.replace("https://{host}:8443", &format!("https://{{host}}:{port}")));
        let model = Arc::new(
            desc::parse(&text, "descriptions/plug.device.yaml")
                .unwrap()
                .unwrap(),
        );
        let d = r.m.devices.get_mut(&device).unwrap();
        d.inst = Arc::new(Instance {
            id: d.inst.id.clone(),
            model,
            settings: d.inst.settings.clone(),
            pin: d.inst.pin.clone(),
        });
        d.reached.store(false, std::sync::atomic::Ordering::Relaxed);
        (r, device)
    }

    /// What a search heard under the device's name at `ip`, as the device's
    /// own description reads it.
    fn heard_at(r: &Run, device: &str, port: u16, ips: &[[u8; 4]]) -> Vec<find::Seen> {
        let model = r.m.devices[device].inst.model.clone();
        let heard: Vec<find::Heard> = ips
            .iter()
            .map(|ip| find::Heard {
                ip: std::net::Ipv4Addr::from(*ip),
                service: "_example-plug._tcp".into(),
                name: NAME.into(),
                port: Some(port),
                txt: [("model".to_owned(), "EP1".to_owned())].into(),
            })
            .collect();
        find::seen(std::slice::from_ref(&model), &heard)
    }

    /// The race item 7 closes: at the address found under its name the
    /// handshake showed the remembered certificate, and when it is asked
    /// something shows another one. That address is not taken, the
    /// certificate's step does not follow, and nothing is sent there.
    #[tokio::test(flavor = "current_thread")]
    async fn a_found_address_that_shows_another_certificate_when_asked_is_not_taken() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let (mut r, device) = quiet_found_plug(port, &plug, None).await;
        let ninth = Device::start(&format!("127.0.0.9:{port}"), &own, KEY).await;
        // The handshake sees the remembered certificate; every one after it
        // another.
        ninth.show_after_next(&Identity::own(&["localhost"]));
        let id = r.m.flows.open(Stage::Looking {
            device: device.clone(),
        });
        let seen = heard_at(&r, &device, port, &[[127, 0, 0, 9]]);
        assert!(
            r.m.found(id.clone(), &seen).is_none(),
            "the step follows the handshake"
        );
        let offer = r.found().await;
        assert_eq!(ids(&offer), ["found", "address", "again", "stop"], "{offer}");
        let step = r.answer(&id, json!({"choice": "found"})).await;
        let step = r.settled(step).await;
        assert_eq!(step["step"]["kind"], "error", "{step}");
        assert_eq!(
            step["step"]["title"], "Another certificate at that address",
            "{step}"
        );
        assert!(
            matches!(
                r.m.flows.get_mut(&id).map(|f| &f.stage),
                Some(Stage::Failed(back)) if matches!(back.as_ref(), Stage::Unanswered { found: None, .. })
            ),
            "back to the step without that address, never the certificate's"
        );
        let back = r.answer(&id, json!({})).await;
        assert_eq!(
            ids(&back),
            ["address", "again", "stop"],
            "not offered again: {back}"
        );
        assert_ne!(back["step"]["title"], "Another certificate at the new address");
        assert!(ninth.seen().is_empty(), "nothing was sent there");
        assert_eq!(r.stored()["devices"][0]["settings"]["host"], "127.0.0.1");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// At most four handshakes: a fifth address found under the name is
    /// not even connected to, though it shows the remembered certificate.
    #[tokio::test(flavor = "current_thread")]
    async fn reconnect_completes_at_most_four_handshakes() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let (mut r, device) = quiet_found_plug(port, &plug, None).await;
        let other = Identity::own(&["localhost"]);
        let mut others = Vec::new();
        for last in 5..=8u8 {
            others.push(Device::start(&format!("127.0.0.{last}:{port}"), &other, KEY).await);
        }
        let fifth = Device::start(&format!("127.0.0.9:{port}"), &own, KEY).await;
        let id = r.m.flows.open(Stage::Looking {
            device: device.clone(),
        });
        let ips = [
            [127, 0, 0, 5],
            [127, 0, 0, 6],
            [127, 0, 0, 7],
            [127, 0, 0, 8],
            [127, 0, 0, 9],
        ];
        let seen = heard_at(&r, &device, port, &ips);
        assert!(r.m.found(id.clone(), &seen).is_none());
        let offer = r.found().await;
        assert_eq!(ids(&offer), ["address", "again", "stop"], "{offer}");
        assert_eq!(limits::RECONNECT_HANDSHAKES, 4);
        for o in &others {
            assert_eq!(o.state.connections.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert!(o.seen().is_empty(), "a handshake alone");
        }
        assert_eq!(
            fifth.state.connections.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the fifth gets no connection"
        );
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// The handshakes run together within the handshake's limit: one that
    /// accepts and never finishes TLS does not hold the offer of the one
    /// that shows the remembered certificate past it.
    #[tokio::test(flavor = "current_thread")]
    async fn reconnect_handshakes_end_within_the_limit() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let (mut r, device) = quiet_found_plug(port, &plug, None).await;
        let stalls = Device::start(&format!("127.0.0.5:{port}"), &own, KEY).await;
        stalls.answer(Mode::Silent);
        let good = Device::start(&format!("127.0.0.6:{port}"), &own, KEY).await;
        let id = r.m.flows.open(Stage::Looking {
            device: device.clone(),
        });
        let seen = heard_at(&r, &device, port, &[[127, 0, 0, 5], [127, 0, 0, 6]]);
        let began = std::time::Instant::now();
        assert!(r.m.found(id.clone(), &seen).is_none());
        let offer = r.found().await;
        let took = began.elapsed();
        assert!(
            took < limits::CONNECT + Duration::from_millis(1500),
            "within the handshake's limit: {took:?}"
        );
        assert_eq!(ids(&offer), ["found", "address", "again", "stop"], "{offer}");
        assert_eq!(
            offer["step"]["choices"][0]["title"],
            format!("Use 127.0.0.6:{port}")
        );
        assert!(good.seen().is_empty() && stalls.seen().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// The text and the check key on the same thing. A device whose
    /// description now says https:// with no certificate remembered, or
    /// http:// with one, is not offered a found address under a sentence
    /// about its certificate, nor told nothing was found: Reconnect asks
    /// the person to confirm the change first, and no handshake is made.
    #[tokio::test(flavor = "current_thread")]
    async fn a_found_address_is_not_offered_while_the_description_and_the_certificate_disagree() {
        let own = Identity::own(&["localhost"]);
        let plug = Device::start("127.0.0.1:0", &own, KEY).await;
        let port = plug.addr.port();
        let there = Device::start(&format!("127.0.0.9:{port}"), &own, KEY).await;

        // HTTPS, and no certificate remembered.
        let (mut r, device) = quiet_found_plug(port, &plug, None).await;
        {
            let d = r.m.devices.get_mut(&device).unwrap();
            d.inst = Arc::new(Instance {
                id: d.inst.id.clone(),
                model: d.inst.model.clone(),
                settings: d.inst.settings.clone(),
                pin: None,
            });
        }
        let id = r.m.flows.open(Stage::Looking {
            device: device.clone(),
        });
        let seen = heard_at(&r, &device, port, &[[127, 0, 0, 9]]);
        let step = serde_json::to_value(r.m.found(id.clone(), &seen).unwrap()).unwrap();
        assert_eq!(
            step["step"]["title"], "The device is now reached over HTTPS",
            "{step}"
        );
        assert!(!ids(&step).contains(&"found".to_owned()), "{step}");
        let started = serde_json::to_value(r.m.setup_start("reconnect", Some(&device)).unwrap()).unwrap();
        assert_eq!(
            started["step"]["title"], "The device is now reached over HTTPS",
            "{started}"
        );
        let _ = std::fs::remove_dir_all(&r.dir);

        // Plain HTTP, and a certificate remembered.
        let plain = EXAMPLE.replace("https://{host}:8443", &format!("http://{{host}}:{port}"));
        let (mut r, device) = quiet_found_plug(port, &plug, Some(plain)).await;
        let id = r.m.flows.open(Stage::Looking {
            device: device.clone(),
        });
        let seen = heard_at(&r, &device, port, &[[127, 0, 0, 9]]);
        let step = serde_json::to_value(r.m.found(id.clone(), &seen).unwrap()).unwrap();
        assert_eq!(
            step["step"]["title"], "The device is no longer reached over HTTPS",
            "{step}"
        );
        assert!(!ids(&step).contains(&"found".to_owned()), "{step}");
        let text = step["step"]["text"].as_str().unwrap_or_default();
        assert!(!text.contains("did not find it"), "{text}");
        assert_eq!(
            there.state.connections.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no handshake"
        );
        assert!(there.seen().is_empty());

        // The sentence about the certificate stands only with one.
        let inst = Instance {
            id: "dev_t".into(),
            model: r.m.devices[&device].inst.model.clone(),
            settings: [("host".to_string(), Value::from("127.0.0.1"))].into(),
            pin: None,
        };
        let https = EXAMPLE.replace("https://{host}:8443", &format!("https://{{host}}:{port}"));
        let inst = Instance {
            model: Arc::new(desc::parse(&https, "t").unwrap().unwrap()),
            ..inst
        };
        let found: Settings = [("host".to_string(), Value::from("127.0.0.9"))].into();
        let step = serde_json::to_value(unanswered_step(&inst, Some(&found), Some(NAME), false)).unwrap();
        let text = step["choices"][0]["text"].as_str().unwrap();
        assert!(!text.contains("remembered certificate"), "{text}");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn the_health_names_the_service_types_past_sixteen() {
        let mut r = run(find::Finder::default());
        for i in 0..18 {
            let text = EXAMPLE
                .replace("example.https_plug", &format!("example.plug_{i:02}"))
                .replace("_example-plug._tcp", &format!("_plug-{i:02}._tcp"));
            std::fs::write(r.dir.join(format!("descriptions/p{i:02}.device.yaml")), text).unwrap();
        }
        r.m.start();
        let problems = r.m.problems();
        assert!(
            problems
                .iter()
                .any(|p| p.ends_with("so these are not looked for: _plug-16._tcp, _plug-17._tcp")),
            "{problems:?}"
        );
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
