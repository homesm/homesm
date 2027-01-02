//! The `add` conversation: a search of the network, a list of the devices
//! that answered with "Enter an address", a form for an address and a
//! password, then a first connection to the device; it ends with the device
//! added or with what went wrong, in plain words.

use std::time::Duration;

use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::api;
use crate::device::ToDevice;
use crate::gen1::Basic;
use crate::probe::{self, Ident, ProbeError, Probed};
use crate::store::Stored;
use crate::{MAX_DEVICES, Module, mdns};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// The longest address and password taken.
const MAX_ADDRESS: usize = 253;
const MAX_PASSWORD: usize = 128;
/// The longest user name of a first-generation login.
const MAX_USER: usize = 64;

/// A device someone can pick: where it answered and what it said.
#[derive(Debug, Clone)]
pub struct Found {
    pub host: String,
    pub ident: Ident,
}

/// What searches and first connections tell the module.
pub enum Event {
    Found {
        flow: Option<String>,
        devices: Vec<Found>,
    },
    Probed {
        flow: String,
        host: String,
        result: Box<Result<Probed, ProbeError>>,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    /// The device at this address asks for its password (and, for the
    /// first generation, its user name).
    Password(String, bool),
    Connecting,
    /// The conversation ended with this step.
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

/// Finds devices with mDNS and asks each what it is.
pub async fn search(wait: Duration) -> Vec<Found> {
    let hosts = match mdns::discover(wait).await {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    };
    let probes = hosts.into_iter().map(|host| async move {
        let ident = probe::lookup(&host).await.ok()?;
        Some(Found { host, ident })
    });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect()
}

fn searching(text: &str) -> Step {
    Step::progress("Looking for Shelly devices", Some(text.into()), 0.0)
}

fn connecting(host: &str) -> Step {
    Step::progress("Connecting", Some(format!("Asking the device at {host}.")), 0.0)
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or host name, as the Shelly app shows it under Device information, \
             and its password if it is protected by one. A first-generation device on batteries \
             answers only while it is awake: press its button first."
                .into()
        })),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.50 or shellyplus1pm-441793d69718.local"
                },
                "password": {
                    "type": "string", "title": "Password", "format": "password",
                    "maxLength": MAX_PASSWORD,
                    "description": "Only for a device protected by a password"
                }
            }
        }),
    )
}

fn password_step(title: &str, host: &str, text: Option<String>, gen1: bool) -> Step {
    let password = json!({
        "type": "string", "title": "Password", "format": "password",
        "minLength": 1, "maxLength": MAX_PASSWORD
    });
    let form = if gen1 {
        json!({
            "type": "object",
            "required": ["password"],
            "order": ["user", "password"],
            "properties": {
                "user": {
                    "type": "string", "title": "User name", "default": probe::DEFAULT_USER,
                    "minLength": 1, "maxLength": MAX_USER
                },
                "password": password
            }
        })
    } else {
        json!({
            "type": "object",
            "required": ["password"],
            "properties": { "password": password }
        })
    };
    let asked = if gen1 {
        format!(
            "{title} at {host} is protected by a login. Enter the user name and password set in its web \
             page under Internet & Security, Restricted login."
        )
    } else {
        format!("{title} at {host} is protected by a password. Enter the one set in the Shelly app.")
    };
    Step::form("The device's password", Some(text.unwrap_or(asked)), form)
}

