//! The set-up conversations: `add` (a search of the network, a list of the
//! devices that answered with "Enter an address", a form for an address and
//! a web password, a first read of the device, then, while HomeSM's own
//! broker is set, the offer to move the device to it) and `broker` (the MQTT
//! broker the devices may report through).

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use homesm_modkit::mdns::{self, Answer};
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use tokio::sync::mpsc;

use crate::api::{self, Profile};
use crate::broker::ToBroker;
use crate::device::ToDevice;
use crate::store::{Broker, Stored};
use crate::{MAX_DEVICES, Module, broker, http};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 253;
/// Tasmota's web password is at most 32 characters; a broker's may be
/// longer.
const MAX_PASSWORD: usize = 32;
const MAX_BROKER_PASSWORD: usize = 128;
const MAX_USER: usize = 64;
const HTTP_SERVICE: &str = "_http._tcp.local";
/// The longest device topic given an account of its own.
const MAX_TOPIC: usize = 64;

/// A device someone can pick.
#[derive(Debug, Clone)]
pub struct Found {
    pub host: String,
    /// Its MAC address and name, when it answered without a password.
    pub mac: Option<String>,
    pub name: String,
    pub protected: bool,
}

/// What searches, first reads and broker tests tell the module.
pub enum Event {
    Found {
        flow: String,
        devices: Vec<Found>,
    },
    Probed {
        flow: String,
        host: String,
        password: Option<String>,
        result: Box<Result<(String, Profile), Probe>>,
    },
    Tested {
        flow: String,
        broker: Broker,
        result: Result<(), String>,
    },
    /// A device set to report through HomeSM's own broker, at the address
    /// it now reports to, or why not.
    Moved {
        flow: String,
        device: Box<Probed>,
        result: Result<String, String>,
    },
}

/// A device read for the first time, not yet added.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub mac: String,
    pub password: Option<String>,
    pub profile: Profile,
}

/// Why a first read did not add the device.
#[derive(Debug, Clone)]
pub enum Probe {
    NeedsPassword,
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Password(String),
    Connecting,
    /// Whether the device just read should report through HomeSM's broker.
    HomeBroker(Box<Probed>),
    /// HomeSM's own broker or another one (when HomeSM's runs on this machine).
    BrokerChoice,
    BrokerForm,
    Testing,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

/// `host` or `host:port` of a device that answered as Tasmota: its
/// `_http._tcp` instance is named `tasmota-…` (when its mDNS is on).
fn pick(from: IpAddr, a: &Answer) -> Option<(String, String)> {
    let i = a
        .of(HTTP_SERVICE)
        .find(|i| i.name.to_ascii_lowercase().starts_with("tasmota"))?;
    let host = a.ipv4(from)?.to_string();
    let host = match i.port {
        Some(80) | None => host,
        Some(p) => format!("{host}:{p}"),
    };
    Some((host.clone(), host))
}

/// Finds devices with mDNS and asks each what it is.
pub async fn search(wait: Duration) -> Vec<Found> {
    let hosts = mdns::discover(&[HTTP_SERVICE], wait, pick)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        });
    let asks = hosts.into_iter().map(|host| async move {
        match http::command(&host, None, "Status 0").await {
            Ok(v) => {
                let mac = api::hex12(v["StatusNET"]["Mac"].as_str()?)?;
                let p = Profile::build(&v, None);
                Some(Found {
                    name: title(&p, &host),
                    mac: Some(mac),
                    host,
                    protected: false,
                })
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Some(Found {
                name: host.clone(),
                host,
                mac: None,
                protected: true,
            }),
            Err(_) => None,
        }
    });
    futures_util::future::join_all(asks)
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// What a person calls it: its own name, its first output's, or its
/// address.
fn title(p: &Profile, host: &str) -> String {
    p.name
        .clone()
        .or_else(|| p.labels.values().next().cloned())
        .unwrap_or_else(|| format!("Tasmota at {host}"))
}

/// Reads a device as it will be read later: `Status 0` and `FullTopic`.
pub async fn probe(host: &str, password: Option<&str>) -> Result<(String, Profile), Probe> {
    let status = match http::command(host, password, "Status 0").await {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return Err(match password {
                None => Probe::NeedsPassword,
                Some(_) => Probe::Failed(format!("The device at {host} did not accept the password.")),
            });
        }
        Err(e) if e.kind() == io::ErrorKind::InvalidData || e.kind() == io::ErrorKind::NotFound => {
            return Err(Probe::Failed(format!(
                "{host} answered, but not as a Tasmota device."
            )));
        }
        Err(e) => return Err(Probe::Failed(format!("No device answered at {host}: {e}."))),
    };
    let Some(mac) = status["StatusNET"]["Mac"].as_str().and_then(api::hex12) else {
        return Err(Probe::Failed(format!(
            "{host} answered, but not as a Tasmota device."
        )));
    };
    let full = http::command(host, password, "FullTopic")
        .await
        .ok()
        .and_then(|v| v["FullTopic"].as_str().map(str::to_owned));
    let p = Profile::build(&status, full.as_deref());
    if p.relays.is_empty() && p.light.is_none() && !p.has_sensors() {
        return Err(Probe::Failed(format!(
            "{} has no relay, light, energy meter or sensor this module reads.",
            title(&p, host)
        )));
    }
    Ok((mac, p))
}

