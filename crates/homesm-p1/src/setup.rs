//! The set-up conversation "Add a smart meter (P1)" (`add`): how the meter
//! is connected, then where:
//!
//! - `usb`: a serial port of this machine from a list, or its name typed;
//!   then the kind of meter: found out (115,200 baud 8N1, then 9,600 baud
//!   7E1), DSMR 4 or 5 and e-MUCS (115,200 baud 8N1), or DSMR 2.2 or 3
//!   (9,600 baud 7E1); a port another program holds is never opened;
//! - `bridge`: a network bridge's address and port;
//! - `homewizard`: a HomeWizard P1 meter found by mDNS, or its address: its
//!   API v2 where it offers it, the person asked to press the meter's button
//!   once for HomeSM's token, else its API v1.
//!
//! Each then listens for a first telegram (asks HomeWizard's API once) and
//! ends with the meter added, as the telegram described it, or with what
//! went wrong in plain words: nothing came, telegrams failed their check,
//! HomeWizard's local API is off, its button was not pressed in time.

use std::time::Duration;

use homesm_modkit::local::{Trust, parse_host};
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::dsmr::Bad;
use crate::homewizard::{self, Found, Way};
use crate::link::{self, Heard};
use crate::measure::Measurement;
use crate::meter::{Meter, Seen};
use crate::store::{Entry, Kept, Link, Secret};
use crate::{Module, homewizard::Failure};

/// Open conversations at most, and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Meters at most.
pub const MAX_METERS: usize = 8;
const MAX_ADDRESS: usize = 260;
const MAX_PATH: usize = 200;
/// The hub's own LTE modem (the hub module's), whose ports are not offered.
const HUB_MODEM: &str = "1e0e:9011";

pub enum Event {
    Found {
        flow: String,
        found: Vec<Found>,
    },
    Heard {
        flow: String,
        result: Result<Heard2, String>,
    },
    /// A HomeWizard P1 meter's API v2 waits for its button: at that address.
    Press {
        flow: String,
        at: String,
    },
}

/// A meter heard by the set-up: its connection, a HomeWizard P1 meter's
/// API v2 token, and what it said.
pub type Heard2 = (Link, Option<String>, Box<Measurement>);

/// Where a HomeWizard P1 meter is asked: API v2 at one port, v1 at another;
/// `found_v2` when it answered the search by API v2's service.
#[derive(Debug, Clone)]
pub struct Ask {
    pub host: String,
    pub v2: u16,
    pub v1: u16,
    pub serial: String,
    pub found_v2: bool,
}

impl Ask {
    fn link(&self) -> Link {
        Link::HomeWizard {
            host: self.host.clone(),
            port: self.v1,
            serial: self.serial.clone(),
            v2: false,
            certificate: String::new(),
        }
    }
}

/// Whether a meter's new connection takes the place of the one kept: never
/// a HomeWizard P1 meter's API v1 that of its v2, which keeps its token and
/// certificate.
pub fn takes_over(kept: &Link, new: &Link) -> bool {
    !(kept.is_v2() && matches!(new, Link::HomeWizard { v2: false, .. }))
}

#[derive(Debug, Clone)]
pub enum FlowState {
    How,
    Ports(Vec<homesm_serial::Port>),
    PortForm,
    Kind(String),
    BridgeForm,
    Searching,
    Pick(Vec<Found>),
    HomeWizardForm,
    Listening,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

fn picked(input: &Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(str::to_owned)
}

fn failed(text: impl Into<String>) -> Step {
    Step::error("The smart meter was not added", Some(text.into()))
}

fn how_step(text: Option<&str>) -> Step {
    Step::choice(
        "How is the meter connected?",
        Some(
            text.unwrap_or("A smart meter's P1 port is read by a cable on this machine, a bridge on the network, or HomeWizard's P1 meter.")
                .to_owned(),
        ),
        vec![
            Choice::new("usb", "A USB cable on this machine").text("A P1 cable from the meter's port to a USB port here".to_owned()),
            Choice::new("bridge", "A network bridge").text(
                "ser2net, an ESPHome stream server or another bridge that passes the meter's telegrams on over TCP".to_owned(),
            ),
            Choice::new("homewizard", "A HomeWizard P1 meter").text(
                "Found on the network, or by its address; its button pressed once when asked, or with an older firmware its local API turned on in HomeWizard's app".to_owned(),
            ),
        ],
    )
}

fn ports_step(
    ports: &[homesm_serial::Port],
    taken: &dyn Fn(&homesm_serial::Port) -> bool,
    text: Option<&str>,
) -> Step {
    let held = homesm_serial::held_in(std::path::Path::new("/proc"));
    let mut choices: Vec<Choice> = ports
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut sub = p.path.display().to_string();
            if let Some(u) = &p.usb {
                sub.push_str(&format!(", USB {u}"));
            }
            if taken(p) {
                sub.push_str(", already added");
            } else if held.contains(&homesm_serial::device(&p.path)) {
                sub.push_str(", in use by another program");
            }
            Choice::new(format!("p{i}"), p.title.clone()).text(sub)
        })
        .collect();
    choices.push(Choice::new("again", "Look again").text("After plugging the cable in".to_owned()));
    choices.push(Choice::new("path", "Enter the port's name").text("Such as /dev/ttyUSB0".to_owned()));
    let text = text.map(str::to_owned).unwrap_or_else(|| {
        if ports.is_empty() {
            "No serial port was found on this machine. Plug the P1 cable in and look again, or enter the port's name."
                .to_owned()
        } else {
            "Pick the port of the P1 cable.".to_owned()
        }
    });
    Step::choice("Which port is the cable on?", Some(text), choices)
}

