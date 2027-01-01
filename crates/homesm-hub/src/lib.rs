//! homesm-hub: the hub's own hardware (id `hub`) (`docs/modules/hub.md`).
//!
//! - **Infrared:** the hub learns the buttons of a remote and sends them,
//!   and reports when it sees the remote send one. Each thing taught to the
//!   hub (a TV, an air conditioner) is a device with one part per learned
//!   button, capability `infrared`. Presses are read from the receiver as
//!   raw timings; the common protocols are decoded so that a code is
//!   recognised by its meaning, other codes by their timings.
//! - **The light ring and the buzzer,** through the hub's own ESPHome
//!   firmware, which owns them (`rtos`).
//! - **The buttons,** from the kernel's key events (`buttons`).
//!
//! The last three are each off until the person turns them on in the
//! set-up flow `hardware`; while one is off, the module opens nothing of it.

#[cfg(test)]
mod broken_tests;
mod buttons;
mod codes;
mod hardware;
mod ir;
mod rtos;
mod sms;
mod store;
mod tones;

/// The PDU codec of text messages, for the tests' fake modem.
#[doc(hidden)]
pub use sms::pdu;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Availability, Choice, CommandParams, Device, Health, HealthState, Identifier, ModuleInfo, OpState,
    Operation, Part, PartCapability, RpcError, SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step,
    code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::codes::Code;
use crate::hardware::Switches;
use crate::ir::Sample;
use crate::rtos::{Rtos, ToRtos, Wanted};
use crate::store::{Button, IrDevice, Store};

/// The device of the hub's buttons.
pub(crate) const BUTTONS_DEVICE: &str = "buttons";
/// Notes from the module's own tasks, at most this many waiting.
const NOTES: usize = 32;

/// What the module's tasks tell it.
pub(crate) enum Note {
    /// The buttons can be read (`Ok`), or why not.
    Buttons(Result<(), String>),
    Rtos(rtos::FromRtos),
    /// The hub's ESPHome firmware and the modem were tried for the set-up flow.
    Probed(Box<Probed>),
    /// The modem's task.
    Sms(sms::modem::FromModem),
}

pub(crate) struct Probed {
    flow_id: String,
    want: Switches,
    /// The firmware, when the ring or the buzzer is to be on.
    rtos: Option<Result<rtos::Found, String>>,
    /// The modem, when text messages are to be turned on (or its PIN was given).
    sms: Option<Result<sms::modem::Probed, sms::modem::ProbeFailed>>,
    reply: Reply<SetupStep>,
}

/// A text that begins with a capital letter.
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Timings in one stored code, at most.
pub const MAX_RAW: usize = 1024;
/// Timings in one press, at most; a longer press is cut.
const MAX_PRESS: usize = 4096;
const MAX_DEVICES: usize = 64;
const MAX_BUTTONS: usize = 100;
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long learning waits for a press, and checking the receiver.
const LISTEN: Duration = Duration::from_secs(30);
const CHECK: Duration = Duration::from_secs(20);
/// A press has ended after this long without anything from the receiver.
const QUIET: Duration = Duration::from_millis(110);
/// After the hub sent, what the receiver sees is the hub itself.
const DEAF_AFTER_SEND: Duration = Duration::from_millis(300);
/// Sends waiting for the transmitter, at most.
const SEND_QUEUE: usize = 16;
const CAPABILITY: &str = "infrared";

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("hub", "Hub hardware", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("learn", "Learn a remote's buttons")
                .purpose(purpose::ADD)
                .connects(connects::INFRARED),
            SetupFlow::new("check", "Check the infrared receiver").connects(connects::INFRARED),
            SetupFlow::new("forget", "Forget a learned button").connects(connects::INFRARED),
            SetupFlow::new("hardware", "Choose the light ring, buzzer, buttons and modem")
                .purpose(purpose::ADD)
                .connects(connects::HOME),
            SetupFlow::new("sms", "Add a phone number for text messages")
                .purpose(purpose::ADD)
                .connects(connects::SERVICE),
        ])
        .connects(&[connects::INFRARED, connects::SERVICE, connects::HOME])
        .brands(&["SMLIGHT", "SMHUB"])
}

/// Where the rest of the hardware is: the hub's ESPHome firmware
/// (`--esphome <address:port>`, else 127.0.0.1:6053) and the buttons' key
/// events (`--buttons <device>`, else the `gpio-keys` device) and the LTE
/// modem's AT port (`--modem <port>`, else the one found on USB).
#[derive(Debug, Clone, PartialEq)]
struct Places {
    esphome: String,
    buttons: Option<PathBuf>,
    modem: Option<PathBuf>,
}

fn places(rest: &[String]) -> Places {
    let arg = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1));
    Places {
        esphome: arg("--esphome")
            .cloned()
            .unwrap_or_else(|| rtos::DEFAULT_ADDR.to_owned()),
        buttons: arg("--buttons").map(PathBuf::from),
        modem: arg("--modem").map(PathBuf::from),
    }
}

/// Where the infrared is: found by itself, given with `--ir-receiver` and
/// `--ir-transmitter`, or simulated (`--fake-ir`, or `HOMESM_HUB_FAKE_IR=1`)
/// on a machine without it.
fn options(rest: &[String]) -> (bool, ir::Found) {
    let arg = |name: &str| {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1))
            .map(PathBuf::from)
    };
    let fake =
        rest.iter().any(|a| a == "--fake-ir") || std::env::var("HOMESM_HUB_FAKE_IR").is_ok_and(|v| v == "1");
    let mut found = if fake { ir::Found::default() } else { ir::find() };
    if let Some(p) = arg("--ir-receiver") {
        found.receiver = Some(p);
    }
    if let Some(p) = arg("--ir-transmitter") {
        found.transmitter = Some(p);
    }
    (fake, found)
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("hub");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (fake, found) = options(&args.rest);
    let at = places(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, fake, found, at);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// Something to send, one after the other.
struct Job {
    op: Option<String>,
    frame: Vec<u32>,
    /// Frames in all, and the time from the start of one to the next.
    times: u32,
    period_us: u32,
    deadline: Option<Instant>,
    what: String,
}

#[derive(Debug, Clone)]
enum Target {
    Existing(String),
    New { kind: String, name: String },
}

#[derive(Debug, Clone)]
enum FlowState {
    PickDevice,
    Kind,
    Name {
        kind: String,
    },
    Button {
        target: Target,
    },
    Listening {
        target: Target,
        label: String,
    },
    Learned {
        device: String,
        button: String,
        from_pronto: bool,
    },
    Checking,
    ForgetDevice,
    ForgetButton {
        device: String,
    },
    /// Which of the light ring, the buzzer, the buttons and text messages are on.
    Hardware,
    /// A phone number for text messages.
    SmsNumber,
    /// Its first text message is being sent.
    SmsSending {
        number: String,
        name: Option<String>,
        ring: bool,
    },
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
    fake: bool,
    receiver: Result<String, String>,
    transmitter: Result<Option<PathBuf>, String>,
    samples_tx: mpsc::Sender<Sample>,
    samples_rx: mpsc::Receiver<Sample>,
    press: Vec<u32>,
    last_sample: Instant,
    deaf_until: Arc<Mutex<Instant>>,
    send_tx: mpsc::Sender<Job>,
    send_rx: Option<mpsc::Receiver<Job>>,
    flows: HashMap<String, Flow>,
    /// The conversation the receiver's next press goes to, and until when.
    listen: Option<(String, Instant)>,
    /// Names given in set-up, until the core has them (never written).
    names: HashMap<String, String>,
    fake_presses: u32,
    /// The light ring, the buzzer and the buttons: their switches, where
    /// they are, the tasks that serve them, and why one cannot be used.
    hw: Switches,
    hw_broken: Option<String>,
    places: Places,
    notes_tx: mpsc::Sender<Note>,
    notes_rx: mpsc::Receiver<Note>,
    rtos: Option<(mpsc::Sender<ToRtos>, tokio::task::JoinHandle<()>)>,
    rtos_problem: Option<String>,
    buttons: Option<tokio::task::JoinHandle<()>>,
    buttons_found: Vec<&'static buttons::Button>,
    buttons_problem: Option<String>,
    /// Text messages through the LTE modem.
    sms: sms::State,
}

