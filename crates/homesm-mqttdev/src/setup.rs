//! The set-up conversations: `add` (the devices the broker's Zigbee2MQTT
//! bridges have and the devices announced in Home Assistant's format that
//! are not added yet, each by its name, every new device of a bridge at once,
//! and every device announced at once) and `broker` (HomeSM's own broker or
//! another one, tried before it is saved).

use std::time::Duration;

use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::store::Broker;
use crate::{Module, broker, ha, z2m};

const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 253;
const MAX_PASSWORD: usize = 128;
const MAX_USER: usize = 64;
/// Devices listed in one choice, at most.
const MAX_LISTED: usize = 200;

pub enum Event {
    Tested {
        flow: String,
        broker: Broker,
        result: Result<(), String>,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Pick,
    BrokerChoice,
    BrokerForm,
    Testing,
    Ended(Box<Step>),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

/// How many new devices the list holds, each count with its digit: "1 new
/// device", "2 new devices".
fn found_text(bridged: usize, announced: usize) -> String {
    let bridged = if bridged == 1 {
        "1 new device".to_owned()
    } else {
        format!("{bridged} new devices")
    };
    format!("{bridged} on Zigbee2MQTT bridges, {announced} announced on MQTT.")
}

fn broker_step(current: Option<&Broker>, text: Option<String>) -> Step {
    let other = current.filter(|b| !b.home);
    let host = other.map(|b| b.host.clone()).unwrap_or_default();
    let port = other.map_or(1883, |b| b.port);
    let user = other.map(|b| b.user.clone()).unwrap_or_default();
    Step::form(
        "The MQTT broker",
        Some(text.unwrap_or_else(|| {
            "The broker your Zigbee2MQTT bridges and programs that announce their devices publish to. An empty address removes the broker; an empty \
             password keeps the one saved."
                .into()
        })),
        json!({
            "type": "object",
            "order": ["host", "port", "user", "password"],
            "properties": {
                "host": {"type": "string", "title": "Address", "maxLength": MAX_ADDRESS, "default": host},
                "port": {"type": "integer", "title": "Port", "minimum": 1, "maximum": 65535, "default": port},
                "user": {"type": "string", "title": "User name", "maxLength": MAX_USER, "default": user},
                "password": {"type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD}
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
        Some(text.unwrap_or_else(|| format!("The broker your Zigbee2MQTT bridges and programs that announce their devices publish to.{now}"))),
        vec![
            Choice::new("home", "HomeSM's MQTT broker")
                .text("The broker of this machine (the module \"MQTT broker\" must be on).".to_owned()),
            Choice::new("other", "Another broker").text("A broker of your own, by its address.".to_owned()),
            Choice::new("none", "No broker").text("Devices of MQTT are not reached.".to_owned()),
        ],
    )
}

/// The broker is set: what comes next is named by the app's path, as the
/// guide names it (docs/adding-your-own.md).
fn broker_set_step(place: &str) -> Step {
    Step::done(
        "The broker is set",
        Some(format!(
            "Connected to {place}. The devices of its Zigbee2MQTT bridges, and the devices that programs announce \
             on it, are added in Add a device > Wi-Fi or cable > MQTT."
        )),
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

impl Module {
    /// The devices that can be added: every bridge's, not added yet, by
    /// bridge and name.
    fn new_devices(&self) -> Vec<(String, z2m::Z2mDevice)> {
        let mut out = Vec::new();
        for (base, b) in &self.bridges {
            for d in &b.devices {
                if z2m::offerable(d)
                    && let Some(id) = z2m::device_id(&d.ieee_address)
                    && !self.store.devices.iter().any(|s| s.id == id)
                {
                    out.push((base.clone(), d.clone()));
                }
            }
        }
        out
    }

    fn pick_step(&self, text: Option<String>) -> Step {
        let found = self.new_devices();
        let mut choices: Vec<Choice> = Vec::new();
        for (base, d) in found.iter().take(MAX_LISTED) {
            let Some(id) = z2m::device_id(&d.ieee_address) else {
                continue;
            };
            let def = d.definition.as_ref();
            let what = def
                .map(|x| format!("{} {}", x.vendor, x.description))
                .unwrap_or_default();
            choices.push(
                Choice::new(id, d.friendly_name.clone())
                    .text(format!("{}, through Zigbee2MQTT ({base})", what.trim())),
            );
        }
        let announced = self.new_announced();
        for (key, entities) in announced.iter().take(MAX_LISTED.saturating_sub(choices.len())) {
            let (name, maker, model, ..) = ha::about(entities);
            let plan = ha::plan(entities);
            let by = plan
                .origin
                .as_ref()
                .map(|o| format!(" by {o}"))
                .unwrap_or_default();
            let what = format!("{maker} {model}");
            let title = if name.is_empty() { key.clone() } else { name };
            let mut text = format!("{}, announced on MQTT{by}.", what.trim())
                .trim_start_matches(", ")
                .to_owned();
            // Where HomeSM will publish for it, said before it is added.
            let topics = plan.command_topics();
            if topics.is_empty() {
                text.push_str(" HomeSM publishes nothing for it.");
            } else {
                text.push_str(&format!(" HomeSM will publish to {}.", topics.join(", ")));
            }
            choices.push(Choice::new(ha::device_id(key), title).text(text));
        }
        for base in self.bridges.keys() {
            let n = found.iter().filter(|(b, _)| b == base).count();
            if n > 1 {
                choices.push(
                    Choice::new(format!("bridge:{base}"), format!("All {n} new devices of {base}"))
                        .text("Each with its name at Zigbee2MQTT".to_owned()),
                );
            }
        }
        if announced.len() > 1 {
            choices.push(
                Choice::new(
                    "announced:all",
                    format!("All {} devices announced on MQTT", announced.len()),
                )
                .text("Each with the name it announced".to_owned()),
            );
        }
        let text = text.or_else(|| {
            Some(match (found.len(), announced.len()) {
                (0, 0) if self.bridges.is_empty() => {
                    "No Zigbee2MQTT bridge or device announcing itself was heard on the broker.".to_owned()
                }
                (0, 0) => "Every device on the broker is added.".to_owned(),
                (z, a) => found_text(z, a),
            })
        });
        Step::choice("Which device?", text, choices)
    }

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        while self.flows.len() >= MAX_FLOWS {
            let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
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
                let step = match (&self.store.broker, &self.broker_state) {
                    (None, _) => Step::error(
                        "No MQTT broker is set",
                        Some("Set it with \"Set the MQTT broker\" first; then the devices of its Zigbee2MQTT bridges and the devices programs announce on it are listed here.".into()),
                    ),
                    (Some(_), Some(Err(why))) => Step::error("The MQTT broker cannot be reached", Some(format!("{why}."))),
                    _ => self.pick_step(None),
                };
                let state = if step.choices.is_some() {
                    FlowState::Pick
                } else {
                    FlowState::Ended(Box::new(step.clone()))
                };
                let flow_id = self.open(state);
                Ok(SetupStep::new(flow_id, step))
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
            FlowState::Ended(step) => *step,
            FlowState::Testing => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Pick => match picked(&p.input) {
                Some(c) if c == "announced:all" || c.starts_with("mqtt_") => {
                    let chosen: Vec<(String, Vec<ha::Entity>)> = self
                        .new_announced()
                        .into_iter()
                        .filter(|(k, _)| c == "announced:all" || ha::device_id(k) == c)
                        .collect();
                    if chosen.is_empty() {
                        self.pick_step(Some("Pick one of the list.".into()))
                    } else {
                        let (added, left) = self.add_announced(chosen);
                        let step = self.added(added, left);
                        self.set_state(&flow_id, FlowState::Ended(Box::new(step.clone())));
                        step
                    }
                }
                Some(c) => {
                    let base = c.strip_prefix("bridge:").map(str::to_owned);
                    let chosen: Vec<(String, z2m::Z2mDevice)> = self
                        .new_devices()
                        .into_iter()
                        .filter(|(b, d)| match &base {
                            Some(base) => b == base,
                            None => z2m::device_id(&d.ieee_address).as_deref() == Some(c.as_str()),
                        })
                        .collect();
                    if chosen.is_empty() {
                        self.pick_step(Some("Pick one of the list.".into()))
                    } else {
                        let step = self.add(chosen);
                        self.set_state(&flow_id, FlowState::Ended(Box::new(step.clone())));
                        step
                    }
                }
                None => self.pick_step(Some("Pick one of the list.".into())),
            },
            FlowState::BrokerChoice => self.broker_choice(&flow_id, &p.input),
            FlowState::BrokerForm => self.broker_answer(&flow_id, &p.input),
        };
        SetupStep::new(flow_id, step)
    }

    fn broker_choice(&mut self, flow_id: &str, input: &Map<String, Value>) -> Step {
        match picked(input).as_deref() {
            Some("other") => {
                self.set_state(flow_id, FlowState::BrokerForm);
                broker_step(self.store.broker.as_ref(), None)
            }
            Some("none") => self.no_broker(flow_id),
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

    fn no_broker(&mut self, flow_id: &str) -> Step {
        let had = self.store.broker.is_some();
        self.set_broker(None);
        let step = Step::done(
            if had {
                "The broker is removed"
            } else {
                "No broker is set"
            },
            Some("The devices added are offline until a broker is set again.".into()),
        );
        self.set_state(flow_id, FlowState::Ended(Box::new(step.clone())));
        step
    }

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
            return self.no_broker(flow_id);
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
        let password = input
            .get("password")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty() && p.len() <= MAX_PASSWORD)
            .map(str::to_owned)
            .or_else(|| {
                self.store
                    .broker
                    .as_ref()
                    .filter(|b| !b.home && b.host == host && b.user == user)
                    .map(|b| b.password.clone())
            })
            .unwrap_or_default();
        self.test_broker(
            flow_id,
            Broker {
                home: false,
                host,
                port,
                user,
                password,
            },
        )
    }

    pub(crate) fn event(&mut self, e: Event) {
        let Event::Tested { flow, broker, result } = e;
        let (state, step) = match result {
            Ok(()) => {
                let step = broker_set_step(&broker::place_of(&broker));
                self.set_broker(Some(broker));
                (FlowState::Ended(Box::new(step.clone())), step)
            }
            Err(why) if broker.home => (
                FlowState::BrokerChoice,
                broker_choice_step(
                    self.store.broker.as_ref(),
                    Some(format!(
                        "{why}. Turn on the module \"MQTT broker\" first, or choose another broker."
                    )),
                ),
            ),
            Err(why) => (
                FlowState::BrokerForm,
                broker_step(
                    self.store.broker.as_ref(),
                    Some(format!("{}. Check it and try again.", capital(&why))),
                ),
            ),
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_of_one_is_one_device() {
        assert_eq!(
            found_text(1, 0),
            "1 new device on Zigbee2MQTT bridges, 0 announced on MQTT."
        );
        assert_eq!(
            found_text(2, 1),
            "2 new devices on Zigbee2MQTT bridges, 1 announced on MQTT."
        );
        assert_eq!(
            found_text(0, 3),
            "0 new devices on Zigbee2MQTT bridges, 3 announced on MQTT."
        );
    }

    /// The broker's last step ends with the app's path, as the guide says it.
    #[test]
    fn the_broker_step_names_the_apps_path() {
        let step = broker_set_step("HomeSM's MQTT broker");
        assert_eq!(
            step.text.as_deref(),
            Some(
                "Connected to HomeSM's MQTT broker. The devices of its Zigbee2MQTT bridges, and the devices that \
                 programs announce on it, are added in Add a device > Wi-Fi or cable > MQTT."
            )
        );
        let guide = include_str!("../../../docs/adding-your-own.md");
        assert!(
            guide.contains("In **Add a device**, choose **\"Wi-Fi or cable\"**, then the brand **\"MQTT\"**"),
            "the guide names the same path"
        );
    }
}