fn path_form(text: Option<&str>) -> Step {
    Step::form(
        "The serial port",
        Some(text.unwrap_or("The port's name on this machine.").to_owned()),
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": {"type": "string", "title": "Port", "minLength": 1, "maxLength": MAX_PATH,
                         "description": "Such as /dev/ttyUSB0 or /dev/serial/by-id/usb-FTDI_…"}
            }
        }),
    )
}

fn kind_step() -> Step {
    Step::choice(
        "Which kind of meter is it?",
        Some("Its speed: found out, or as the meter's DSMR version says.".to_owned()),
        vec![
            Choice::new("auto", "Find out").text("Listens at 115,200 baud, then at 9,600 baud".to_owned()),
            Choice::new("dsmr5", "DSMR 4 or 5, or a Belgian meter").text("115,200 baud, 8N1".to_owned()),
            Choice::new("dsmr2", "DSMR 2.2 or 3").text("9,600 baud, 7E1".to_owned()),
        ],
    )
}

fn address_form(title: &str, text: &str, hint: &str, default: Option<&str>) -> Step {
    let mut address = json!({
        "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS, "description": hint,
    });
    if let (Some(d), Some(o)) = (default, address.as_object_mut()) {
        o.insert("default".into(), Value::String(d.into()));
    }
    Step::form(
        title,
        Some(text.to_owned()),
        json!({"type": "object", "required": ["address"], "properties": {"address": address}}),
    )
}

/// ESPHome's stream server's port unless it is set to another
/// (github.com/oxan/esphome-stream-server); ser2net has none of its own, its
/// configuration names one (3001 in its examples).
const STREAM_SERVER_PORT: u16 = 6638;

fn bridge_form(text: Option<&str>, typed: Option<&str>) -> Step {
    let usual = format!(
        "The address and port at which the bridge passes the meter's telegrams on over TCP. An ESPHome stream server listens on port {STREAM_SERVER_PORT} unless it is set to another; ser2net on the port its configuration names."
    );
    address_form(
        "The bridge",
        text.unwrap_or(&usual),
        &format!("Such as 192.168.1.40:{STREAM_SERVER_PORT}"),
        typed,
    )
}

fn homewizard_form(text: Option<&str>, typed: Option<&str>) -> Step {
    address_form(
        "The HomeWizard P1 meter",
        text.unwrap_or("Its address on the home network, as HomeWizard's app or the router shows it."),
        "Such as 192.168.1.30",
        typed,
    )
}

fn pick_step(found: &[Found], taken: &dyn Fn(&Found) -> bool) -> Step {
    let mut choices: Vec<Choice> = found
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut sub = f.host.clone();
            if taken(f) {
                sub.push_str(", already added");
            } else if f.api == Some(false) {
                sub.push_str(", its local API is off");
            }
            Choice::new(format!("h{i}"), f.name.clone()).text(sub)
        })
        .collect();
    choices
        .push(Choice::new("address", "Enter an address").text("For a meter that was not found".to_owned()));
    let text = match found.len() {
        0 => "No HomeWizard P1 meter answered on this network.".to_owned(),
        1 => "One HomeWizard P1 meter answered.".to_owned(),
        n => format!("{n} HomeWizard P1 meters answered."),
    };
    Step::choice("Which HomeWizard P1 meter?", Some(text), choices)
}

