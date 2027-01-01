//! The set-up conversations:
//!
//! - `add`: a search of the network, a list of the devices that answered
//!   with "Enter an address", a form for an address, then a first read of
//!   the device; a form for the TP-Link account when the device holds one
//!   and the module has none, or does not accept the module's. It ends with
//!   the device added or with what went wrong, in plain words.
//! - `account`: the TP-Link account every device of the module uses.

use std::time::Duration;

use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::api;
use crate::device::{INTERVAL, ToDevice};
use crate::discovery::{self, Found};
use crate::link::{Account, Fail, Way};
use crate::probe::{self, Reached};
use crate::store::Stored;
use crate::{MAX_DEVICES, Module};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 253;
/// The account's e-mail and password, at most.
pub const MAX_EMAIL: usize = 254;
pub const MAX_PASSWORD: usize = 128;

/// Where to reach a device: what a search found, or an address.
#[derive(Debug, Clone)]
pub struct Target {
    pub host: String,
    pub port: Option<u16>,
    pub way: Option<Way>,
}

/// What searches and first reads tell the module.
pub enum Event {
    Found {
        flow: String,
        found: Vec<Found>,
    },
    Reached {
        flow: String,
        target: Target,
        /// An account entered in this conversation, kept once a device
        /// accepts it.
        entered: Option<Account>,
        result: Box<Result<Reached, Fail>>,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Connecting,
    /// Waiting for the account a device needs.
    Account(Target),
    /// The `account` conversation's form.
    Change,
    Ended(Step),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

fn failed(text: String) -> Step {
    Step::error("The device was not added", Some(text))
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The device's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or host name, as the Kasa or Tapo app (device settings, device info) or \
             your router shows it."
                .into()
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

fn account_form(title: &str, text: String, email: &str, required: bool) -> Step {
    let mut form = json!({
        "type": "object",
        "order": ["email", "password"],
        "properties": {
            "email": {
                "type": "string", "title": "E-mail", "maxLength": MAX_EMAIL, "default": email,
                "description": "The e-mail you sign in to the Kasa or Tapo app with"
            },
            "password": {
                "type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD
            }
        }
    });
    if required {
        form["required"] = json!(["email", "password"]);
    }
    Step::form(title, Some(text), form)
}

fn account_step(text: String, email: &str) -> Step {
    account_form("Your TP-Link account", text, email, true)
}

/// The id a person picked: `{"choice": id}`.
fn picked(input: &Map<String, Value>) -> Option<String> {
    for k in ["choice", "id", "value"] {
        if let Some(s) = input.get(k).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    None
}

fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty() && a.len() <= max && !a.contains(char::is_whitespace))
        .map(str::to_owned)
}

fn secret(input: &Map<String, Value>) -> Option<String> {
    input
        .get("password")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty() && p.len() <= MAX_PASSWORD)
        .map(str::to_owned)
}

/// `host` or `host:port`.
pub fn split_address(a: &str) -> (String, Option<u16>) {
    let a = a.trim().trim_start_matches("http://").trim_end_matches('/');
    match a.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse::<u16>() {
            Ok(p) if p > 0 => (h.to_owned(), Some(p)),
            _ => (a.to_owned(), None),
        },
        _ => (a.to_owned(), None),
    }
}