fn failed(text: String) -> Step {
    Step::error("The device was not added", Some(text))
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`, or a single
/// text field.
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

fn address(input: &Map<String, Value>) -> Option<String> {
    input
        .get("address")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= MAX_ADDRESS && !a.contains(char::is_whitespace))
        .map(str::to_owned)
}

fn user(input: &Map<String, Value>) -> Option<String> {
    input
        .get("user")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty() && u.len() <= MAX_USER)
        .map(str::to_owned)
}

fn password(input: &Map<String, Value>) -> Option<String> {
    input
        .get("password")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty() && p.len() <= MAX_PASSWORD)
        .map(str::to_owned)
}

impl Module {
    pub(crate) fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow: None, devices } => {
                let mut moved = false;
                for f in devices {
                    let id = api::device_id(f.ident.mac());
                    if !self.lost.contains(&id) {
                        continue;
                    }
                    if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id)
                        && s.host != f.host
                    {
                        s.host = f.host.clone();
                        moved = true;
                        if let Some(h) = self.devices.get(&id) {
                            let _ = h.tx.try_send(ToDevice::Host(f.host.clone()));
                        }
                    }
                }
                self.lost.clear();
                if moved {
                    self.save();
                }
            }
            Event::Found {
                flow: Some(flow_id),
                devices,
            } => {
                let searching = self
                    .flows
                    .get(&flow_id)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching));
                if !searching {
                    return;
                }
                let step = self.pick_step(&devices, None);
                self.set_state(&flow_id, FlowState::Pick(devices));
                self.notifier.setup_updated(SetupStep::new(flow_id, step));
            }
            Event::Probed { flow, host, result } => {
                let (state, step) = match *result {
                    Ok(p) => {
                        let step = self.add(&p);
                        (FlowState::Ended(Box::new(step.clone())), step)
                    }
                    Err(ProbeError::NeedsPassword(ident)) => (
                        FlowState::Password(host.clone(), ident.is_gen1()),
                        password_step(&ident.title(), &host, None, ident.is_gen1()),
                    ),
                    Err(ProbeError::Failed(why)) => {
                        let step = failed(why);
                        (FlowState::Ended(Box::new(step.clone())), step)
                    }
                };
                if self.flows.contains_key(&flow) {
                    self.set_state(&flow, state);
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
            }
        }
    }

    /// Adds a device, or gives a device already here its new address and
    /// password.
    fn add(&mut self, p: &Probed) -> Step {
        let id = api::device_id(p.ident.mac());
        let title = p.title.clone();
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            s.host = p.host.clone();
            s.profile = p.profile.clone();
            if p.gen1.is_some() {
                s.gen1 = p.gen1.clone();
            }
            self.save();
            self.set_secret(&id, p.secret.clone());
            self.set_basic(&id, p.basic.clone());
            if let Some(h) = self.devices.get(&id) {
                let _ = h.tx.try_send(ToDevice::Host(p.host.clone()));
                let _ = h.tx.try_send(ToDevice::Secret(p.secret.clone()));
                let _ = h.tx.try_send(ToDevice::Basic(p.basic.clone()));
            }
            return Step::done(
                format!("{title} is already here"),
                Some(format!("Its address is {} now.", p.host)),
            );
        }
        if self.devices.len() >= MAX_DEVICES {
            return failed(format!("This module serves at most {MAX_DEVICES} devices."));
        }
        let s = Stored {
            id: id.clone(),
            mac: p.ident.mac().to_owned(),
            host: p.host.clone(),
            profile: p.profile.clone(),
            gen1: p.gen1.clone(),
        };
        self.store.devices.push(s.clone());
        self.save();
        self.set_secret(&id, p.secret.clone());
        self.set_basic(&id, p.basic.clone());
        self.spawn(&s);
        tracing::info!("added {id} at {}", p.host);
        let mut text = format!("{} at {}.", p.ident.model_name(), p.host);
        if let Some(g) = p.gen1.as_ref().filter(|g| g.sleeps) {
            let hours = g.period_s / 3600;
            let every = if hours >= 2 {
                format!("every {hours} hours")
            } else {
                format!("every {} minutes", (g.period_s / 60).max(1))
            };
            text.push_str(&format!(
                " It runs on batteries and reports when it wakes up: when what it measures changes, \
                 and at least {every}."
            ));
        }
        Step::done(format!("Added {title}"), Some(text))
    }

    fn set_basic(&mut self, id: &str, basic: Option<Basic>) {
        let changed = match basic {
            Some(b) => self.secrets.basic.insert(id.to_owned(), b.clone()) != Some(b),
            None => self.secrets.basic.remove(id).is_some(),
        };
        if changed {
            self.save_secrets();
        }
    }

    fn set_secret(&mut self, id: &str, secret: Option<crate::rpc::Secret>) {
        let changed = match secret {
            Some(s) => self.secrets.devices.insert(id.to_owned(), s.clone()) != Some(s),
            None => self.secrets.devices.remove(id).is_some(),
        };
        if changed {
            self.save_secrets();
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let id = api::device_id(f.ident.mac());
                let mut notes = vec![f.host.clone(), f.ident.model_name()];
                if f.ident.auth() {
                    notes.push("protected by a password".into());
                }
                if self.devices.contains_key(&id) {
                    notes.push("already added".into());
                }
                Choice::new(id, f.ident.title()).text(notes.join(", "))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No Shelly device answered on this network.".to_owned(),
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
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of devices cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let id = flow_id.clone();
        tokio::spawn(async move {
            let devices = search(wait).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(id),
                    devices,
                })
                .await;
        });
        Ok(SetupStep::new(
            flow_id,
            searching("Asking the network for a few seconds."),
        ))
    }

    /// Connects to a device in the background; the outcome comes as
    /// `setup.updated`.
    fn connect(
        &mut self,
        flow_id: &str,
        host: String,
        password: Option<String>,
        user: Option<String>,
    ) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let step = connecting(&host);
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        tokio::spawn(async move {
            let result = Box::new(probe::probe(host.clone(), password, user).await);
            let _ = tx.send(Event::Probed { flow, host, result }).await;
        });
        step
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
            FlowState::Searching => searching("Still looking."),
            FlowState::Connecting => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Ended(step) => *step,
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found.iter().find(|f| api::device_id(f.ident.mac()) == c) {
                    Some(f) if f.ident.auth() => {
                        let gen1 = f.ident.is_gen1();
                        self.set_state(&flow_id, FlowState::Password(f.host.clone(), gen1));
                        password_step(&f.ident.title(), &f.host, None, gen1)
                    }
                    Some(f) => self.connect(&flow_id, f.host.clone(), None, None),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => match address(&p.input) {
                None => address_step(Some("An address such as 192.168.1.50 is needed.".into())),
                Some(host) => self.connect(&flow_id, host, password(&p.input), None),
            },
            FlowState::Password(host, gen1) => match password(&p.input) {
                None => password_step(
                    "The device",
                    &host,
                    Some("The device's password is needed.".into()),
                    gen1,
                ),
                Some(pw) => self.connect(&flow_id, host, Some(pw), user(&p.input)),
            },
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn inputs_are_read() {
        assert_eq!(
            picked(&m(json!({"choice": "address"}))).as_deref(),
            Some("address")
        );
        assert_eq!(
            picked(&m(json!({"x": "shelly_441793d69718"}))).as_deref(),
            Some("shelly_441793d69718")
        );
        assert_eq!(picked(&m(json!({}))), None);
        assert_eq!(
            address(&m(json!({"address": " 192.168.1.70 "}))).as_deref(),
            Some("192.168.1.70")
        );
        assert_eq!(address(&m(json!({"address": "a b"}))), None);
        assert_eq!(password(&m(json!({"password": ""}))), None);
        assert_eq!(password(&m(json!({"password": " x "}))).as_deref(), Some(" x "));
    }

    #[test]
    fn forms_follow_the_protocol() {
        let s = address_step(None);
        let form = s.form.unwrap();
        assert_eq!(form["properties"]["password"]["format"], "password");
        assert_eq!(form["required"], json!(["address"]));
        let s = password_step("Plus 1PM", "10.0.0.2", None, false);
        assert!(s.text.unwrap().contains("10.0.0.2"));
        let s = password_step("Shelly 1PM", "10.0.0.3", None, true);
        let form = s.form.unwrap();
        assert_eq!(form["properties"]["user"]["default"], "admin");
        assert_eq!(form["order"], json!(["user", "password"]));
    }
}