/// The name of a device's account on HomeSM's own broker.
pub fn account_name(mac: &str) -> String {
    format!("tasmota-{mac}")
}

/// A topic that can stand in an account's topic filters.
fn plain_topic(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_TOPIC
        && !t.contains(['/', '+', '#', '$'])
        && !t.contains(char::is_whitespace)
}

/// Makes the device an account on HomeSM's own broker, limited to its own
/// topics, and sets the broker's address and that login in the device with
/// one command (after which it restarts). The address it reports to.
async fn move_home(tx: &mpsc::Sender<ToBroker>, d: &Probed) -> Result<String, String> {
    let address = homesm_modkit::lan::default_route_ipv4()
        .ok_or("this machine's network address is not known")?
        .to_string();
    let name = account_name(&d.mac);
    let topic = &d.profile.topic;
    let account = json!({
        "name": name,
        "publish": [
            format!("tele/{topic}/#"),
            format!("stat/{topic}/#"),
            format!("tasmota/discovery/{}/#", d.mac.to_ascii_uppercase())
        ],
        "subscribe": [format!("cmnd/{topic}/#"), "cmnd/tasmotas/#"],
        "note": format!("Tasmota {topic}, made by the Tasmota module")
    });
    let mut body = Map::new();
    body.insert("command".into(), "set_account".into());
    body.insert("account".into(), account);
    let answer = broker::ask(tx, body).await?;
    let password = answer["password"]
        .as_str()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)))
        .ok_or("HomeSM's MQTT broker gave no password")?;
    let port = answer["port"].as_u64().unwrap_or(1883);
    let cmd = format!(
        "Backlog SetOption3 1; MqttHost {address}; MqttPort {port}; MqttUser {name}; MqttPassword {password}"
    );
    match http::command(&d.host, d.password.as_deref(), &cmd).await {
        Ok(_) => Ok(address),
        Err(e) => {
            let _ = tx.try_send(ToBroker::Control {
                body: broker::remove_account(&name),
                reply: None,
            });
            Err(format!("the device did not take its MQTT settings: {e}"))
        }
    }
}

fn home_step(p: &Profile, text: Option<String>) -> Step {
    let elsewhere = !p.mqtt_host.is_empty();
    let now = if elsewhere {
        format!(
            " It reports to the MQTT broker at {} now, which would no longer hear it.",
            p.mqtt_host
        )
    } else {
        String::new()
    };
    let yes = Choice::new("yes", "Yes").text(
        "HomeSM makes the device a login of its own, limited to its own topics, and sets it in \
         the device, which restarts once."
            .to_owned(),
    );
    let no = Choice::new("no", "No").text(if elsewhere {
        "Its state is read over HTTP, and it keeps its broker.".to_owned()
    } else {
        "Its state is read over HTTP.".to_owned()
    });
    Step::choice(
        "Report through HomeSM's MQTT broker?",
        Some(text.unwrap_or_else(|| {
            format!("Through HomeSM's MQTT broker every change of the device comes at once.{now}")
        })),
        // A device that has a broker keeps it unless the person moves it.
        if elsewhere { vec![no, yes] } else { vec![yes, no] },
    )
}

fn failed(text: String) -> Step {
    Step::error("The device was not added", Some(text))
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or host name, as its web page or your router shows it, and its web \
             password if it has one."
                .into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.50 or tasmota-1bba5c-6748.local"
                },
                "password": {
                    "type": "string", "title": "Web password", "format": "password",
                    "maxLength": MAX_PASSWORD,
                    "description": "Only for a device protected by a web password"
                }
            }
        }),
    )
}