impl Module {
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
                let step = self.pick_step(&found, None);
                (flow, FlowState::Pick(found), step)
            }
            Event::Reached {
                flow,
                target,
                entered,
                result,
            } => match *result {
                Ok(r) => {
                    if let Some(a) = entered {
                        self.set_account(Some(a));
                    }
                    let step = self.add(r);
                    (flow, FlowState::Ended(step.clone()), step)
                }
                Err(Fail::NeedsAccount) => {
                    let step = account_step(
                        format!(
                            "The device at {} is linked to a TP-Link account. Enter the e-mail and \
                             password of the Kasa or Tapo app it was set up with; every device of this \
                             module uses the same account.",
                            target.host
                        ),
                        "",
                    );
                    (flow, FlowState::Account(target), step)
                }
                Err(Fail::Refused) => {
                    let email = entered
                        .as_ref()
                        .or(self.account.as_ref())
                        .map(|a| a.email.clone())
                        .unwrap_or_default();
                    let step = account_step(
                        format!(
                            "The device at {} did not accept the TP-Link account {email}. Check the e-mail \
                             and password of the Kasa or Tapo app it was set up with; a device set up \
                             with another account takes only that one.",
                            target.host
                        ),
                        &email,
                    );
                    (flow, FlowState::Account(target), step)
                }
                Err(e) => {
                    let step = failed(format!(
                        "No Kasa or Tapo device could be added at {}: {}.",
                        target.host,
                        e.words()
                    ));
                    (flow, FlowState::Ended(step.clone()), step)
                }
            },
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// Adds a device, or gives a device already here its new address.
    fn add(&mut self, r: Reached) -> Step {
        let Some(mac) = api::hex12(&r.snapshot.mac) else {
            return failed(format!(
                "The device at {} did not say its MAC address, which this module knows it by.",
                r.host
            ));
        };
        let id = api::device_id(&mac);
        let title = r.profile.title();
        if let Some(s) = self.store.devices.iter_mut().find(|d| d.id == id) {
            s.host = r.host.clone();
            s.port = r.port;
            s.way = r.way;
            s.profile = r.profile;
            self.save();
            if let Some(h) = self.devices.get(&id) {
                let _ = h.tx.try_send(ToDevice::Moved {
                    host: r.host.clone(),
                    port: r.port,
                });
            }
            return Step::done(
                format!("{title} is already here"),
                Some(format!("Its address is {} now.", r.host)),
            );
        }
        if self.devices.len() >= MAX_DEVICES {
            return failed(format!("This module serves at most {MAX_DEVICES} devices."));
        }
        let s = Stored {
            id: id.clone(),
            mac,
            host: r.host.clone(),
            port: r.port,
            way: r.way,
            profile: r.profile,
        };
        self.store.devices.push(s.clone());
        self.save();
        self.spawn(&s);
        tracing::info!("added {id} at {}", s.host);
        Step::done(
            format!("Added {title}"),
            Some(format!(
                "{} at {}, reached over {}; its state is read every {} seconds.",
                s.profile.product(),
                s.host,
                s.way.words(),
                INTERVAL.as_secs()
            )),
        )
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices = Vec::new();
        let mut others = Vec::new();
        for (i, f) in found.iter().enumerate() {
            if let Some(why) = &f.not_covered {
                others.push(format!("{} ({why})", f.title));
                continue;
            }
            let mut notes = vec![f.host.clone()];
            if f.way != Way::Legacy && self.account.is_none() {
                notes.push("may ask for your TP-Link account".into());
            }
            if f.mac
                .as_ref()
                .is_some_and(|m| self.devices.contains_key(&api::device_id(m)))
            {
                notes.push("already added".into());
            }
            choices.push(Choice::new(format!("d{i}"), f.title.clone()).text(notes.join(", ")));
        }
        let n = choices.len();
        choices.push(Choice::new("address", "Enter an address").text("For a device that was not found"));
        let text = text.map(str::to_owned).unwrap_or_else(|| {
            let mut t = match n {
                0 => "No Kasa or Tapo device answered on this network.".to_owned(),
                1 => "One device answered.".to_owned(),
                n => format!("{n} devices answered."),
            };
            if !others.is_empty() {
                t.push_str(&format!(" Not covered by this module: {}.", others.join("; ")));
            }
            t
        });
        Step::choice("Which device?", Some(text), choices)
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
                let (targets, wait) = (self.targets, self.discovery);
                let flow = flow_id.clone();
                tokio::spawn(async move {
                    let found = discovery::search(targets, wait).await;
                    let _ = tx.send(Event::Found { flow, found }).await;
                });
                Ok(SetupStep::new(
                    flow_id,
                    Step::progress(
                        "Looking for Kasa and Tapo devices",
                        Some("Asking the network for a few seconds.".into()),
                        0.0,
                    ),
                ))
            }
            "account" => {
                let flow_id = self.open(FlowState::Change);
                Ok(SetupStep::new(flow_id, self.change_step(None)))
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {other}: add, account"),
            )),
        }
    }

    fn change_step(&self, text: Option<String>) -> Step {
        let email = self.account.as_ref().map(|a| a.email.clone()).unwrap_or_default();
        account_form(
            "Your TP-Link account",
            text.unwrap_or_else(|| {
                "The e-mail and password of the Kasa or Tapo app. Devices on KLAP and on Tapo's \
                 passthrough sign in with it; it stays on this machine. An empty password keeps the \
                 one saved; an empty e-mail removes the account."
                    .into()
            }),
            &email,
            false,
        )
    }

    fn change(&mut self, flow_id: &str, input: &Map<String, Value>) -> Step {
        let email = input
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if email.is_empty() {
            let had = self.account.is_some();
            self.set_account(None);
            let step = Step::done(
                if had {
                    "The TP-Link account is removed"
                } else {
                    "No TP-Link account is set"
                },
                Some("Devices that need one cannot be reached until it is set again.".into()),
            );
            self.set_state(flow_id, FlowState::Ended(step.clone()));
            return step;
        }
        if email.len() > MAX_EMAIL || !email.contains('@') {
            return self.change_step(Some("That is not an e-mail address.".into()));
        }
        let Some(password) = secret(input).or_else(|| {
            self.account
                .as_ref()
                .filter(|a| a.email == email)
                .map(|a| a.password.clone())
        }) else {
            return self.change_step(Some("The account's password is needed.".into()));
        };
        self.set_account(Some(Account { email, password }));
        let step = Step::done(
            "The TP-Link account is saved",
            Some("Devices that need it sign in with it from now on.".into()),
        );
        self.set_state(flow_id, FlowState::Ended(step.clone()));
        step
    }

    fn connect(&mut self, flow_id: &str, target: Target, entered: Option<Account>) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let step = Step::progress(
            "Connecting",
            Some(format!("Asking the device at {}.", target.host)),
            0.0,
        );
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let account = entered.clone().or_else(|| self.account.clone());
        tokio::spawn(async move {
            let result =
                Box::new(probe::reach(&target.host, target.port, target.way, account.as_ref()).await);
            let _ = tx
                .send(Event::Reached {
                    flow,
                    target,
                    entered,
                    result,
                })
                .await;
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
            FlowState::Searching => Step::progress(
                "Looking for Kasa and Tapo devices",
                Some("Still looking.".into()),
                0.0,
            ),
            FlowState::Connecting => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Ended(step) => step,
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match c
                    .strip_prefix('d')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                    .filter(|f| f.not_covered.is_none())
                {
                    Some(f) => {
                        let target = Target {
                            host: f.host.clone(),
                            port: Some(f.port),
                            way: Some(f.way),
                        };
                        self.connect(&flow_id, target, None)
                    }
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => match field(&p.input, "address", MAX_ADDRESS) {
                None => address_step(Some("An address such as 192.168.1.20 is needed.".into())),
                Some(a) => {
                    let (host, port) = split_address(&a);
                    self.connect(
                        &flow_id,
                        Target {
                            host,
                            port,
                            way: None,
                        },
                        None,
                    )
                }
            },
            FlowState::Account(target) => {
                let email = field(&p.input, "email", MAX_EMAIL).filter(|e| e.contains('@'));
                match (email, secret(&p.input)) {
                    (Some(email), Some(password)) => {
                        self.connect(&flow_id, target, Some(Account { email, password }))
                    }
                    (email, _) => account_step(
                        "The e-mail and the password of the account are both needed.".into(),
                        email.as_deref().unwrap_or_default(),
                    ),
                }
            }
            FlowState::Change => self.change(&flow_id, &p.input),
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_forms() {
        assert_eq!(split_address("192.168.1.20"), ("192.168.1.20".into(), None));
        assert_eq!(split_address("127.0.0.1:8080"), ("127.0.0.1".into(), Some(8080)));
        assert_eq!(split_address("plug.local:x"), ("plug.local:x".into(), None));
        let s = account_step("t".into(), "");
        let f = s.form.unwrap();
        assert_eq!(f["properties"]["password"]["format"], "password");
        assert_eq!(f["required"], json!(["email", "password"]));
        assert_eq!(address_step(None).form.unwrap()["required"], json!(["address"]));
    }
}