/// What a meter sends, in words, for the step that ends the conversation.
fn summary(seen: &Seen, link: &Link) -> String {
    let name = [seen.maker.as_str(), seen.model.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let name = if name.is_empty() {
        "The meter".to_owned()
    } else {
        name
    };
    let mut text = format!(
        "{name} ({}) on {}: its power is read with every telegram and its energy as it counts",
        seen.protocol,
        link.shown()
    );
    let phases = seen.phases.count_ones();
    if phases > 1 {
        text.push_str(&format!(", each of its {phases} phases too"));
    }
    for c in &seen.channels {
        text.push_str(&format!("; {} on its channel {}", c.medium.words(), c.channel));
    }
    text.push('.');
    text
}

/// Why listening found no telegram, in plain words.
fn heard_words(h: &Heard, link: &Link, waited: Duration) -> String {
    let at = link.shown();
    let s = waited.as_secs().max(1);
    match h {
        Heard::Failed(why) => format!("{}.", capital(why)),
        Heard::Nothing => match link {
            Link::Serial { .. } => format!(
                "Nothing came from {at} in {s} seconds. Is the cable in the meter's P1 port? A Belgian meter sends nothing until its port is switched on with the grid operator."
            ),
            _ => format!(
                "Nothing came from the bridge at {at} in {s} seconds. Is it connected to the meter's P1 port?"
            ),
        },
        Heard::Noise => match link {
            Link::Serial { .. } => {
                format!("Bytes came from {at}, but no telegram: try the other kind of meter.")
            }
            _ => format!(
                "Bytes came from the bridge at {at}, but no telegram: is the bridge set to the meter's speed (115,200 baud 8N1 for DSMR 4 and 5, 9,600 baud 7E1 for DSMR 2.2 and 3)?"
            ),
        },
        Heard::OnlyBad(Bad::Checksum, n) => format!(
            "{n} telegrams came from {at}, but none passed its checksum: the cable or the bridge damages them."
        ),
        Heard::OnlyBad(Bad::Damaged, n) => {
            format!("{n} telegrams came from {at}, but each was damaged or cut off.")
        }
        Heard::Telegram(_) => String::new(),
    }
}

/// The address a person typed for a HomeWizard P1 meter: its host, API
/// v2's port and v1's, the port typed for both, else each its own.
fn typed_ports(typed: &str) -> Option<(String, u16, u16)> {
    // A port of 0 is none: an IPv6 address alone is given back with it.
    let port = parse_host(typed, 0).map(|x| x.1).filter(|p| *p != 0);
    let (host, v1) = parse_host(typed, homewizard::PORT)?;
    Some((host, port.unwrap_or(homewizard::PORT_V2), v1))
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

impl Module {
    fn open_flow(&mut self, state: FlowState) -> String {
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

    fn set_state(&mut self, flow: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of meters cannot be read", Some(why.clone())),
            ));
        }
        let flow = self.open_flow(FlowState::How);
        Ok(SetupStep::new(flow, how_step(None)))
    }

    fn ports(&self) -> Vec<homesm_serial::Port> {
        homesm_serial::ports(&self.dev, std::path::Path::new("/sys"))
            .into_iter()
            .filter(|p| p.usb.as_deref() != Some(HUB_MODEM))
            .collect()
    }

    fn room(&self) -> Option<Step> {
        (self.store.meters.len() >= MAX_METERS).then(|| {
            failed(format!(
                "This module reads at most {MAX_METERS} meters; remove one first."
            ))
        })
    }

    /// Listens on a cable or a bridge, in a task of its own.
    fn listen(&mut self, flow: &str, tries: Vec<Link>) -> Step {
        self.set_state(flow, FlowState::Listening);
        let wait = self.listen;
        let shown = tries.first().map(Link::shown).unwrap_or_default();
        let text = format!(
            "Waiting for a telegram from {shown}: up to {} seconds.",
            (wait * tries.len() as u32).as_secs().max(1)
        );
        let tx = self.events_tx.clone();
        let flow = flow.to_owned();
        tokio::spawn(async move {
            let result = probe(tries, wait).await;
            let _ = tx.send(Event::Heard { flow, result }).await;
        });
        Step::progress("Listening to the meter", Some(text), 0.0)
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow = p.flow_id.clone();
        let Some(f) = self.flows.get(&flow) else {
            return SetupStep::new(
                flow,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from \"Add a device\".".into()),
                ),
            );
        };
        let state = f.state.clone();
        let choice = picked(&p.input);
        let step = match state {
            FlowState::How => match choice.as_deref() {
                Some("usb") => {
                    let ports = self.ports();
                    let step = ports_step(&ports, &|p| self.port_taken(p), None);
                    self.set_state(&flow, FlowState::Ports(ports));
                    step
                }
                Some("bridge") => {
                    self.set_state(&flow, FlowState::BridgeForm);
                    bridge_form(None, None)
                }
                Some("homewizard") => {
                    self.set_state(&flow, FlowState::Searching);
                    let tx = self.events_tx.clone();
                    let wait = self.discovery;
                    let id = flow.clone();
                    tokio::spawn(async move {
                        let found = homewizard::search(wait).await;
                        let _ = tx.send(Event::Found { flow: id, found }).await;
                    });
                    Step::progress(
                        "Looking for HomeWizard P1 meters",
                        Some("Asking the network for a few seconds.".into()),
                        0.0,
                    )
                }
                _ => how_step(Some("Pick one of the three.")),
            },
            FlowState::Ports(ports) => match choice.as_deref() {
                Some("path") => {
                    self.set_state(&flow, FlowState::PortForm);
                    path_form(None)
                }
                Some("again") => {
                    let ports = self.ports();
                    let step = ports_step(&ports, &|p| self.port_taken(p), None);
                    self.set_state(&flow, FlowState::Ports(ports));
                    step
                }
                Some(c) => match c
                    .strip_prefix('p')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| ports.get(i))
                {
                    Some(port) => {
                        self.set_state(&flow, FlowState::Kind(port.path.display().to_string()));
                        kind_step()
                    }
                    None => ports_step(&ports, &|p| self.port_taken(p), Some("Pick one of the list.")),
                },
                None => ports_step(&ports, &|p| self.port_taken(p), Some("Pick one of the list.")),
            },
            FlowState::PortForm => match field(&p.input, "path", MAX_PATH) {
                Some(path) if path.starts_with('/') && !path.contains("..") => {
                    self.set_state(&flow, FlowState::Kind(path));
                    kind_step()
                }
                _ => path_form(Some("A port's full name is needed, such as /dev/ttyUSB0.")),
            },
            FlowState::Kind(path) => {
                let serial = |s: homesm_serial::Settings| Link::Serial {
                    port: path.clone(),
                    baud: s.baud,
                    framing: s.framing(),
                };
                let tries = match choice.as_deref() {
                    Some("auto") => vec![
                        serial(homesm_serial::Settings::B115200_8N1),
                        serial(homesm_serial::Settings::B9600_7E1),
                    ],
                    Some("dsmr5") => vec![serial(homesm_serial::Settings::B115200_8N1)],
                    Some("dsmr2") => vec![serial(homesm_serial::Settings::B9600_7E1)],
                    _ => Vec::new(),
                };
                if tries.is_empty() {
                    kind_step()
                } else if let Some(full) = self.room() {
                    self.set_state(&flow, FlowState::Ended(Box::new(full.clone())));
                    full
                } else if let Some(have) = self.already(&tries[0]) {
                    let step = Step::done(
                        "This meter is already here",
                        Some(format!("It is read on {}.", have.shown())),
                    );
                    self.set_state(&flow, FlowState::Ended(Box::new(step.clone())));
                    step
                } else if homesm_serial::held(std::path::Path::new(&path)) {
                    // Another program's port (a Zigbee or Z-Wave stick's) is
                    // never opened: its settings and what it reads are its own.
                    let ports = self.ports();
                    let text = format!(
                        "Another program holds {path}, such as the module of a Zigbee or Z-Wave stick, so it is not opened. Pick the port of the P1 cable."
                    );
                    let step = ports_step(&ports, &|p| self.port_taken(p), Some(text.as_str()));
                    self.set_state(&flow, FlowState::Ports(ports));
                    step
                } else {
                    self.listen(&flow, tries)
                }
            }
            FlowState::BridgeForm => {
                let typed = field(&p.input, "address", MAX_ADDRESS);
                match typed.as_deref().map(|t| (parse_host(t, 0), parse_host(t, 1))) {
                    Some((Some((host, port)), _)) => {
                        let link = Link::Bridge { host, port };
                        let ended = if let Some(full) = self.room() {
                            Some(full)
                        } else if self.already(&link).is_some() {
                            Some(Step::done(
                                "This bridge is already here",
                                Some(format!("Its meter is read at {}.", link.shown())),
                            ))
                        } else {
                            None
                        };
                        match ended {
                            Some(step) => {
                                self.set_state(&flow, FlowState::Ended(Box::new(step.clone())));
                                step
                            }
                            None => self.listen(&flow, vec![link]),
                        }
                    }
                    Some((None, Some(_))) => bridge_form(
                        Some(
                            "The bridge's port is needed too, such as 192.168.1.40:6638 for an ESPHome stream server.",
                        ),
                        typed.as_deref(),
                    ),
                    _ => bridge_form(
                        Some("An address and port such as 192.168.1.40:6638 are needed."),
                        typed.as_deref(),
                    ),
                }
            }
            FlowState::Searching => Step::progress(
                "Looking for HomeWizard P1 meters",
                Some("Still looking.".into()),
                0.0,
            ),
            FlowState::Pick(found) => match choice.as_deref() {
                Some("address") => {
                    self.set_state(&flow, FlowState::HomeWizardForm);
                    homewizard_form(None, None)
                }
                Some(c) => match c
                    .strip_prefix('h')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                {
                    Some(f) => {
                        // Its API v2 where it answered by it, else at v2's
                        // port first.
                        let ask = Ask {
                            host: f.host.clone(),
                            v2: if f.v2 { f.port } else { homewizard::PORT_V2 },
                            v1: if f.v2 { homewizard::PORT } else { f.port },
                            serial: f.serial.clone(),
                            found_v2: f.v2,
                        };
                        self.homewizard(&flow, ask)
                    }
                    None => pick_step(&found, &|f| self.found_taken(f)),
                },
                None => pick_step(&found, &|f| self.found_taken(f)),
            },
            FlowState::HomeWizardForm => {
                let typed = field(&p.input, "address", MAX_ADDRESS);
                match typed.as_deref().and_then(typed_ports) {
                    Some((host, v2, v1)) => self.homewizard(
                        &flow,
                        Ask {
                            host,
                            v2,
                            v1,
                            serial: String::new(),
                            found_v2: false,
                        },
                    ),
                    None => homewizard_form(
                        Some("An address such as 192.168.1.30 is needed."),
                        typed.as_deref(),
                    ),
                }
            }
            FlowState::Listening => {
                Step::progress("Listening to the meter", Some("Still listening.".into()), 0.0)
            }
            FlowState::Ended(step) => *step,
        };
        SetupStep::new(flow, step)
    }

    /// Whether a meter already added is read on this port, by any of its names.
    fn port_taken(&self, p: &homesm_serial::Port) -> bool {
        let link = Link::Serial {
            port: p.path.display().to_string(),
            baud: 0,
            framing: String::new(),
        };
        self.already(&link).is_some()
    }

    fn found_taken(&self, f: &Found) -> bool {
        let link = Link::HomeWizard {
            host: f.host.clone(),
            port: f.port,
            serial: f.serial.clone(),
            v2: f.v2,
            certificate: String::new(),
        };
        self.already(&link).is_some()
    }

    /// Asks a HomeWizard P1 meter, in a task of its own: by API v2, the
    /// person asked to press its button, else by v1.
    fn homewizard(&mut self, flow: &str, ask: Ask) -> Step {
        if let Some(full) = self.room()
            && self.already(&ask.link()).is_none()
        {
            self.set_state(flow, FlowState::Ended(Box::new(full.clone())));
            return full;
        }
        self.set_state(flow, FlowState::Listening);
        let text = format!("Asking the HomeWizard P1 meter at {}.", ask.host);
        // The meters added by API v2, each with its certificate and token: a
        // meter added again is asked with its own, with no press of its
        // button.
        let known: Vec<(String, String)> = self
            .store
            .meters
            .iter()
            .filter_map(|e| {
                let token = self.private.token_for(&e.id, &e.link)?;
                match &e.link {
                    Link::HomeWizard { certificate, .. } => Some((certificate.clone(), token)),
                    _ => None,
                }
            })
            .collect();
        // A file of keys that could not be read is read again; while it
        // cannot be, no key is kept, and a meter of API v2 is not added.
        if self.private_unread.is_some()
            && let Ok(p) = crate::store::load_private(&self.dir)
        {
            self.private = p;
            self.private_unread = None;
            self.report_health();
        }
        let keep = match &self.private_unread {
            Some(why) => Err(why.clone()),
            None => {
                // The name is used whether or not it could be written; a
                // key not kept is said when the meter is added.
                let (_, made) = self.private.name();
                if made {
                    let _ = self.save_private();
                }
                Ok(())
            }
        };
        let name = self.private.name().0;
        let (tx, flow, button) = (self.events_tx.clone(), flow.to_owned(), self.button);
        tokio::spawn(async move {
            let press = {
                let (tx, flow) = (tx.clone(), flow.clone());
                move |at: String| {
                    let _ = tx.try_send(Event::Press {
                        flow: flow.clone(),
                        at,
                    });
                }
            };
            let result = ask_homewizard(&ask, &known, &name, keep, button, press).await;
            let _ = tx.send(Event::Heard { flow, result }).await;
        });
        Step::progress("Listening to the meter", Some(text), 0.0)
    }

    /// The link of a meter already added that `link` reaches too.
    fn already(&self, link: &Link) -> Option<Link> {
        self.store
            .meters
            .iter()
            .find(|e| e.link.same(link))
            .map(|e| e.link.clone())
    }

    pub(crate) fn event(&mut self, e: Event) {
        let (flow, state, step) = match e {
            Event::Found { flow, found } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = pick_step(&found, &|f| self.found_taken(f));
                (flow, FlowState::Pick(found), step)
            }
            Event::Heard { flow, result } => {
                let step = match result {
                    Ok((link, token, m)) => self.added(link, token, *m),
                    Err(why) => failed(why),
                };
                (flow, FlowState::Ended(Box::new(step.clone())), step)
            }
            Event::Press { flow, at } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Listening))
                {
                    return;
                }
                let step = Step::progress(
                    "Press the button on the P1 meter",
                    Some(format!(
                        "The HomeWizard P1 meter at {at} gives HomeSM its key when its button is pressed once. HomeSM waits up to {} seconds.",
                        self.button.as_secs().max(1)
                    )),
                    0.0,
                );
                (flow, FlowState::Listening, step)
            }
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// A meter's kept entry `i` reached by a new connection (and a new
    /// token): it is read there, the same device. Why its token could not be
    /// kept, if it could not.
    fn moved_to(&mut self, i: usize, link: &Link, token: Option<String>) -> Option<String> {
        let mut unkept = None;
        let id = self.store.meters[i].id.clone();
        let mut changed = self.store.meters[i].link != *link;
        self.store.meters[i].link = link.clone();
        if let (
            Some(t),
            Link::HomeWizard {
                serial, certificate, ..
            },
        ) = (token, link)
        {
            let kept = Kept {
                token: Secret(t),
                serial: serial.clone(),
                certificate: certificate.clone(),
            };
            if self.private.tokens.get(&id) != Some(&kept) {
                self.private.tokens.insert(id.clone(), kept);
                unkept = self.save_private().err();
                changed = true;
            }
        }
        if changed {
            self.save();
            self.restart(&id);
        }
        unkept
    }

    /// A meter heard: added; for a HomeWizard P1 meter at a new address or
    /// a new HomeWizard P1 meter on the same smart meter, the same device
    /// read there.
    fn added(&mut self, link: Link, token: Option<String>, m: Measurement) -> Step {
        if let Some(i) = self.store.meters.iter().position(|e| e.link.same(&link)) {
            let kept = self.store.meters[i].link.clone();
            if !takes_over(&kept, &link) {
                return Step::done(
                    "This meter is already here",
                    Some(format!(
                        "It is read on {} by its API v2, which stays.",
                        kept.shown()
                    )),
                );
            }
            let unkept = self.moved_to(i, &link, token);
            return Step::done(
                "This meter is already here",
                Some(format!("It is read on {}.{}", link.shown(), unkept_words(unkept))),
            );
        }
        // The same meter on another connection (a bridge's other address, a
        // splitter's second port): its equipment id says so, so that its
        // energy is not counted twice. A new HomeWizard P1 meter on it takes
        // the old one's place.
        if let Some(i) = m.equipment.as_deref().and_then(|id| {
            self.store
                .meters
                .iter()
                .position(|e| !e.seen.equipment.is_empty() && e.seen.equipment == id)
        }) {
            let kept = self.store.meters[i].clone();
            let both =
                matches!(kept.link, Link::HomeWizard { .. }) && matches!(link, Link::HomeWizard { .. });
            if both && takes_over(&kept.link, &link) {
                let unkept = self.moved_to(i, &link, token);
                return Step::done(
                    "This meter is already here",
                    Some(format!(
                        "Its equipment id, {}, is that of the meter read on {}: it is read on {} from now on.{}",
                        kept.seen.equipment,
                        kept.link.shown(),
                        link.shown(),
                        unkept_words(unkept)
                    )),
                );
            }
            return Step::done(
                "This meter is already here",
                Some(format!(
                    "Its equipment id, {}, is that of the meter read on {}.",
                    kept.seen.equipment,
                    kept.link.shown()
                )),
            );
        }
        if let Some(full) = self.room() {
            return full;
        }
        let id = format!("p1_{}", homesm_base::ids::random(10));
        let mut meter = Meter::new(id.clone(), Seen::default(), link.reached());
        meter.update(&m, homesm_base::time::now_ms());
        let entry = Entry {
            id: id.clone(),
            link: link.clone(),
            seen: meter.seen.clone(),
        };
        let mut text = summary(&meter.seen, &link);
        self.store.meters.push(entry.clone());
        self.save();
        if let (
            Some(t),
            Link::HomeWizard {
                serial, certificate, ..
            },
        ) = (token, &link)
        {
            self.private.tokens.insert(
                id.clone(),
                Kept {
                    token: Secret(t),
                    serial: serial.clone(),
                    certificate: certificate.clone(),
                },
            );
            text.push_str(&unkept_words(self.save_private().err()));
        }
        self.start_meter(&entry);
        // The telegram heard is the device's first.
        self.on_telegram(&id, &m);
        tracing::info!("added {id}: {}", link.shown());
        Step::done("Added the smart meter", Some(text))
    }
}