fn password_step(host: &str, text: Option<String>) -> Step {
    Step::form(
        "The device's web password",
        Some(text.unwrap_or_else(|| {
            format!(
                "The device at {host} is protected by a web password. Enter the one set on its page \
                 Configuration, Other."
            )
        })),
        json!({
            "type": "object",
            "required": ["password"],
            "properties": {
                "password": {
                    "type": "string", "title": "Web password", "format": "password",
                    "minLength": 1, "maxLength": MAX_PASSWORD
                }
            }
        }),
    )
}

fn broker_step(current: Option<&Broker>, text: Option<String>) -> Step {
    let host = current.map(|b| b.host.clone()).unwrap_or_default();
    let port = current.map_or(1883, |b| b.port);
    let user = current.map(|b| b.user.clone()).unwrap_or_default();
    Step::form(
        "The MQTT broker",
        Some(text.unwrap_or_else(|| {
            "Devices that use this broker report every change through it, and are not read over \
             HTTP. Its address must be the one set in the devices (Configuration, MQTT). An empty \
             address removes the broker; an empty password keeps the one saved."
                .into()
        })),
        json!({
            "type": "object",
            "order": ["host", "port", "user", "password"],
            "properties": {
                "host": {"type": "string", "title": "Address", "maxLength": MAX_ADDRESS, "default": host},
                "port": {"type": "integer", "title": "Port", "minimum": 1, "maximum": 65535, "default": port},
                "user": {"type": "string", "title": "User name", "maxLength": MAX_USER, "default": user},
                "password": {
                    "type": "string", "title": "Password", "format": "password",
                    "maxLength": MAX_BROKER_PASSWORD
                }
            }
        }),
    )
}

fn broker_choice_step(current: Option<&Broker>, text: Option<String>) -> Step {
    let now = match current {
        Some(b) if b.home => " HomeSM's broker is the one set now.".to_owned(),
        Some(b) => format!(" The broker at {}:{} is set now.", b.host, b.port),
        None => String::new(),
    };
    Step::choice(
        "Which MQTT broker?",
        Some(text.unwrap_or_else(|| format!("Devices that use the broker report every change through it.{now}"))),
        vec![
            Choice::new("home", "HomeSM's MQTT broker").text(
                "The broker of this machine (the module \"MQTT broker\" must be on); devices whose MQTT host is this machine's address use it."
                    .to_owned(),
            ),
            Choice::new("other", "Another broker").text("A broker of your own, by its address.".to_owned()),
            Choice::new("none", "No broker").text("Every device's state is read over HTTP.".to_owned()),
        ],
    )
}

/// The id a person picked: `{"choice": id}`, or `id`, or a single text.
fn picked(input: &Map<String, Value>) -> Option<String> {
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

fn text_field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max && !a.contains(char::is_whitespace))
        .map(str::to_owned)
}

fn password(input: &Map<String, Value>, max: usize) -> Option<String> {
    input
        .get("password")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty() && p.len() <= max)
        .map(str::to_owned)
}

