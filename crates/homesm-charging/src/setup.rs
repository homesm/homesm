//! The set-up conversations: `add` lists the charge points that connected
//! and wait, and adds the one a person picks; `evcc` adds an evcc by its
//! address (`sites.rs`); `settings` sets the port charge points connect to.

use std::time::Duration;

use homesm_modkit::Reply;
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::chargers::{self, device_id};
use crate::{MAX_CHARGERS, Module, sites, store};

/// Open conversations, at most; one left alone this long ends.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone)]
pub enum State {
    /// The list of charge points that wait.
    Pick,
    /// A charge point added, its password on its way.
    Adding { charger: String },
    /// The form with the port.
    Port,
    /// The form with evcc's address.
    EvccAddress,
    /// evcc's address asked.
    EvccProbing,
}

pub struct Flow {
    pub at: Instant,
    pub state: State,
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`.
fn picked(input: &Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
}

fn ended() -> Step {
    Step::error(
        "This conversation has ended",
        Some("Start it again from the module's page.".into()),
    )
}

impl Module {
    /// Where charge points connect: `ws://<this machine>:<port>/ocpp/`.
    pub(crate) fn ocpp_address(&self) -> String {
        let host = homesm_modkit::lan::default_route_ipv4()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "<this machine's address>".into());
        format!(
            "ws://{host}:{}/ocpp/",
            self.port().unwrap_or(self.store.ocpp_port)
        )
    }

    fn open(&mut self, state: State) -> String {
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

    pub(crate) fn set_state(&mut self, flow: &str, state: State) {
        if let Some(f) = self.flows.get_mut(flow) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    fn pick_step(&self, text: Option<&str>) -> Step {
        if self.port().is_none() {
            return Step::error(
                "The OCPP central system does not run",
                Some(format!(
                    "{} Choose another port under OCPP settings.",
                    self.server_error.clone().unwrap_or_default()
                )),
            );
        }
        let mut choices: Vec<Choice> = self
            .waiting
            .iter()
            .map(|(id, w)| {
                Choice::new(device_id(id), w.title(id)).text(format!("Charge point {id} at {}", w.peer))
            })
            .collect();
        choices.push(Choice::new("again", "Look again").text("For a charger that connects now"));
        let lead = match self.waiting.len() {
            0 => "No charger waits to be added.".to_owned(),
            1 => "One charger waits to be added.".to_owned(),
            n => format!("{n} chargers wait to be added."),
        };
        let how = format!(
            "Set the charger's OCPP server (its central system) to {} followed by its charge point id, \
             with no password. It is listed here while it is connected; HomeSM gives it a password of \
             its own when you add it.",
            self.ocpp_address()
        );
        let text = match text {
            Some(t) => format!("{t} {how}"),
            None => format!("{lead} {how}"),
        };
        Step::choice("Which charger?", Some(text), choices)
    }

    fn port_step(&self, text: Option<String>) -> Step {
        let port = self.port().unwrap_or(self.store.ocpp_port);
        Step::form(
            "OCPP settings",
            Some(text.unwrap_or_else(|| {
                format!(
                    "Charge points connect to {}<charge point id>.",
                    self.ocpp_address()
                )
            })),
            json!({
                "type": "object",
                "required": ["port"],
                "properties": {
                    "port": {
                        "type": "integer", "title": "Port", "minimum": 1024, "maximum": 65535,
                        "default": port,
                        "description": format!("The port charge points connect to; {} unless set otherwise", store::DEFAULT_PORT)
                    }
                }
            }),
        )
    }

    /// The charge points that wait changed: open lists show it.
    pub(crate) fn waiting_changed(&mut self) {
        let open: Vec<String> = self
            .flows
            .iter()
            .filter(|(_, f)| matches!(f.state, State::Pick))
            .map(|(k, _)| k.clone())
            .collect();
        for flow in open {
            self.notifier
                .setup_updated(SetupStep::new(flow, self.pick_step(None)));
        }
        self.health();
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let state = match p.flow.as_str() {
            "add" => State::Pick,
            "settings" => State::Port,
            "evcc" => State::EvccAddress,
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up flow {other}: add, evcc, settings"),
                ));
            }
        };
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The module's files cannot be read", Some(why.clone())),
            ));
        }
        let step = match state {
            State::Pick => self.pick_step(None),
            State::EvccAddress => sites::address_step(None),
            _ => self.port_step(None),
        };
        let id = self.open(state);
        Ok(SetupStep::new(id, step))
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let flow = p.flow_id.clone();
        let Some(state) = self.flows.get(&flow).map(|f| f.state.clone()) else {
            let _ = reply.send(Ok(SetupStep::new(flow, ended())));
            return;
        };
        let step = match state {
            State::Pick => match picked(&p.input) {
                None => self.pick_step(Some("Pick one of the list.")),
                Some(c) if c == "again" => self.pick_step(None),
                Some(c) => match c.strip_prefix(chargers::PREFIX) {
                    Some(id) if self.waiting.contains_key(id) => self.add_step(&flow, id),
                    _ => self.pick_step(Some("That charger is no longer connected.")),
                },
            },
            State::Adding { .. } => Step::progress(
                "Adding the charger",
                Some("Still waiting for the charger to answer.".into()),
                50.0,
            ),
            State::Port => self.port_set(&flow, &p.input),
            State::EvccAddress => {
                self.evcc_address(&flow, &p.input, reply);
                return;
            }
            State::EvccProbing => {
                Step::progress("Asking evcc", Some("Waiting for evcc to answer.".into()), 50.0)
            }
        };
        let _ = reply.send(Ok(SetupStep::new(flow, step)));
    }

    fn add_step(&mut self, flow: &str, id: &str) -> Step {
        if self.store.chargers.len() >= MAX_CHARGERS {
            return Step::error(
                "No more chargers",
                Some(format!(
                    "This module serves at most {MAX_CHARGERS} charge points."
                )),
            );
        }
        let name = self.waiting.get(id).map(|w| w.title(id)).unwrap_or_default();
        // Adding first, so that the list this conversation showed is not
        // sent to it again as the waiting charge points change.
        self.set_state(
            flow,
            State::Adding {
                charger: id.to_owned(),
            },
        );
        match self.add_charger(id, flow) {
            Ok(_) => Step::progress(
                format!("Adding {name}"),
                Some("Giving the charger the password HomeSM made for it.".into()),
                50.0,
            ),
            Err(e) => {
                self.set_state(flow, State::Pick);
                self.pick_step(Some(&e))
            }
        }
    }

    /// The charge point answered the password it was given, or could not.
    pub(crate) fn password_answered(&mut self, flow: &str, password: &str, status: Result<String, String>) {
        let Some(State::Adding { charger }) = self.flows.get(flow).map(|f| f.state.clone()) else {
            return;
        };
        self.flows.remove(flow);
        let name = self
            .store
            .chargers
            .iter()
            .find(|c| c.id == charger)
            .map(|c| format!("{} {}", c.vendor, c.model).trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("charge point {charger}"));
        let text = match status.as_deref() {
            Ok("Accepted") => "It took the password HomeSM made for it and signs in with it from now on.".to_owned(),
            Ok("RebootRequired") => {
                "It takes the password HomeSM made for it once it restarts: restart it when it charges no car."
                    .to_owned()
            }
            other => {
                let why = match other {
                    Ok(s) => s.to_owned(),
                    Err(e) => e.clone(),
                };
                format!(
                    "It did not take a password from HomeSM ({why}). Enter it in the charger's OCPP \
                     settings, so that it can connect again: address {}{charger}, user {charger}, \
                     password {password}. It stays connected as it is until then.",
                    self.ocpp_address()
                )
            }
        };
        let step = Step::done(format!("Added {name}"), Some(text)).device(device_id(&charger));
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    fn port_set(&mut self, flow: &str, input: &Map<String, Value>) -> Step {
        let port = input
            .get("port")
            .and_then(Value::as_u64)
            .filter(|p| (1024..=65535).contains(p))
            .and_then(|p| u16::try_from(p).ok());
        let Some(port) = port else {
            return self.port_step(Some("A port from 1024 to 65535 is needed.".into()));
        };
        let old = self.port().unwrap_or(self.store.ocpp_port);
        if self.port() == Some(port) {
            self.flows.remove(flow);
            return Step::done(
                "Nothing changed",
                Some(format!("Charge points connect to port {port}.")),
            );
        }
        self.listen(port);
        if self.port().is_none() {
            let why = self.server_error.clone().unwrap_or_default();
            self.listen(old);
            return self.port_step(Some(why));
        }
        self.store.ocpp_port = port;
        self.save();
        self.flows.remove(flow);
        Step::done(
            "Saved",
            Some(format!(
                "Charge points connect to {}<charge point id> now: change the address in each charger.",
                self.ocpp_address()
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_read() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(picked(&m(json!({"choice": "again"}))).as_deref(), Some("again"));
        assert_eq!(picked(&m(json!({}))), None);
    }
}