/// How often API v2 is asked for a token while the person goes to the
/// meter's button.
const PRESS_EVERY: Duration = Duration::from_secs(1);

/// A HomeWizard P1 meter asked: by API v2 when it answers so, its
/// certificate kept at this first contact and HomeSM's token (made for
/// `name`) when its button is pressed (`press` is told it waits for it), or
/// the token of the meter of the same certificate among `known`, when the
/// meter takes it for its measurement. By API v1 only when it was not found by v2's service and
/// v2's port refused the connection or did not speak TLS: any other
/// failure of v2 is said, and why.
async fn ask_homewizard(
    ask: &Ask,
    known: &[(String, String)],
    name: &str,
    keep: Result<(), String>,
    button: Duration,
    press: impl Fn(String),
) -> Result<Heard2, String> {
    let (trust, learned) = Trust::learn();
    let first = Way::v2(ask.host.clone(), ask.v2, trust, None);
    let at = first.at();
    if !ask.found_v2 {
        match homewizard::speaks_tls(&ask.host, ask.v2).await {
            Ok(()) => {}
            Err(homewizard::NoTls::NotThere(_)) => return ask_v1(ask).await,
            Err(homewizard::NoTls::Silent(why)) => return Err(silent(why, &at)),
        }
    }
    let info = match homewizard::ask_info(&first).await {
        Ok(i) => Some(i),
        // It wants a token for what it is, too.
        Err(Failure::Refused) => None,
        Err(e) => return Err(homewizard::v2_failed(&e, &at)),
    };
    let certificate = learned.lock().ok().and_then(|c| c.clone()).unwrap_or_default();
    let pinned =
        |token: Option<String>| Way::v2(ask.host.clone(), ask.v2, Trust::Pin(certificate.clone()), token);
    // A meter added before, known by its certificate: its own token, when
    // it still takes it for its measurement (`GET /api` may answer without
    // any); one refused or failing, and its button is asked for.
    let mut kept = None;
    for (_, t) in known
        .iter()
        .filter(|(c, _)| !certificate.is_empty() && *c == certificate)
    {
        if let Ok(m) = homewizard::read(&pinned(Some(t.clone()))).await {
            kept = Some((t.clone(), m));
            break;
        }
    }
    let (token, read) = match (kept, keep) {
        (Some((t, m)), _) => (t, Some(m)),
        // No key can be kept now: none is made.
        (None, Err(why)) => {
            return Err(format!(
                "HomeSM cannot keep the key of the HomeWizard P1 meter at {at} now: {why}. Fix or remove the file, then add the meter again."
            ));
        }
        (None, Ok(())) => {
            press(at.clone());
            let until = tokio::time::Instant::now() + button;
            loop {
                match homewizard::make_token(&pinned(None), name).await {
                    Ok(t) => break (t, None),
                    Err(Failure::NotPressed) if tokio::time::Instant::now() + PRESS_EVERY < until => {
                        tokio::time::sleep(PRESS_EVERY).await;
                    }
                    Err(Failure::NotPressed) => {
                        return Err(format!(
                            "{} Start again and press it once while HomeSM waits for it.",
                            Failure::NotPressed.words(&at)
                        ));
                    }
                    Err(e) => return Err(homewizard::v2_failed(&e, &at)),
                }
            }
        }
    };
    let way = pinned(Some(token.clone()));
    let info = match info {
        Some(i) => i,
        None => homewizard::ask_info(&way)
            .await
            .map_err(|e| homewizard::v2_failed(&e, &at))?,
    };
    let m = match read {
        Some(m) => m,
        None => homewizard::read(&way)
            .await
            .map_err(|e| homewizard::v2_failed(&e, &at))?,
    };
    let link = Link::HomeWizard {
        host: ask.host.clone(),
        port: ask.v2,
        serial: info.serial,
        v2: true,
        certificate,
    };
    Ok((link, Some(token), Box::new(m)))
}