impl Module {
    pub(crate) fn event(&mut self, e: Event) {
        let (flow, state, step) = match e {
            Event::Found { flow, devices } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = self.pick_step(&devices, None);
                (flow, FlowState::Pick(devices), step)
            }
            Event::Probed {
                flow,
                host,
                password,
                result,
            } => match *result {
                Ok((mac, profile)) if self.offers_home(&profile) => {
                    let step = home_step(&profile, None);
                    let d = Probed {
                        host,
                        mac,
                        password,
                        profile,
                    };
                    (flow, FlowState::HomeBroker(Box::new(d)), step)
                }
                Ok((mac, profile)) => {
                    let step = self.add(&host, mac, password, profile, None);
                    (flow, FlowState::Ended(Box::new(step.clone())), step)
                }
                Err(Probe::NeedsPassword) => (
                    flow,
                    FlowState::Password(host.clone()),
                    password_step(&host, None),
                ),
                Err(Probe::Failed(why)) => {
                    let step = failed(why);
                    (flow, FlowState::Ended(Box::new(step.clone())), step)
                }
            },
            Event::Moved { flow, device, result } => {
                let d = *device;
                let (profile, note) = match result {
                    Ok(address) => {
                        tracing::info!("{} reports through HomeSM's MQTT broker", d.profile.topic);
                        let mut p = d.profile;
                        p.mqtt_host = address;
                        (
                            p,
                            "It restarts once, then reports through HomeSM's MQTT broker.".to_owned(),
                        )
                    }
                    Err(why) => {
                        tracing::warn!("{} was not moved to HomeSM's MQTT broker: {why}", d.profile.topic);
                        (
                            d.profile,
                            format!("It was not moved to HomeSM's MQTT broker: {why}."),
                        )
                    }
                };
                let step = self.add(&d.host, d.mac, d.password, profile, Some(note));
                (flow, FlowState::Ended(Box::new(step.clone())), step)
            }
            Event::Tested { flow, broker, result } => match result {
                Ok(()) => {
                    let place = broker::place_of(&broker);
                    self.set_broker(Some(broker));
                    let step = Step::done(
                        "The broker is set",
                        Some(format!(
                            "Connected to {place}. Devices that use it report through it from now on."
                        )),
                    );
                    (flow, FlowState::Ended(Box::new(step.clone())), step)
                }
                Err(why) if broker.home => (
                    flow,
                    FlowState::BrokerChoice,
                    broker_choice_step(
                        self.store.broker.as_ref(),
                        Some(format!(
                            "{why}. Turn on the module \"MQTT broker\" first, or choose another broker."
                        )),
                    ),
                ),
                Err(why) => (
                    flow,
                    FlowState::BrokerForm,
                    broker_step(
                        self.store.broker.as_ref(),
                        Some(format!("{why}. Check it and try again.")),
                    ),
                ),
            },
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// HomeSM's own broker is set and connected, and the device just read
    /// does not report through it but could.
    fn offers_home(&self, p: &Profile) -> bool {
        self.store.broker.as_ref().is_some_and(|b| b.home)
            && matches!(self.broker_state, Some(Ok(())))
            && p.default_topics
            && plain_topic(&p.topic)
            && !self.uses_broker(p)
    }

    /// Asks HomeSM's own broker for the device's account in the background;
    /// the outcome comes as `Event::Moved`.
    fn move_device(&mut self, flow_id: &str, d: Box<Probed>) -> Step {
        let Some(tx) = self.home_broker() else {
            let step = self.add(
                &d.host,
                d.mac,
                d.password,
                d.profile,
                Some("HomeSM's MQTT broker is no longer set.".into()),
            );
            self.set_state(flow_id, FlowState::Ended(Box::new(step.clone())));
            return step;
        };
        self.set_state(flow_id, FlowState::Connecting);
        let events = self.events_tx.clone();
        let flow = flow_id.to_owned();
        tokio::spawn(async move {
            let result = move_home(&tx, &d).await;
            let _ = events
                .send(Event::Moved {
                    flow,
                    device: d,
                    result,
                })
                .await;
        });
        Step::progress(
            "Setting up the device",
            Some("Making its login on HomeSM's MQTT broker.".into()),
            0.0,
        )
    }

    /// Adds a device, or gives a device already here its new address and
    /// password. `note` ends the text of the step.
    fn add(
        &mut self,
        host: &str,
        mac: String,
        password: Option<String>,
        profile: Profile,
        note: Option<String>,
    ) -> Step {
        let id = api::device_id(&mac);
        let name = title(&profile, host);
        let note = note.map(|n| format!(" {n}")).unwrap_or_default();
        let how = if self.uses_broker(&profile) {
            "Its changes come through the MQTT broker.".to_owned()
        } else {
            format!(
                "Its state is read every {} seconds.",
                crate::device::POLL.as_secs()
            )
        };
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            s.host = host.to_owned();
            s.password = password.clone();
            s.profile = profile;
            self.save();
            if let Some(h) = self.devices.get(&id) {
                let _ = h.tx.try_send(ToDevice::Host(host.to_owned()));
                let _ = h.tx.try_send(ToDevice::Password(password));
            }
            self.watch();
            return Step::done(
                format!("{name} is already here"),
                Some(format!("Its address is {host} now.{note}")),
            );
        }
        if self.devices.len() >= MAX_DEVICES {
            return failed(format!("This module serves at most {MAX_DEVICES} devices."));
        }
        let s = Stored {
            id: id.clone(),
            mac,
            host: host.to_owned(),
            password,
            profile,
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn(&s);
        self.watch();
        tracing::info!("added {id} at {host}");
        Step::done(
            format!("Added {name}"),
            Some(format!("Tasmota at {host}. {how}{note}")),
        )
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let mut notes = vec![f.host.clone()];
                if f.protected {
                    notes.push("protected by a web password".into());
                }
                if f.mac
                    .as_ref()
                    .is_some_and(|m| self.devices.contains_key(&api::device_id(m)))
                {
                    notes.push("already added".into());
                }
                Choice::new(format!("host:{}", f.host), f.name.clone()).text(notes.join(", "))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => {
                    "No Tasmota device answered on this network; most do not announce themselves.".to_owned()
                }
                1 => "One device answered.".to_owned(),
                n => format!("{n} devices answered."),
            })
        });
        Step::choice("Which device?", text, choices)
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

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of devices cannot be read", Some(why.clone())),
            ));
        }
        match p.flow.as_str() {
            "add" => {
                let flow_id = self.open(FlowState::Searching);
                let tx = self.events_tx.clone();
                let wait = self.discovery;
                let id = flow_id.clone();
                tokio::spawn(async move {
                    let devices = search(wait).await;
                    let _ = tx.send(Event::Found { flow: id, devices }).await;
                });
                Ok(SetupStep::new(
                    flow_id,
                    Step::progress(
                        "Looking for Tasmota devices",
                        Some("Asking the network for a few seconds.".into()),
                        0.0,
                    ),
                ))
            }
            "broker" => {
                if self.mqtt_socket.is_some() {
                    let flow_id = self.open(FlowState::BrokerChoice);
                    return Ok(SetupStep::new(
                        flow_id,
                        broker_choice_step(self.store.broker.as_ref(), None),
                    ));
                }
                let flow_id = self.open(FlowState::BrokerForm);
                Ok(SetupStep::new(
                    flow_id,
                    broker_step(self.store.broker.as_ref(), None),
                ))
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {other}: add, broker"),
            )),
        }
    }

    fn connect(&mut self, flow_id: &str, host: String, password: Option<String>) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let step = Step::progress("Connecting", Some(format!("Asking the device at {host}.")), 0.0);
        tokio::spawn(async move {
            let result = Box::new(probe(&host, password.as_deref()).await);
            let _ = tx
                .send(Event::Probed {
                    flow,
                    host,
                    password,
                    result,
                })
                .await;
        });
        step
    }

    fn broker_choice(&mut self, flow_id: &str, input: &Map<String, Value>) -> Step {
        match picked(input).as_deref() {
            Some("other") => {
                self.set_state(flow_id, FlowState::BrokerForm);
                broker_step(self.store.broker.as_ref(), None)
            }
            Some("none") => {
                let had = self.store.broker.is_some();
                self.set_broker(None);
                let step = Step::done(
                    if had {
                        "The broker is removed"
                    } else {
                        "No broker is set"
                    },
                    Some("Every device's state is read over HTTP.".into()),
                );
                self.set_state(flow_id, FlowState::Ended(Box::new(step.clone())));
                step
            }
            Some("home") => {
                let b = Broker {
                    home: true,
                    host: String::new(),
                    port: 0,
                    user: String::new(),
                    password: String::new(),
                };
                self.test_broker(flow_id, b)
            }
            _ => broker_choice_step(
                self.store.broker.as_ref(),
                Some("Choose one of the brokers.".into()),
            ),
        }
    }

    /// Tries a broker in the background; the outcome comes as `Event::Tested`.
    fn test_broker(&mut self, flow_id: &str, b: Broker) -> Step {
        self.set_state(flow_id, FlowState::Testing);
        let step = Step::progress(
            "Connecting",
            Some(format!("Trying {}.", broker::place_of(&b))),
            0.0,
        );
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let socket = self.mqtt_socket.clone();
        tokio::spawn(async move {
            let result = broker::test(&b, socket.as_deref()).await;
            let _ = tx
                .send(Event::Tested {
                    flow,
                    broker: b,
                    result,
                })
                .await;
        });
        step
    }

    fn broker_answer(&mut self, flow_id: &str, input: &Map<String, Value>) -> Step {
        let host = input
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if host.is_empty() {
            let had = self.store.broker.is_some();
            self.set_broker(None);
            let step = Step::done(
                if had {
                    "The broker is removed"
                } else {
                    "No broker is set"
                },
                Some("Every device's state is read over HTTP.".into()),
            );
            self.set_state(flow_id, FlowState::Ended(Box::new(step.clone())));
            return step;
        }
        if host.len() > MAX_ADDRESS || host.contains(char::is_whitespace) {
            return broker_step(
                self.store.broker.as_ref(),
                Some("That address cannot be used.".into()),
            );
        }
        let port = input
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p > 0)
            .unwrap_or(1883);
        let user = text_field(input, "user", MAX_USER).unwrap_or_default();
        let password = password(input, MAX_BROKER_PASSWORD)
            .or_else(|| {
                // An empty password keeps the saved one for the same broker
                // and user.
                self.store
                    .broker
                    .as_ref()
                    .filter(|b| b.host == host && b.user == user)
                    .map(|b| b.password.clone())
            })
            .unwrap_or_default();
        let b = Broker {
            home: false,
            host,
            port,
            user,
            password,
        };
        self.test_broker(flow_id, b)
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let step = match flow.state.clone() {
            FlowState::Searching => {
                Step::progress("Looking for Tasmota devices", Some("Still looking.".into()), 0.0)
            }
            FlowState::Connecting | FlowState::Testing => {
                Step::progress("Connecting", Some("Still connecting.".into()), 0.0)
            }
            FlowState::Ended(step) => *step,
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found
                    .iter()
                    .find(|f| c.strip_prefix("host:") == Some(f.host.as_str()))
                {
                    Some(f) if f.protected => {
                        self.set_state(&flow_id, FlowState::Password(f.host.clone()));
                        password_step(&f.host, None)
                    }
                    Some(f) => self.connect(&flow_id, f.host.clone(), None),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => match text_field(&p.input, "address", MAX_ADDRESS) {
                None => address_step(Some("An address such as 192.168.1.50 is needed.".into())),
                Some(host) => self.connect(&flow_id, host, password(&p.input, MAX_PASSWORD)),
            },
            FlowState::Password(host) => match password(&p.input, MAX_PASSWORD) {
                None => password_step(&host, Some("The device's web password is needed.".into())),
                Some(pw) => self.connect(&flow_id, host, Some(pw)),
            },
            FlowState::HomeBroker(d) => match picked(&p.input).as_deref() {
                Some("yes") => self.move_device(&flow_id, d),
                Some("no") => {
                    let step = self.add(&d.host, d.mac, d.password, d.profile, None);
                    self.set_state(&flow_id, FlowState::Ended(Box::new(step.clone())));
                    step
                }
                _ => home_step(&d.profile, Some("Choose yes or no.".into())),
            },
            FlowState::BrokerChoice => self.broker_choice(&flow_id, &p.input),
            FlowState::BrokerForm => self.broker_answer(&flow_id, &p.input),
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_named_tasmota_count() {
        let from = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 40));
        let p = mdns::build::answer(HTTP_SERVICE, "tasmota-1BBA5C-6748", 80, &[], [192, 168, 1, 40]);
        let a = mdns::parse(&p, &[HTTP_SERVICE]).unwrap();
        assert_eq!(pick(from, &a).unwrap().1, "192.168.1.40");
        let p = mdns::build::answer(HTTP_SERVICE, "printer-office", 80, &[], [192, 168, 1, 41]);
        let a = mdns::parse(&p, &[HTTP_SERVICE]).unwrap();
        assert!(pick(from, &a).is_none());
    }

    #[test]
    fn only_plain_topics_get_an_account() {
        assert!(plain_topic("tasmota_1BBA5C"));
        for t in ["", "a/b", "a+", "#", "$SYS", "two words"] {
            assert!(!plain_topic(t), "{t}");
        }
        assert!(!plain_topic(&"x".repeat(65)));
        assert_eq!(account_name("cc50e31bba5c"), "tasmota-cc50e31bba5c");
    }

    #[test]
    fn a_device_with_a_broker_keeps_it_first() {
        let mut p = Profile::default();
        let s = home_step(&p, None);
        assert_eq!(s.choices.unwrap()[0].id, "yes");
        p.mqtt_host = "192.168.1.10".into();
        let s = home_step(&p, None);
        assert!(s.text.unwrap().contains("192.168.1.10"));
        assert_eq!(s.choices.unwrap()[0].id, "no");
    }

    #[test]
    fn forms_follow_the_protocol() {
        let s = broker_step(None, None);
        let f = s.form.unwrap();
        assert_eq!(f["properties"]["port"]["default"], 1883);
        assert_eq!(f["properties"]["password"]["format"], "password");
        let s = address_step(None);
        assert_eq!(s.form.unwrap()["properties"]["password"]["maxLength"], 32);
    }
}