fn kind_title(kind: &str) -> &'static str {
    match kind {
        "tv" => "TV",
        "air_conditioner" => "Air conditioner",
        "fan" => "Fan",
        "light" => "Light",
        "speaker" => "Speaker",
        "media_player" => "Media player",
        _ => "Remote-controlled device",
    }
}

const KINDS: &[(&str, &str)] = &[
    ("tv", "TV"),
    ("air_conditioner", "Air conditioner"),
    ("fan", "Fan"),
    ("light", "Light"),
    ("speaker", "Speaker or sound system"),
    ("media_player", "Media player or TV box"),
    ("other", "Something else"),
];

/// A step that waits for something without a measure of how far it is
/// (a press): the person sees that it is working, not a percentage.
fn waiting(title: impl Into<String>, text: Option<String>) -> Step {
    let mut s = Step::progress(title, text, 0.0);
    s.progress = None;
    s
}

/// The id a person picked: `{"choice": id}`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

fn text(input: &serde_json::Map<String, Value>, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// The devices and buttons a press is, by code or by timings.
fn matches(store: &Store, press: &[u32]) -> Vec<(String, String)> {
    let code = codes::decode_press(press);
    let mut out = Vec::new();
    for d in &store.devices {
        for b in &d.buttons {
            let hit = match (&b.code, &code) {
                (Some(a), Some(c)) => a == c,
                (None, _) => codes::raw_match(&b.raw, press),
                (Some(_), None) => false,
            };
            if hit {
                out.push((d.id.clone(), b.id.clone()));
            }
        }
    }
    out
}

/// A press in words.
fn seen_words(code: Option<&Code>, press: &[u32]) -> String {
    match code {
        Some(c) => {
            let d = codes::describe(c);
            let article = if d.starts_with(['N', 'R']) { "an" } else { "a" };
            format!("{article} {d}")
        }
        None => format!("a code of {} timings, not one of the common kinds", press.len()),
    }
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, fake: bool, found: ir::Found, places: Places) -> Module {
        let sms = sms::State::new(&dir);
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (hw, hw_broken) = match hardware::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Switches::default(), Some(e)),
        };
        let (notes_tx, notes_rx) = mpsc::channel(NOTES);
        let (samples_tx, samples_rx) = mpsc::channel(1024);
        let (send_tx, send_rx) = mpsc::channel(SEND_QUEUE);
        let receiver = if fake {
            Ok("simulated".to_owned())
        } else {
            match &found.receiver {
                None => Err("this machine has no infrared receiver".to_owned()),
                Some(p) => ir::start_receiver(p, samples_tx.clone()).map(|()| p.display().to_string()),
            }
        };
        let transmitter = if fake {
            Ok(None)
        } else {
            match &found.transmitter {
                None => Err("this machine has no infrared transmitter".to_owned()),
                Some(p) => ir::check_transmitter(p).map(|()| Some(p.clone())),
            }
        };
        Module {
            notifier,
            dir,
            store,
            broken,
            fake,
            receiver,
            transmitter,
            samples_tx,
            samples_rx,
            press: Vec::new(),
            last_sample: Instant::now(),
            deaf_until: Arc::new(Mutex::new(Instant::now())),
            send_tx,
            send_rx: Some(send_rx),
            flows: HashMap::new(),
            listen: None,
            names: HashMap::new(),
            fake_presses: 0,
            hw,
            hw_broken,
            places,
            notes_tx,
            notes_rx,
            rtos: None,
            rtos_problem: None,
            buttons: None,
            buttons_found: Vec::new(),
            buttons_problem: None,
            sms,
        }
    }

    fn start(&mut self) {
        if let Some(rx) = self.send_rx.take() {
            let tx = self.transmitter.clone().ok().flatten();
            tokio::spawn(sender(rx, tx, self.notifier.clone(), self.deaf_until.clone()));
        }
        for d in self.store.devices.clone() {
            self.announce(&d);
        }
        tracing::info!(
            "infrared: receiver {}, transmitter {}; {} devices",
            match &self.receiver {
                Ok(p) => p.clone(),
                Err(e) => e.clone(),
            },
            match &self.transmitter {
                Ok(Some(p)) => p.display().to_string(),
                Ok(None) => "simulated".into(),
                Err(e) => e.clone(),
            },
            self.store.devices.len()
        );
        let off = Switches::default();
        self.apply(&off);
        self.notifier.health(self.health());
    }

    /// The names of the pieces turned on, in words: "the light ring and the buttons".
    fn turned_on(s: &Switches) -> Option<String> {
        let mut on = Vec::new();
        if s.light {
            on.push("the light ring");
        }
        if s.buzzer {
            on.push("the buzzer");
        }
        if s.buttons {
            on.push("the buttons");
        }
        if s.sms {
            on.push("text messages");
        }
        match on.as_slice() {
            [] => None,
            [one] => Some((*one).to_owned()),
            [first @ .., last] => Some(format!("{} and {last}", first.join(", "))),
        }
    }

    fn health(&self) -> Health {
        let mut problems = Vec::new();
        if let Some(b) = &self.broken {
            problems.push(format!("{b}; fix or remove the file, then restart the module"));
        }
        if let Some(b) = &self.hw_broken {
            problems.push(format!("{b}; fix or remove the file, then restart the module"));
        }
        if let Err(e) = &self.receiver {
            problems.push(format!("The receiver: {e}."));
        }
        if let Err(e) = &self.transmitter {
            problems.push(format!("The transmitter: {e}."));
        }
        if let Some(e) = &self.rtos_problem
            && (self.hw.light || self.hw.buzzer)
        {
            let which = Self::turned_on(&Switches {
                buttons: false,
                sms: false,
                ..self.hw.clone()
            })
            .unwrap_or_default();
            problems.push(format!("{}: {e}.", sentence(&which)));
        }
        if let Some(e) = &self.buttons_problem
            && self.hw.buttons
        {
            problems.push(format!("The buttons: {e}."));
        }
        let sms = self.sms_health();
        if let Some(Err(e)) = &sms {
            problems.push(format!("Text messages: {e}."));
        }
        if problems.is_empty() {
            let mut detail = if self.fake {
                "Simulated infrared: learning gets made-up presses, and nothing is sent.".to_owned()
            } else {
                "Infrared receiver and transmitter ready.".to_owned()
            };
            if let Some(on) = Self::turned_on(&Switches {
                sms: false,
                ..self.hw.clone()
            }) {
                let n = [self.hw.light, self.hw.buzzer, self.hw.buttons]
                    .iter()
                    .filter(|x| **x)
                    .count();
                let verb = if n == 1 { "is" } else { "are" };
                detail = format!("{detail} {} {verb} ready.", sentence(&on));
            }
            if let Some(Ok(on)) = sms {
                detail = format!("{detail} Text messages are ready, {on}.");
            }
            Health::ok().detail(detail)
        } else {
            Health::new(HealthState::Degraded).detail(problems.join(" "))
        }
    }

    fn can_send(&self) -> Result<(), String> {
        self.transmitter.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    // ------------------------------------------------------------ the light ring, buzzer, buttons

    fn save_hw(&self) {
        if self.hw_broken.is_some() {
            return;
        }
        if let Err(e) = hardware::save(&self.dir, &self.hw) {
            tracing::warn!("writing {} failed: {e}", hardware::FILE);
        }
    }

    fn key(s: &Switches) -> [u8; 32] {
        s.key
            .as_deref()
            .and_then(hardware::parse_key)
            .unwrap_or(rtos::FACTORY_KEY)
    }

    /// Starts and stops what the switches say, after they were `old`. A
    /// piece turned off is closed and its device goes.
    fn apply(&mut self, old: &Switches) {
        let new = self.hw.clone();
        let rtos_changed =
            (old.light, old.buzzer, Self::key(old)) != (new.light, new.buzzer, Self::key(&new));
        if rtos_changed {
            if let Some((_, task)) = self.rtos.take() {
                task.abort();
            }
            self.rtos_problem = None;
            if old.light && !new.light {
                self.notifier.removed(rtos::LIGHT_DEVICE);
            }
            if old.buzzer && !new.buzzer {
                self.notifier.removed(rtos::BUZZER_DEVICE);
            }
            if new.light || new.buzzer {
                let (tx, rx) = mpsc::channel(rtos::QUEUE);
                let r = Rtos::new(
                    self.notifier.clone(),
                    self.places.esphome.clone(),
                    Self::key(&new),
                    Wanted {
                        light: new.light,
                        buzzer: new.buzzer,
                    },
                    new.effects.clone(),
                    self.notes_tx.clone(),
                );
                self.rtos = Some((tx, tokio::spawn(r.run(rx))));
            }
        }
        if old.buttons != new.buttons {
            if let Some(task) = self.buttons.take() {
                task.abort();
            }
            self.buttons_problem = None;
            if old.buttons && !new.buttons {
                self.notifier.removed(BUTTONS_DEVICE);
            }
            if new.buttons {
                self.start_buttons();
            }
        }
        self.sms_apply(old.sms, old.pin != new.pin);
    }

    fn buttons_device(&self, online: bool) -> Device {
        let mut d = rtos::hub_device(
            BUTTONS_DEVICE,
            "SMHUB buttons",
            "remote",
            "Hub buttons",
            online,
            "",
            "",
            Vec::new(),
        );
        d.parts = self
            .buttons_found
            .iter()
            .map(|b| {
                Part::new(
                    b.part,
                    vec![PartCapability::new("button").with_features(&["long_press"])],
                )
                .label(b.label)
            })
            .collect();
        d
    }

    /// The buttons' device: given, or the `gpio-keys` device found.
    fn find_buttons(&self) -> Result<buttons::Found, String> {
        let found = match &self.places.buttons {
            Some(p) => buttons::Found {
                path: p.clone(),
                buttons: buttons::BUTTONS.iter().collect(),
            },
            None => buttons::find()
                .ok_or("this machine has no buttons that the kernel reports (no gpio-keys device)")?,
        };
        if found.buttons.is_empty() {
            return Err(format!("{} has none of the hub's buttons", found.path.display()));
        }
        Ok(found)
    }

    fn start_buttons(&mut self) {
        match self.find_buttons() {
            Ok(f) => {
                self.buttons_found = f.buttons.clone();
                self.notifier.device(self.buttons_device(false));
                self.buttons = Some(tokio::spawn(buttons::run(
                    f.path,
                    f.buttons,
                    self.notifier.clone(),
                    self.notes_tx.clone(),
                )));
            }
            Err(e) => {
                tracing::warn!("buttons: {e}");
                self.buttons_problem = Some(e);
            }
        }
    }

    fn on_note(&mut self, n: Note) {
        match n {
            Note::Buttons(r) => {
                if !self.hw.buttons {
                    return;
                }
                if let Err(e) = &r {
                    tracing::warn!("buttons: {e}");
                }
                if !self.buttons_found.is_empty() {
                    self.notifier.device(self.buttons_device(r.is_ok()));
                }
                self.buttons_problem = r.err();
            }
            Note::Rtos(rtos::FromRtos::Status(s)) => self.rtos_problem = s,
            Note::Rtos(rtos::FromRtos::Effects(e)) => {
                self.hw.effects = e;
                self.save_hw();
            }
            Note::Probed(p) => self.probed(*p),
            Note::Sms(n) => self.sms_note(n),
        }
        self.notifier.health(self.health());
    }

    /// The switches' form, showing `shown` (what is on, or what the person
    /// just chose when the form comes back with a note), with a field for
    /// the SIM's PIN when the SIM asked for it.
    fn hardware_step(note: Option<&str>, shown: &Switches, ask_pin: bool) -> Step {
        let text = note.map(sentence).unwrap_or_else(|| {
            "Each is off until you turn it on; while it is off, HomeSM leaves it to the hub's own software.".into()
        });
        let mut form = json!({
            "type": "object",
            "order": ["light", "buzzer", "buttons", "sms", "key"],
            "properties": {
                "light": {
                    "type": "boolean", "title": "Light ring", "default": shown.light,
                    "description": "The ring of 12 lights, through the hub's own ESPHome firmware. The hub's own software and Home Assistant can still change it."
                },
                "buzzer": {
                    "type": "boolean", "title": "Buzzer", "default": shown.buzzer,
                    "description": "A chime, a doorbell, beeps and an alarm for rules, through the hub's own ESPHome firmware."
                },
                "buttons": {
                    "type": "boolean", "title": "Buttons", "default": shown.buttons,
                    "description": "Presses of the hub's two buttons, for rules. Holding the factory reset button for 10 seconds still resets the hub."
                },
                "sms": {
                    "type": "boolean", "title": "Text messages through the LTE modem", "default": shown.sms,
                    "description": "Notifications as text messages (SMS) to phone numbers you add, also while the internet is down, through the modem inside the hub and its SIM. The modem must be on (the hub's own LTE page); its internet connection stays the hub's."
                },
                "key": {
                    "type": "string", "title": "The hub's ESPHome key", "format": "password", "maxLength": 64,
                    "description": "Only if the key was changed on the hub's ESPHome page; leave it empty otherwise."
                }
            }
        });
        if ask_pin {
            form["order"] = json!(["light", "buzzer", "buttons", "sms", "pin", "key"]);
            form["properties"]["pin"] = json!({
                "type": "string", "title": "The SIM's PIN", "format": "password", "minLength": 4, "maxLength": 8,
                "pattern": "^[0-9]{4,8}$",
                "description": "4 to 8 digits. It is entered once; after three wrong PINs a SIM locks itself."
            });
        }
        Step::form(
            "The hub's light ring, buzzer, buttons and modem",
            Some(text),
            form,
        )
    }

    /// The answer to the switches: checked; the firmware tried when the ring
    /// or the buzzer is to be on, and the modem when text messages are to
    /// be turned on or the SIM's PIN was given, side by side; then kept.
    fn hardware_answer(
        &mut self,
        flow_id: String,
        input: &serde_json::Map<String, Value>,
        reply: Reply<SetupStep>,
    ) {
        let on = |k: &str| input.get(k).and_then(Value::as_bool).unwrap_or(false);
        let mut want = Switches {
            light: on("light"),
            buzzer: on("buzzer"),
            buttons: on("buttons"),
            sms: on("sms"),
            ..self.hw.clone()
        };
        let key = text(input, "key");
        if !key.is_empty() {
            if hardware::parse_key(&key).is_none() {
                let step = Self::hardware_step(
                    Some("The key is 32 bytes in base64, 44 characters, as the hub's ESPHome page shows it."),
                    &want,
                    false,
                );
                let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
                return;
            }
            want.key = Some(key);
        }
        let pin = text(input, "pin");
        if !pin.is_empty() && (!(4..=8).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit())) {
            let step = Self::hardware_step(Some("A SIM's PIN is 4 to 8 digits."), &want, true);
            let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
            return;
        }
        if !want.sms {
            want.pin = None;
        }
        if want.buttons
            && let Err(e) = self.find_buttons().and_then(|f| {
                std::fs::File::open(&f.path)
                    .map(drop)
                    .map_err(|e| buttons::explain(&f.path, &e))
            })
        {
            let step = Self::hardware_step(Some(&format!("The buttons cannot be read: {e}.")), &want, false);
            let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
            return;
        }
        let try_rtos = want.light || want.buzzer;
        // A PIN is taken only while the SIM asks for one.
        let try_sms = want.sms && (!self.hw.sms || (!pin.is_empty() && self.sms_needs_pin()));
        if !try_rtos && !try_sms {
            self.finish_hardware(flow_id, want, reply);
            return;
        }
        if try_sms {
            // The modem's port is the probe's alone while it runs.
            self.sms_pause();
            if !pin.is_empty() {
                want.pin = Some(pin);
            }
        }
        let (addr, key, tx) = (
            self.places.esphome.clone(),
            Self::key(&want),
            self.notes_tx.clone(),
        );
        let config = sms::modem::Config {
            pin: want.pin.clone(),
            ..self.sms_config()
        };
        tokio::spawn(async move {
            let firmware = async {
                if try_rtos {
                    Some(rtos::probe(&addr, key).await)
                } else {
                    None
                }
            };
            let modem = async {
                if try_sms {
                    Some(sms::modem::probe(&config, config.pin.as_deref()).await)
                } else {
                    None
                }
            };
            let (rtos, sms) = tokio::join!(firmware, modem);
            let _ = tx
                .send(Note::Probed(Box::new(Probed {
                    flow_id,
                    want,
                    rtos,
                    sms,
                    reply,
                })))
                .await;
        });
    }

    fn probed(&mut self, p: Probed) {
        let Probed {
            flow_id,
            mut want,
            rtos,
            sms,
            reply,
        } = p;
        if let Some(Err(failed)) = &sms {
            use sms::modem::{ProbeFailed, Sim};
            want.pin = None;
            let (note, ask_pin) = match failed {
                ProbeFailed::Sim(Sim::NeedsPin) => ("The SIM asks for its PIN: give it below.".to_owned(), true),
                ProbeFailed::Sim(Sim::PinRefused) => (
                    "The SIM did not take that PIN. Check it: after three wrong PINs a SIM locks itself and needs its PUK.".to_owned(),
                    true,
                ),
                other => (format!("Text messages cannot be turned on: {}.", other.words()), false),
            };
            let step = Self::hardware_step(Some(&note), &want, ask_pin);
            let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
            self.sms_resume();
            return;
        }
        let problem = match &rtos {
            Some(Ok(found)) => rtos::missing(
                found,
                Wanted {
                    light: want.light,
                    buzzer: want.buzzer,
                },
            ),
            Some(Err(e)) => Some(e.clone()),
            None => None,
        };
        if let Some(why) = problem {
            let step = Self::hardware_step(Some(&format!("{why}.")), &want, false);
            let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
            self.sms_resume();
            return;
        }
        self.finish_hardware(flow_id, want, reply);
    }

    fn finish_hardware(&mut self, flow_id: String, want: Switches, reply: Reply<SetupStep>) {
        self.flows.remove(&flow_id);
        let old = std::mem::replace(&mut self.hw, want);
        self.save_hw();
        self.apply(&old);
        self.sms_resume();
        self.notifier.health(self.health());
        tracing::info!(
            "hub hardware: light ring {}, buzzer {}, buttons {}, text messages {}",
            self.hw.light,
            self.hw.buzzer,
            self.hw.buttons,
            self.hw.sms
        );
        let step = match Self::turned_on(&self.hw) {
            Some(on) => Step::done(
                format!("{} on", sentence(&on)),
                Some(if self.hw.sms && !old.sms {
                    "They are on the Devices page. Add the phone numbers that get text messages with \"Add a phone number for text messages\".".into()
                } else {
                    "They are on the Devices page, for rules and for the home screen.".into()
                }),
            ),
            None => Step::done(
                "Nothing turned on",
                Some(
                    "HomeSM leaves the light ring, the buzzer, the buttons and the modem to the hub's own software."
                        .into(),
                ),
            ),
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }

    /// A command to the light ring or the buzzer goes to their task.
    fn to_rtos(&self, params: CommandParams, reply: Reply<()>) {
        let Some((tx, _)) = &self.rtos else {
            let _ = reply.send(Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("{} is turned off", params.device),
            )));
            return;
        };
        match tx.try_send(ToRtos::Command {
            params: Box::new(params),
            reply,
        }) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(ToRtos::Command { reply, .. })) => {
                let _ = reply.send(Err(RpcError::new(
                    code::BUSY,
                    "too many commands are waiting; try again",
                )));
            }
            Err(mpsc::error::TrySendError::Closed(ToRtos::Command { reply, .. })) => {
                let _ = reply.send(Err(RpcError::new(
                    code::NOT_READY,
                    "the light ring and the buzzer are restarting",
                )));
            }
        }
    }

    fn announce(&self, d: &IrDevice) {
        self.notifier.device(
            Device::new(
                d.id.clone(),
                vec![Identifier::new("vendor", format!("infrared:{}", d.id))],
                if self.can_send().is_ok() {
                    Availability::Online
                } else {
                    Availability::Offline
                },
                d.buttons
                    .iter()
                    .map(|b| {
                        Part::new(b.id.clone(), vec![PartCapability::new(CAPABILITY)]).label(b.label.clone())
                    })
                    .collect(),
            )
            .model("Infrared remote")
            .kind(d.kind.clone())
            .suggested_name(self.names.get(&d.id).cloned()),
        );
    }

    fn device_title(&self, d: &IrDevice) -> String {
        let name = self
            .names
            .get(&d.id)
            .map(String::as_str)
            .unwrap_or_else(|| kind_title(&d.kind));
        let mut labels: Vec<&str> = d.buttons.iter().take(4).map(|b| b.label.as_str()).collect();
        if d.buttons.len() > 4 {
            labels.push("…");
        }
        format!("{name}: {}", labels.join(", "))
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let quiet = self.last_sample + QUIET;
            let pressing = !self.press.is_empty();
            let listen_until = self.listen.as_ref().map(|(_, t)| *t);
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(s) = self.samples_rx.recv() => self.on_sample(s),
                Some(n) = self.notes_rx.recv() => self.on_note(n),
                _ = tokio::time::sleep_until(quiet), if pressing => self.finish_press(),
                _ = tokio::time::sleep_until(listen_until.unwrap_or_else(Instant::now)), if listen_until.is_some() => {
                    self.listen_timed_out();
                }
            }
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => match params.device.as_str() {
                rtos::LIGHT_DEVICE | rtos::BUZZER_DEVICE => self.to_rtos(params, reply),
                BUTTONS_DEVICE => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "the hub's buttons take no commands",
                    )));
                }
                sms::MODEM_DEVICE => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "the hub's modem takes no commands; its phone numbers do",
                    )));
                }
                d if d.starts_with("sms_") => self.sms_command(params, reply),
                _ => {
                    let _ = reply.send(self.command(params));
                }
            },
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the hub module has no long operations",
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

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let d = self
            .store
            .devices
            .iter()
            .find(|d| d.id == p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let b = d.buttons.iter().find(|b| b.id == p.part).ok_or_else(|| {
            RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("{} has no button {}", p.device, p.part),
            )
        })?;
        if p.capability != CAPABILITY || p.command != "send" {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!(
                    "a learned button has only infrared.send, not {}.{}",
                    p.capability, p.command
                ),
            ));
        }
        let mut presses = 1u32;
        for (k, v) in &p.args {
            match (k.as_str(), v) {
                ("repeat", Data::Number(n)) if n.fract() == 0.0 && (1.0..=20.0).contains(n) => {
                    presses = *n as u32
                }
                ("repeat", _) => {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "repeat is a whole number from 1 to 20",
                    ));
                }
                (other, _) => {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("send takes no argument {other}"),
                    ));
                }
            }
        }
        if p.deadline_ms == 0 {
            return Err(RpcError::new(
                code::DEADLINE_PASSED,
                "the command's deadline has passed",
            ));
        }
        self.can_send()
            .map_err(|e| RpcError::new(code::NOT_READY, format!("the hub cannot send infrared: {e}")))?;
        let (per_press, period_us) = codes::frames_per_press(b.code.as_ref());
        let job = Job {
            op: Some(p.op.clone()),
            frame: b.frame(),
            times: presses * per_press,
            period_us,
            deadline: Some(Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000))),
            what: if presses > 1 {
                format!("{} ({presses} times)", b.label)
            } else {
                b.label.clone()
            },
        };
        self.send_tx
            .try_send(job)
            .map_err(|_| RpcError::new(code::BUSY, "the transmitter is busy; try again"))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if let Some(r) = self.sms_remove(id) {
            return r;
        }
        // Removing the ring, the buzzer or the buttons turns its switch off.
        let piece = match id {
            rtos::LIGHT_DEVICE => Some(Switches {
                light: false,
                ..self.hw.clone()
            }),
            rtos::BUZZER_DEVICE => Some(Switches {
                buzzer: false,
                ..self.hw.clone()
            }),
            BUTTONS_DEVICE => Some(Switches {
                buttons: false,
                ..self.hw.clone()
            }),
            _ => None,
        };
        if let Some(want) = piece {
            let old = std::mem::replace(&mut self.hw, want);
            if old == self.hw {
                self.notifier.removed(id);
            }
            self.save_hw();
            self.apply(&old);
            self.notifier.health(self.health());
            tracing::info!("removed {id}: turned off");
            return Ok(());
        }
        let before = self.store.devices.len();
        self.store.devices.retain(|d| d.id != id);
        if self.store.devices.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.names.remove(id);
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    // ------------------------------------------------------------ the receiver

    fn deaf(&self) -> bool {
        self.deaf_until
            .lock()
            .map(|t| Instant::now() < *t)
            .unwrap_or(false)
    }

    fn on_sample(&mut self, s: Sample) {
        if let Sample::Failed(e) = s {
            tracing::warn!("the receiver stopped: {e}");
            self.receiver = Err(e);
            self.notifier.health(self.health());
            return;
        }
        if self.deaf() {
            self.press.clear();
            return;
        }
        self.last_sample = Instant::now();
        match s {
            Sample::Pulse(d) => {
                if self.press.len() % 2 == 1 {
                    if let Some(last) = self.press.last_mut() {
                        *last = last.saturating_add(d);
                    }
                } else {
                    self.press.push(d);
                }
            }
            Sample::Space(d) => {
                if self.press.is_empty() {
                    return;
                }
                if self.press.len().is_multiple_of(2) {
                    if let Some(last) = self.press.last_mut() {
                        *last = last.saturating_add(d);
                    }
                } else {
                    self.press.push(d);
                }
            }
            Sample::End => self.finish_press(),
            Sample::Failed(_) => {}
        }
        if self.press.len() >= MAX_PRESS {
            self.finish_press();
        }
    }

    fn finish_press(&mut self) {
        let mut press = std::mem::take(&mut self.press);
        if press.len().is_multiple_of(2) {
            press.pop();
        }
        if press.len() < 3 {
            return;
        }
        if let Some((flow, _)) = self.listen.take() {
            self.heard(flow, press);
            return;
        }
        for (device, button) in matches(&self.store, &press) {
            tracing::debug!("{device} {button} received");
            self.notifier
                .event(&device, &button, CAPABILITY, "received", None);
        }
    }

    /// Learning or checking listens; the made-up remote presses in a while.
    fn listen_for(&mut self, flow: &str, how_long: Duration) {
        if let Some((other, _)) = self.listen.take()
            && other != flow
        {
            self.reset_flow(&other);
            self.notifier.setup_updated(SetupStep::new(
                other,
                Step::error(
                    "Another conversation took over the receiver",
                    Some("Only one can listen for a remote at a time.".into()),
                ),
            ));
        }
        self.press.clear();
        self.listen = Some((flow.to_owned(), Instant::now() + how_long));
        if self.fake {
            self.fake_presses += 1;
            let n = self.fake_presses % 256;
            let frame = codes::encode(&Code {
                protocol: codes::Protocol::Nec,
                address: 0xBF40,
                command: n | ((n ^ 0xFF) << 8),
                bits: 0,
                mode: 0,
            });
            let tx = self.samples_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                for (i, d) in frame.into_iter().enumerate() {
                    let s = if i % 2 == 0 {
                        Sample::Pulse(d)
                    } else {
                        Sample::Space(d)
                    };
                    let _ = tx.send(s).await;
                }
                let _ = tx.send(Sample::End).await;
            });
        }
    }

    fn listen_timed_out(&mut self) {
        let Some((flow, _)) = self.listen.take() else {
            return;
        };
        let checking = matches!(self.flows.get(&flow).map(|f| &f.state), Some(FlowState::Checking));
        self.reset_flow(&flow);
        let step = Step::error(
            "Nothing was seen",
            Some(if checking {
                "In 20 seconds the receiver saw no remote. Point the remote at the front of the hub, from closer, and try again. If it still sees nothing, the hub may have no infrared receiver."
            } else {
                "In 30 seconds the receiver saw no press. Point the remote at the front of the hub, from closer, and try again."
            }
            .into()),
        );
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    /// A conversation that was listening goes back to its question.
    fn reset_flow(&mut self, flow: &str) {
        if let Some(f) = self.flows.get_mut(flow)
            && let FlowState::Listening { target, .. } = &f.state
        {
            f.state = FlowState::Button {
                target: target.clone(),
            };
        }
    }

    fn heard(&mut self, flow_id: String, press: Vec<u32>) {
        let Some(flow) = self.flows.get(&flow_id) else {
            return;
        };
        let step = match flow.state.clone() {
            FlowState::Checking => {
                self.flows.remove(&flow_id);
                let code = codes::decode_press(&press);
                let which: Vec<String> = matches(&self.store, &press)
                    .into_iter()
                    .filter_map(|(d, b)| {
                        let d = self.store.devices.iter().find(|x| x.id == d)?;
                        let b = d.buttons.iter().find(|x| x.id == b)?;
                        let name = self
                            .names
                            .get(&d.id)
                            .map(String::as_str)
                            .unwrap_or_else(|| kind_title(&d.kind));
                        Some(format!("{name}: {}", b.label))
                    })
                    .collect();
                let known = if which.is_empty() {
                    "It is not one of the learned buttons.".to_owned()
                } else {
                    format!("That is {}.", which.join(", "))
                };
                Step::done(
                    "The hub saw a remote",
                    Some(format!("It sent {}. {known}", seen_words(code.as_ref(), &press))),
                )
            }
            FlowState::Listening { target, label } => {
                let code = codes::decode_press(&press);
                let raw: Vec<u32> = match &code {
                    Some(c) => codes::frames(&press)
                        .into_iter()
                        .find(|f| codes::decode(f) == Some(*c))
                        .map(<[u32]>::to_vec)
                        .unwrap_or_default(),
                    None => press.clone(),
                };
                if code.is_none() && press.len() < 7 {
                    self.set_state(&flow_id, FlowState::Button { target });
                    Step::error(
                        "That was too short",
                        Some("Only part of a press arrived. Press the button once more, a little longer, from closer.".into()),
                    )
                } else if raw.len() > MAX_RAW {
                    self.set_state(&flow_id, FlowState::Button { target });
                    Step::error(
                        "That was too long",
                        Some("The press went on too long to keep. Press the button briefly.".into()),
                    )
                } else {
                    self.learn(&flow_id, target, label, code, raw, codes::CARRIER, false)
                }
            }
            _ => return,
        };
        self.notifier.setup_updated(SetupStep::new(flow_id, step));
    }

    /// Keeps a learned button, adding the device when it is new.
    #[allow(clippy::too_many_arguments)]
    fn learn(
        &mut self,
        flow_id: &str,
        target: Target,
        label: String,
        code: Option<Code>,
        raw: Vec<u32>,
        carrier: u32,
        from_pronto: bool,
    ) -> Step {
        let device = match target {
            Target::Existing(id) => id,
            Target::New { kind, name } => {
                if self.store.devices.len() >= MAX_DEVICES {
                    self.flows.remove(flow_id);
                    return Step::error(
                        "No more devices",
                        Some(format!(
                            "The hub keeps at most {MAX_DEVICES} remote-controlled devices."
                        )),
                    );
                }
                let id = format!("ir_{}", homesm_base::ids::random(8));
                self.names.insert(id.clone(), name);
                self.store.devices.push(IrDevice {
                    id: id.clone(),
                    kind,
                    buttons: Vec::new(),
                });
                id
            }
        };
        let Some(d) = self.store.devices.iter_mut().find(|d| d.id == device) else {
            self.flows.remove(flow_id);
            return Step::error("The device is gone", Some("It was removed meanwhile.".into()));
        };
        if d.buttons.len() >= MAX_BUTTONS {
            self.flows.remove(flow_id);
            return Step::error(
                "No more buttons",
                Some(format!("A device keeps at most {MAX_BUTTONS} buttons.")),
            );
        }
        let id = format!("b_{}", homesm_base::ids::random(6));
        d.buttons.push(Button {
            id: id.clone(),
            label: label.clone(),
            code,
            raw,
            carrier,
        });
        let d = d.clone();
        self.save();
        self.announce(&d);
        tracing::info!("learned {} {label} ({id})", d.id);
        self.set_state(
            flow_id,
            FlowState::Learned {
                device: d.id.clone(),
                button: id.clone(),
                from_pronto,
            },
        );
        self.learned_step(&d.id, &id, from_pronto, None)
    }

    fn learned_step(&self, device: &str, button: &str, from_pronto: bool, note: Option<&str>) -> Step {
        let b = self
            .store
            .devices
            .iter()
            .find(|d| d.id == device)
            .and_then(|d| d.buttons.iter().find(|b| b.id == button));
        let Some(b) = b else {
            return Step::error("The button is gone", Some("It was forgotten meanwhile.".into()));
        };
        let what = match &b.code {
            Some(c) => format!("It is {}.", seen_words(Some(c), &b.raw)),
            None if from_pronto => format!("It is a code of {} timings from the Pronto code.", b.raw.len()),
            None => format!(
                "It is {}; it is sent as it was received.",
                seen_words(None, &b.raw)
            ),
        };
        let mut text = what;
        if let Some(n) = note {
            text = format!("{n} {text}");
        }
        Step::choice(
            format!("Learned {}", b.label),
            Some(text),
            vec![
                Choice::new("another", "Learn another button"),
                Choice::new("try", "Send it once to try")
                    .text("Point the hub at the device; it should do what the button does."),
                Choice::new("done", "Done"),
            ],
        )
    }

    // ------------------------------------------------------------ set-up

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
            if self.listen.as_ref().is_some_and(|(f, _)| *f == oldest) {
                self.listen = None;
            }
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

    fn kind_step(&self) -> Step {
        Step::choice(
            "What does the remote control?",
            Some("The hub learns its buttons; the device then works like any other.".into()),
            KINDS.iter().map(|(id, title)| Choice::new(*id, *title)).collect(),
        )
    }

    fn name_step(kind: &str, note: Option<&str>) -> Step {
        Step::form(
            "Its name",
            Some(note.unwrap_or("You can change it later.").into()),
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string", "title": "Name", "minLength": 1, "maxLength": 60,
                        "default": kind_title(kind), "description": "Such as Living room TV"
                    }
                }
            }),
        )
    }

    fn pick_device_step(&self, title: &str, with_new: bool) -> Step {
        let mut choices: Vec<Choice> = self
            .store
            .devices
            .iter()
            .map(|d| {
                Choice::new(d.id.clone(), self.device_title(d)).text(match d.buttons.len() {
                    1 => "1 button".to_owned(),
                    n => format!("{n} buttons"),
                })
            })
            .collect();
        if with_new {
            choices.push(Choice::new("new", "Something new").text("A remote the hub has not learned yet"));
        }
        Step::choice(title, None, choices)
    }

    fn button_step(&self, target: &Target, note: Option<String>) -> Step {
        let learned = match target {
            Target::Existing(id) => self
                .store
                .devices
                .iter()
                .find(|d| d.id == *id)
                .map(|d| {
                    d.buttons
                        .iter()
                        .map(|b| b.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty()),
            Target::New { .. } => None,
        };
        let mut text = match learned {
            Some(l) => format!("Learned so far: {l}."),
            None => "Name the button, then press it on the remote.".to_owned(),
        };
        if let Err(e) = &self.receiver {
            text = format!("{text} The receiver cannot be used ({e}), so give the button's Pronto code.");
        }
        if let Some(n) = note {
            text = format!("{n} {text}");
        }
        Step::form(
            "Which button?",
            Some(text),
            json!({
                "type": "object",
                "required": ["label"],
                "order": ["label", "pronto"],
                "properties": {
                    "label": {
                        "type": "string", "title": "The button", "minLength": 1, "maxLength": 30,
                        "description": "As it says on the remote, such as Power or Volume up"
                    },
                    "pronto": {
                        "type": "string", "title": "Or its Pronto code", "maxLength": 6000,
                        "description": "If you have the button's code in Pronto hex (it begins with 0000), paste it here instead of pressing the button."
                    }
                }
            }),
        )
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow == "sms" {
            return Ok(self.sms_setup_start());
        }
        if p.flow == "hardware" {
            if let Some(why) = &self.hw_broken {
                return Ok(SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    Step::error("The switches cannot be read", Some(why.clone())),
                ));
            }
            let flow_id = self.open(FlowState::Hardware);
            return Ok(SetupStep::new(
                flow_id,
                Self::hardware_step(None, &self.hw, self.sms_needs_pin()),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The learned buttons cannot be read", Some(why.clone())),
            ));
        }
        match p.flow.as_str() {
            "learn" => {
                if self.store.devices.is_empty() {
                    let flow_id = self.open(FlowState::Kind);
                    Ok(SetupStep::new(flow_id, self.kind_step()))
                } else {
                    let flow_id = self.open(FlowState::PickDevice);
                    Ok(SetupStep::new(
                        flow_id,
                        self.pick_device_step("Which remote?", true),
                    ))
                }
            }
            "check" => {
                let flow_id = self.open(FlowState::Checking);
                let step = self.check_step(&flow_id);
                Ok(SetupStep::new(flow_id, step))
            }
            "forget" => {
                if self.store.devices.is_empty() {
                    return Ok(SetupStep::new(
                        format!("f_{}", homesm_base::ids::random(10)),
                        Step::done(
                            "Nothing to forget",
                            Some("The hub has not learned any buttons yet.".into()),
                        ),
                    ));
                }
                let flow_id = self.open(FlowState::ForgetDevice);
                Ok(SetupStep::new(
                    flow_id,
                    self.pick_device_step("Whose button?", false),
                ))
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {other}: learn, check, forget, hardware, sms"),
            )),
        }
    }

    fn check_step(&mut self, flow_id: &str) -> Step {
        if let Err(e) = &self.receiver {
            self.flows.remove(flow_id);
            return Step::error("The receiver cannot be used", Some(format!("{e}.")));
        }
        self.listen_for(flow_id, CHECK);
        waiting(
            "Press a button on a remote",
            Some("Point any remote at the hub and press one button. The hub says what it saw.".into()),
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
        if matches!(flow.state, FlowState::Hardware) {
            self.hardware_answer(flow_id, input, reply);
            return;
        }
        let step = match flow.state.clone() {
            FlowState::PickDevice => match picked(input) {
                Some(c) if c == "new" => {
                    self.set_state(&flow_id, FlowState::Kind);
                    self.kind_step()
                }
                Some(c) if self.store.devices.iter().any(|d| d.id == c) => {
                    let target = Target::Existing(c);
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
                _ => self.pick_device_step("Which remote?", true),
            },
            FlowState::Kind => match picked(input) {
                Some(k) if KINDS.iter().any(|(id, _)| *id == k) => {
                    let step = Self::name_step(&k, None);
                    self.set_state(&flow_id, FlowState::Name { kind: k });
                    step
                }
                _ => self.kind_step(),
            },
            FlowState::Name { kind } => {
                let name = text(input, "name");
                if name.is_empty() || name.chars().count() > 60 {
                    Self::name_step(&kind, Some("A name of up to 60 characters is needed."))
                } else {
                    let target = Target::New { kind, name };
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
            }
            FlowState::Button { target } => self.button_answer(&flow_id, target, input),
            FlowState::Listening { label, .. } => waiting(
                format!("Press {label} on the remote"),
                Some(
                    "Point the remote at the hub, from a few metres at most, and press the button once."
                        .into(),
                ),
            ),
            FlowState::Learned {
                device,
                button,
                from_pronto,
            } => match picked(input).as_deref() {
                Some("another") => {
                    let target = Target::Existing(device);
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
                Some("try") => {
                    let note = self.try_send(&device, &button);
                    self.learned_step(&device, &button, from_pronto, Some(&note))
                }
                Some("done") => {
                    self.flows.remove(&flow_id);
                    let name = self
                        .names
                        .get(&device)
                        .cloned()
                        .or_else(|| {
                            self.store
                                .devices
                                .iter()
                                .find(|d| d.id == device)
                                .map(|d| kind_title(&d.kind).to_owned())
                        })
                        .unwrap_or_else(|| "It".into());
                    Step::done(
                        format!("{name} is ready"),
                        Some("Its buttons are on its page, and rules can send them or start when the remote sends one.".into()),
                    )
                }
                _ => self.learned_step(&device, &button, from_pronto, None),
            },
            FlowState::Checking => {
                if self.listen.as_ref().is_some_and(|(f, _)| *f == flow_id) {
                    waiting(
                        "Press a button on a remote",
                        Some("Point any remote at the hub and press one button.".into()),
                    )
                } else {
                    self.check_step(&flow_id)
                }
            }
            FlowState::ForgetDevice => match picked(input) {
                Some(c) => match self.store.devices.iter().find(|d| d.id == c) {
                    Some(d) => {
                        let mut choices: Vec<Choice> = d
                            .buttons
                            .iter()
                            .map(|b| Choice::new(b.id.clone(), b.label.clone()))
                            .collect();
                        choices.push(Choice::new("all", "All of them").text("The device goes too"));
                        let step = Step::choice("Which button?", None, choices);
                        self.set_state(&flow_id, FlowState::ForgetButton { device: c });
                        step
                    }
                    None => self.pick_device_step("Whose button?", false),
                },
                None => self.pick_device_step("Whose button?", false),
            },
            FlowState::ForgetButton { device } => match picked(input) {
                Some(c) if c == "all" => {
                    self.flows.remove(&flow_id);
                    let _ = self.remove(&device);
                    Step::done(
                        "Forgotten",
                        Some("The device and all its buttons are gone.".into()),
                    )
                }
                Some(c) => {
                    self.flows.remove(&flow_id);
                    self.forget_button(&device, &c)
                }
                None => Step::error("Pick a button", None),
            },
            FlowState::Hardware => Self::hardware_step(None, &self.hw, self.sms_needs_pin()),
            FlowState::SmsNumber => self.sms_number_answer(&flow_id, input),
            FlowState::SmsSending { number, .. } => Self::sms_sending_step(&number),
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }

    fn button_answer(
        &mut self,
        flow_id: &str,
        target: Target,
        input: &serde_json::Map<String, Value>,
    ) -> Step {
        let label = text(input, "label");
        if label.is_empty() {
            return self.button_step(&target, None);
        }
        if label.chars().count() > 30 {
            return self.button_step(&target, Some("A button's name has up to 30 characters.".into()));
        }
        if let Target::Existing(id) = &target
            && let Some(d) = self.store.devices.iter().find(|d| d.id == *id)
            && d.buttons.iter().any(|b| b.label.eq_ignore_ascii_case(&label))
        {
            return self.button_step(
                &target,
                Some(format!(
                    "There is a button {label} already; give this one another name, or forget that one first."
                )),
            );
        }
        let pronto = text(input, "pronto");
        if !pronto.is_empty() {
            return match codes::pronto(&pronto) {
                Ok((frame, carrier)) => {
                    let code = codes::decode(&frame);
                    self.learn(flow_id, target, label, code, frame, carrier, true)
                }
                Err(e) => self.button_step(&target, Some(format!("The Pronto code cannot be used: {e}"))),
            };
        }
        if self.receiver.is_err() {
            return self.button_step(
                &target,
                Some("Without the receiver, only a Pronto code can be given.".into()),
            );
        }
        self.listen_for(flow_id, LISTEN);
        let step = waiting(
            format!("Press {label} on the remote"),
            Some("Point the remote at the hub, from a few metres at most, and press the button once.".into()),
        );
        self.set_state(flow_id, FlowState::Listening { target, label });
        step
    }

    fn try_send(&mut self, device: &str, button: &str) -> String {
        if let Err(e) = self.can_send() {
            return format!("It cannot be sent: {e}.");
        }
        let Some(b) = self
            .store
            .devices
            .iter()
            .find(|d| d.id == device)
            .and_then(|d| d.buttons.iter().find(|b| b.id == button))
        else {
            return "The button is gone.".into();
        };
        let (times, period_us) = codes::frames_per_press(b.code.as_ref());
        let job = Job {
            op: None,
            frame: b.frame(),
            times,
            period_us,
            deadline: None,
            what: b.label.clone(),
        };
        match self.send_tx.try_send(job) {
            Ok(()) => "Sent once.".into(),
            Err(_) => "The transmitter is busy; try again.".into(),
        }
    }

    fn forget_button(&mut self, device: &str, button: &str) -> Step {
        let Some(d) = self.store.devices.iter_mut().find(|d| d.id == device) else {
            return Step::error("The device is gone", None);
        };
        let Some(b) = d.buttons.iter().position(|b| b.id == button) else {
            return Step::error("The button is gone", None);
        };
        let label = d.buttons.remove(b).label;
        if d.buttons.is_empty() {
            let _ = self.remove(device);
            return Step::done(
                format!("Forgot {label}"),
                Some("It was the last button, so the device went too.".into()),
            );
        }
        let d = d.clone();
        self.save();
        self.announce(&d);
        Step::done(format!("Forgot {label}"), None)
    }
}

/// Sends one job after another; while it sends, and for a moment after, the
/// receiver's presses are the hub's own and are dropped.
async fn sender(
    mut rx: mpsc::Receiver<Job>,
    transmitter: Option<PathBuf>,
    notifier: Notifier,
    deaf_until: Arc<Mutex<Instant>>,
) {
    while let Some(job) = rx.recv().await {
        if let Some(deadline) = job.deadline
            && Instant::now() > deadline
        {
            if let Some(op) = &job.op {
                notifier.operation(
                    Operation::new(op, OpState::Failed)
                        .error("its deadline passed while the transmitter was busy"),
                );
            }
            continue;
        }
        if let Ok(mut t) = deaf_until.lock() {
            *t = Instant::now() + Duration::from_secs(3600);
        }
        let path = transmitter.clone();
        let (frame, times, period) = (job.frame.clone(), job.times, job.period_us);
        let result = tokio::task::spawn_blocking(move || send_frames(path.as_deref(), &frame, times, period))
            .await
            .unwrap_or_else(|e| Err(format!("the sending task failed: {e}")));
        if let Ok(mut t) = deaf_until.lock() {
            *t = Instant::now() + DEAF_AFTER_SEND;
        }
        match (&job.op, result) {
            (Some(op), Ok(())) => notifier.operation(Operation::new(op, OpState::Sent).evidence(format!(
                "The hub sent {} by infrared; infrared gives no answer, so it is not confirmed.",
                job.what
            ))),
            (Some(op), Err(e)) => notifier.operation(Operation::new(op, OpState::Failed).error(e)),
            (None, Err(e)) => tracing::warn!("sending {} failed: {e}", job.what),
            (None, Ok(())) => {}
        }
    }
}

/// Sends a frame `times` times, one every `period_us` (or right after the
/// last when it is longer). Without a transmitter (simulated), waits as
/// long as sending would take.
fn send_frames(path: Option<&Path>, frame: &[u32], times: u32, period_us: u32) -> Result<(), String> {
    let length: u64 = frame.iter().map(|d| u64::from(*d)).sum();
    let period = Duration::from_micros(u64::from(period_us).max(length + 20_000));
    for i in 0..times {
        let t0 = std::time::Instant::now();
        match path {
            Some(p) => ir::send(p, frame)?,
            None => std::thread::sleep(Duration::from_micros(length)),
        }
        if i + 1 < times
            && let Some(rest) = period.checked_sub(t0.elapsed())
        {
            std::thread::sleep(rest);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::{Protocol, encode};

    fn button(id: &str, code: Option<Code>, raw: Vec<u32>) -> Button {
        Button {
            id: id.into(),
            label: id.into(),
            code,
            raw,
            carrier: 38_000,
        }
    }

    #[test]
    fn info_offers_five_flows() {
        let i = info();
        assert_eq!(i.id, "hub");
        let ids: Vec<&str> = i.setup.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["learn", "check", "forget", "hardware", "sms"]);
    }

    #[test]
    fn presses_are_matched_by_code_and_by_timings() {
        let power = Code {
            protocol: Protocol::Nec,
            address: 0xFB04,
            command: 0xF708,
            bits: 0,
            mode: 0,
        };
        let odd: Vec<u32> = (0..99)
            .map(|i| if i % 2 == 0 { 430 } else { 430 + (i % 3) * 860 })
            .collect();
        let store = Store {
            format: 1,
            devices: vec![
                IrDevice {
                    id: "ir_tv".into(),
                    kind: "tv".into(),
                    buttons: vec![button("power", Some(power), encode(&power))],
                },
                IrDevice {
                    id: "ir_ac".into(),
                    kind: "air_conditioner".into(),
                    buttons: vec![button("cool", None, odd.clone())],
                },
            ],
        };
        let mut press = encode(&power);
        press.extend([40_000, 9000, 2250, 560]);
        assert_eq!(
            matches(&store, &press),
            [("ir_tv".to_owned(), "power".to_owned())]
        );
        assert_eq!(matches(&store, &odd), [("ir_ac".to_owned(), "cool".to_owned())]);
        let other = encode(&Code {
            command: 0xF609,
            ..power
        });
        assert!(matches(&store, &other).is_empty());
    }

    #[test]
    fn words_for_presses() {
        let c = Code {
            protocol: Protocol::Sony,
            address: 1,
            command: 21,
            bits: 12,
            mode: 0,
        };
        assert_eq!(
            seen_words(Some(&c), &[]),
            "a Sony 12-bit code (address 1, command 21)"
        );
        assert_eq!(
            seen_words(None, &[1, 2, 3]),
            "a code of 3 timings, not one of the common kinds"
        );
    }

    #[test]
    fn options_are_read() {
        let (fake, found) = options(&["--fake-ir".into(), "--ir-transmitter".into(), "/dev/x".into()]);
        assert!(fake);
        assert_eq!(found.transmitter.as_deref(), Some(Path::new("/dev/x")));
    }
}