/// What a set-up's last step adds when a meter's key could not be kept.
fn unkept_words(why: Option<String>) -> String {
    why.map(|w| {
        format!(" HomeSM could not keep its key ({w}): it is read until the module starts again, then refused until it is added again.")
    })
    .unwrap_or_default()
}

/// What is said when nothing answered at API v2's port, or its handshake
/// did not finish: nothing answered as a P1 meter.
fn silent(why: String, at: &str) -> String {
    Failure::Unreachable(why).words(at)
}

/// A HomeWizard P1 meter asked by its API v1.
async fn ask_v1(ask: &Ask) -> Result<Heard2, String> {
    let way = Way::v1(ask.host.clone(), ask.v1);
    let at = way.at();
    let info = homewizard::ask_info(&way).await.map_err(|e| e.words(&at))?;
    let m = homewizard::read(&way).await.map_err(|e| e.words(&at))?;
    let link = Link::HomeWizard {
        host: ask.host.clone(),
        port: ask.v1,
        serial: info.serial,
        v2: false,
        certificate: String::new(),
    };
    Ok((link, None, Box::new(m)))
}

/// Listens on each link in turn for a first telegram.
async fn probe(tries: Vec<Link>, wait: Duration) -> Result<Heard2, String> {
    let mut last = String::from("Nothing was tried.");
    for link in tries {
        match link::listen_on(&link, wait).await {
            Heard::Telegram(m) => return Ok((link, None, m)),
            Heard::Failed(why) => return Err(heard_words(&Heard::Failed(why), &link, wait)),
            other => last = heard_words(&other, &link, wait),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn what_was_added_is_said() {
        let seen = Seen {
            maker: "Iskra".into(),
            model: "MT382-1000".into(),
            protocol: "DSMR 5.0".into(),
            phases: 0b111,
            channels: vec![crate::meter::SeenChannel {
                channel: 1,
                medium: crate::measure::Medium::Gas,
                part: "gas".into(),
                id: String::new(),
            }],
            ..Default::default()
        };
        let link = Link::Serial {
            port: "/dev/ttyUSB0".into(),
            baud: 115_200,
            framing: "8N1".into(),
        };
        assert_eq!(
            summary(&seen, &link),
            "Iskra MT382-1000 (DSMR 5.0) on /dev/ttyUSB0 at 115,200 baud, 8N1: its power is read with every telegram and its energy as it counts, each of its 3 phases too; the gas meter on its channel 1."
        );
        // A HomeWizard P1 meter's address: the port typed for both API
        // versions, else each its own, an IPv6 address's too.
        for (typed, want) in [
            ("192.168.1.30", ("192.168.1.30", 443, 80)),
            ("192.168.1.30:8080", ("192.168.1.30", 8080, 8080)),
            ("fd00::2", ("fd00::2", 443, 80)),
            ("[fd00::2]:8443", ("fd00::2", 8443, 8443)),
        ] {
            let got = typed_ports(typed).unwrap();
            assert_eq!((got.0.as_str(), got.1, got.2), want, "{typed}");
        }
        // Nothing answering at API v2's port is said as nothing answering.
        let words = silent("127.0.0.1:443 did not answer".into(), "127.0.0.1:443");
        assert!(
            words.starts_with("Nothing answered as a HomeWizard P1 meter at 127.0.0.1:443"),
            "{words}"
        );
        // The bridge's form names the usual ports.
        let form = serde_json::to_value(bridge_form(None, None)).unwrap();
        assert!(form.to_string().contains("port 6638"), "{form}");
        assert!(form.to_string().contains("ser2net"), "{form}");
        let words = heard_words(&Heard::OnlyBad(Bad::Checksum, 3), &link, Duration::from_secs(12));
        assert!(words.contains("checksum"), "{words}");
        let words = heard_words(
            &Heard::Failed("HomeSM may not open x".into()),
            &link,
            Duration::from_secs(12),
        );
        assert_eq!(words, "HomeSM may not open x.");
    }
}
