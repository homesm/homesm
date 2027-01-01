//! The set-up conversations of the simulation: a demo home, one device,
//! events, faults and many sensors for measurements.

use std::time::Duration;

use homesm_base::Data;
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::home::{self, DeviceSpec, Generate};
use crate::sim::{Action, Keep, MAX_BURST, Report, Sim, unique_id};
use crate::types::{self, DeviceType};

/// Open conversations at most; a new one beyond it ends the oldest.
pub const MAX_FLOWS: usize = 16;
/// A conversation left alone this long has ended.
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Devices offered in one choice, at most.
const MAX_CHOICES: usize = 100;

pub const FLOWS: [(&str, &str); 6] = [
    ("demo", "Add a demo home"),
    ("add", "Add a simulated device"),
    ("event", "Make something happen"),
    ("faults", "Simulate a fault"),
    ("scale", "Add many sensors for measurements"),
    ("lines", "Paste a text of several lines"),
];

/// The longest text of the `lines` conversation, in Unicode characters: a
/// configuration file's, as a module that asks for one takes.
pub const MAX_LINES_TEXT: usize = 4096;

#[derive(Debug, Clone)]
pub(crate) struct Flow {
    at: Instant,
    state: State,
}

#[derive(Debug, Clone)]
pub(crate) enum State {
    /// A conversation of the simulated networks.
    Net(crate::networks::NetState),
    AddType,
    AddName {
        ty: DeviceType,
    },
    EventDevice,
    EventWhat {
        dev: String,
    },
    EventNumber {
        dev: String,
        capability: String,
        value: String,
    },
    Fault,
    FaultDevice {
        what: Fault,
    },
    FaultLeave,
    FaultReplace,
    Scale,
    ScaleForm,
    /// A text of several lines asked for (a `multiline` field), which is never said back.
    Lines,
    /// Bringing back one device that does not answer.
    Reconnect(crate::reconnect::Attempt),
    /// The module's clock is to be set.
    Clock,
}

/// The conversation that sets the module's clock. It is not among those the
/// module lists: it is for a program that makes a home's past.
const CLOCK: &str = "clock";
/// The latest time the clock is set to: the year 2100.
const MAX_TIME: i64 = 4_102_444_800_000;
/// Values kept as they were made when the clock is set, at most.
const MAX_KEEP: usize = 200;

/// What the faults conversation does to the device it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    Offline,
    OutOfReach,
    Online,
    Quiet,
    /// Its firmware becomes too old for the simulation.
    TooOld,
    /// Its firmware that was too old is new enough again.
    NewEnough,
}

impl Fault {
    fn of(id: &str) -> Option<Fault> {
        match id {
            "offline" => Some(Fault::Offline),
            "out_of_reach" => Some(Fault::OutOfReach),
            "online" => Some(Fault::Online),
            "quiet" => Some(Fault::Quiet),
            "too_old" => Some(Fault::TooOld),
            "new_enough" => Some(Fault::NewEnough),
            _ => None,
        }
    }
    /// Whether it acts on devices that are offline (to bring them back).
    fn brings_back(self) -> bool {
        matches!(self, Fault::Online | Fault::Quiet)
    }
    /// What is said when no device fits it.
    fn none_left(self) -> &'static str {
        match self {
            Fault::Online | Fault::Quiet => "Every device is online",
            Fault::TooOld => "Every device's firmware is too old already",
            Fault::NewEnough => "No device's firmware is too old",
            Fault::Offline | Fault::OutOfReach => "There is no device to take offline",
        }
    }
}

fn choice(id: &str, title: &str, text: Option<&str>) -> Choice {
    Choice::new(id, title).text(text.map(str::to_owned))
}

/// The id a person picked: `{"choice": id}`; also accepted are `id`,
/// `value`, or a single text field.
pub fn picked(input: &Map<String, Value>) -> Option<String> {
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

fn text_field(input: &Map<String, Value>, k: &str) -> Option<String> {
    input
        .get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn number_field(input: &Map<String, Value>, k: &str) -> Option<f64> {
    match input.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

impl Sim {
    pub(crate) fn open(&mut self, state: State) -> String {
        let now = Instant::now();
        self.flows
            .retain(|_, f| now.saturating_duration_since(f.at) < FLOW_TTL);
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

    /// Where an open conversation stands.
    pub(crate) fn flow_state(&self, flow_id: &str) -> Option<State> {
        self.flows.get(flow_id).map(|f| f.state.clone())
    }

    pub(crate) fn keep(&mut self, flow_id: &str, state: State) {
        self.flows.insert(
            flow_id.to_owned(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
    }

    pub async fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let broken = |why: &str| {
            SetupStep::new(
                "f_none",
                Step::error(
                    "The simulated home cannot be read",
                    Some(format!(
                        "{why}. Fix the file or remove it, then restart the module."
                    )),
                ),
            )
        };
        match p.flow.as_str() {
            "demo" => {
                if let Some(why) = &self.broken {
                    return Ok(broken(why));
                }
                let taken = self.taken_ids();
                let specs: Vec<DeviceSpec> = home::demo()
                    .into_iter()
                    .filter(|s| !taken.contains(&s.id))
                    .collect();
                if self.home.place.is_none() {
                    self.home.place = Some(home::Place::default());
                }
                let all = home::demo().len();
                let step = if specs.is_empty() {
                    Step::done("The demo home is already there", None)
                } else {
                    match self.add_listed(specs).await {
                        Ok(n) if n < all => Step::done(
                            "The demo home is complete",
                            Some(format!(
                                "{n} simulated devices it did not have yet were added; the others \
                                 were already there."
                            )),
                        ),
                        Ok(n) => Step::done(
                            "The demo home is ready",
                            Some(format!(
                                "{n} simulated devices in the hall, living room, kitchen, bedroom and \
                                 bathroom. Most suggest their room."
                            )),
                        ),
                        Err(e) => Step::error("The demo home could not be added", Some(e)),
                    }
                };
                Ok(SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    step,
                ))
            }
            "add" => {
                if let Some(why) = &self.broken {
                    return Ok(broken(why));
                }
                let id = self.open(State::AddType);
                Ok(SetupStep::new(id, type_step(None)))
            }
            "event" => match self.event_devices() {
                choices if choices.is_empty() => Ok(SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    Step::error(
                        "Nothing to make happen yet",
                        Some("Add a remote, a sensor, a lamp or the demo home first.".into()),
                    ),
                )),
                choices => {
                    let id = self.open(State::EventDevice);
                    Ok(SetupStep::new(id, Step::choice("Which device?", None, choices)))
                }
            },
            "faults" => {
                let id = self.open(State::Fault);
                Ok(SetupStep::new(id, fault_step()))
            }
            "scale" => {
                if let Some(why) = &self.broken {
                    return Ok(broken(why));
                }
                let id = self.open(State::Scale);
                Ok(SetupStep::new(id, self.scale_step()))
            }
            "lines" => {
                let id = self.open(State::Lines);
                Ok(SetupStep::new(id, lines_step(None)))
            }
            CLOCK => {
                let id = self.open(State::Clock);
                Ok(SetupStep::new(id, clock_step(None)))
            }
            crate::reconnect::FLOW => self.reconnect_start(&p),
            flow if crate::networks::is_flow(flow) => {
                if let Some(why) = &self.broken {
                    return Ok(broken(why));
                }
                Ok(self.net_start(flow, p.network_id()).await)
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!(
                    "no set-up flow {other}: demo, add, event, faults, scale, lines, reconnect, zigbee, channel, bluetooth, bluetooth_add or lan"
                ),
            )),
        }
    }

    pub async fn setup_step(&mut self, p: SetupStepParams) -> Result<SetupStep, RpcError> {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.remove(&flow_id) else {
            return Ok(SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            ));
        };
        let input = &p.input;
        let step = match flow.state {
            State::Net(state) => self.net_step(&flow_id, state, input).await,
            State::Clock => {
                let to = match input.get("at") {
                    Some(Value::Null) => Some(None),
                    Some(v) => v.as_i64().filter(|t| (0..=MAX_TIME).contains(t)).map(Some),
                    None => None,
                };
                let keep = match input.get("keep") {
                    None => Ok(Vec::new()),
                    Some(k) => serde_json::from_value::<Vec<Keep>>(k.clone())
                        .map_err(|e| format!("keep: {e}"))
                        .and_then(|k| {
                            (k.len() <= MAX_KEEP)
                                .then_some(k)
                                .ok_or_else(|| format!("keep has at most {MAX_KEEP} values"))
                        }),
                };
                match (to, keep) {
                    (None, _) => {
                        self.keep(&flow_id, State::Clock);
                        clock_step(Some(
                            "Milliseconds since 1970 are needed, or null for the real time.",
                        ))
                    }
                    (_, Err(e)) => {
                        self.keep(&flow_id, State::Clock);
                        clock_step(Some(&e))
                    }
                    (Some(to), Ok(keep)) => match self.set_clock(to, &keep).await {
                        Ok(1) => Step::done("The clock is set", Some("One value differs.".into())),
                        Ok(n) => Step::done("The clock is set", Some(format!("{n} values differ."))),
                        Err(e) => Step::error("The clock is not set", Some(e)),
                    },
                }
            }
            State::Reconnect(attempt) => self.reconnect_step(&flow_id, attempt, input),
            State::AddType => match picked(input).and_then(|t| DeviceType::parse(&t)) {
                Some(ty) => {
                    self.keep(&flow_id, State::AddName { ty });
                    name_step(ty, None)
                }
                None => {
                    self.keep(&flow_id, State::AddType);
                    type_step(Some("Pick one of the list."))
                }
            },
            State::AddName { ty } => {
                let label = text_field(input, "label");
                let room = text_field(input, "room");
                match label {
                    Some(l)
                        if l.chars().count() <= home::MAX_LABEL
                            && room.as_ref().is_none_or(|r| r.chars().count() <= home::MAX_ROOM) =>
                    {
                        let id = unique_id(&l, &self.taken_ids());
                        let mut spec = DeviceSpec::new(ty, &id, &l, room.as_deref());
                        if ty == DeviceType::Plug {
                            spec.power_w = Some(60.0);
                        }
                        match self.add_listed(vec![spec]).await {
                            Ok(_) => Step::done(
                                format!("Added “{l}”"),
                                Some(format!("A simulated {} with the id {id}.", ty.title_in_text())),
                            ),
                            Err(e) => Step::error("The device could not be added", Some(e)),
                        }
                    }
                    _ => {
                        self.keep(&flow_id, State::AddName { ty });
                        name_step(
                            ty,
                            Some("A label of 1 to 60 characters is needed, and a room of at most 100."),
                        )
                    }
                }
            }
            State::EventDevice => {
                let dev = picked(input).filter(|d| self.by_id.contains_key(d));
                match dev {
                    Some(dev) => {
                        let choices = self.event_choices(&dev);
                        self.keep(&flow_id, State::EventWhat { dev: dev.clone() });
                        Step::choice("What happens?", None, choices)
                    }
                    None => {
                        self.keep(&flow_id, State::EventDevice);
                        Step::choice(
                            "Which device?",
                            Some("Pick one of the list.".into()),
                            self.event_devices(),
                        )
                    }
                }
            }
            State::EventWhat { dev } => {
                let what = picked(input).unwrap_or_default();
                let parts: Vec<&str> = what.split('/').collect();
                match parts.as_slice() {
                    ["press", part, event] => {
                        self.done_or_error(
                            Action::Press {
                                dev: dev.clone(),
                                part: Some((*part).to_owned()),
                                event: (*event).to_owned(),
                                count: 2,
                            },
                            "It happened",
                        )
                        .await
                    }
                    ["motion"] => {
                        self.done_or_error(Action::Motion { dev: dev.clone() }, "It happened")
                            .await
                    }
                    ["trigger"] => {
                        self.done_or_error(Action::Trigger { dev: dev.clone() }, "It happened")
                            .await
                    }
                    ["show", name] => {
                        self.done_or_error(
                            Action::Occasion {
                                dev: dev.clone(),
                                name: (*name).to_owned(),
                            },
                            "It happened",
                        )
                        .await
                    }
                    ["set", capability, value, data] => {
                        let data = match *data {
                            "true" => Data::Bool(true),
                            "false" => Data::Bool(false),
                            t => t
                                .parse()
                                .map(Data::Number)
                                .unwrap_or_else(|_| Data::Text(t.to_owned())),
                        };
                        self.done_or_error(
                            Action::Set {
                                dev: dev.clone(),
                                capability: (*capability).to_owned(),
                                value: (*value).to_owned(),
                                data,
                                hold_s: None,
                            },
                            "It happened",
                        )
                        .await
                    }
                    ["number", capability, value] => {
                        let (capability, value) = ((*capability).to_owned(), (*value).to_owned());
                        let form = number_form(&capability, &value);
                        self.keep(
                            &flow_id,
                            State::EventNumber {
                                dev: dev.clone(),
                                capability,
                                value,
                            },
                        );
                        Step::form("Which value?", None, form)
                    }
                    _ => {
                        let choices = self.event_choices(&dev);
                        self.keep(&flow_id, State::EventWhat { dev });
                        Step::choice("What happens?", Some("Pick one of the list.".into()), choices)
                    }
                }
            }
            State::EventNumber {
                dev,
                capability,
                value,
            } => match number_field(input, "value") {
                Some(n) => {
                    self.done_or_error(
                        Action::Set {
                            dev,
                            capability,
                            value,
                            data: Data::Number(n),
                            hold_s: None,
                        },
                        "It happened",
                    )
                    .await
                }
                None => {
                    let form = number_form(&capability, &value);
                    self.keep(
                        &flow_id,
                        State::EventNumber {
                            dev,
                            capability,
                            value,
                        },
                    );
                    Step::form("Which value?", Some("A number is needed.".into()), form)
                }
            },
            State::Fault => match picked(input).as_deref() {
                Some(id) if Fault::of(id).is_some() => {
                    let what = Fault::of(id).unwrap_or(Fault::Offline);
                    let choices = self.fault_devices_for(what);
                    if choices.is_empty() {
                        Step::done(what.none_left(), None)
                    } else {
                        self.keep(&flow_id, State::FaultDevice { what });
                        Step::choice("Which device?", None, choices)
                    }
                }
                Some("leave") => {
                    let choices = self.leave_devices();
                    if choices.is_empty() {
                        Step::done("No Zigbee device is on its network", None)
                    } else {
                        self.keep(&flow_id, State::FaultLeave);
                        Step::choice("Which device?", None, choices)
                    }
                }
                Some("replace") => {
                    let choices = self.replace_devices();
                    if choices.is_empty() {
                        Step::done("There is no device to break", None)
                    } else {
                        self.keep(&flow_id, State::FaultReplace);
                        Step::choice("Which device breaks?", None, choices)
                    }
                }
                Some("burst") => {
                    self.done_or_error(
                        Action::Burst {
                            count: 10_000.min(MAX_BURST),
                            dev: None,
                        },
                        "The burst is on its way",
                    )
                    .await
                }
                Some("gap") => self.done_or_error(Action::Gap, "Changes were lost").await,
                Some("slow") => {
                    self.done_or_error(Action::Slow { ms: 3000, count: 5 }, "The module answers slowly")
                        .await
                }
                Some("crash") => {
                    self.done_or_error(Action::Crash { code: 1 }, "The module stops now")
                        .await
                }
                _ => {
                    self.keep(&flow_id, State::Fault);
                    fault_step()
                }
            },
            State::FaultDevice { what } => {
                let dev = picked(input).filter(|d| self.by_id.contains_key(d));
                match dev {
                    Some(id) => {
                        let dev = Some(id.clone());
                        let action = match what {
                            Fault::Offline | Fault::OutOfReach => Action::Offline {
                                dev,
                                seconds: None,
                                stay: what == Fault::OutOfReach,
                            },
                            Fault::Online => Action::Online {
                                dev,
                                report: Report::All,
                            },
                            Fault::Quiet => Action::Online {
                                dev,
                                report: Report::None,
                            },
                            Fault::TooOld | Fault::NewEnough => Action::FirmwareTooOld {
                                dev: id,
                                too_old: what == Fault::TooOld,
                            },
                        };
                        self.done_or_error(action, "Done").await
                    }
                    None => {
                        self.keep(&flow_id, State::FaultDevice { what });
                        Step::choice(
                            "Which device?",
                            Some("Pick one of the list.".into()),
                            self.fault_devices_for(what),
                        )
                    }
                }
            }
            State::FaultLeave => match picked(input).and_then(|d| self.by_id.get(&d).copied()) {
                Some(key) => {
                    self.leave(key);
                    Step::done(
                        "It left its network",
                        Some("It joins again when a pairing window opens on its network.".into()),
                    )
                }
                None => {
                    self.keep(&flow_id, State::FaultLeave);
                    Step::choice(
                        "Which device?",
                        Some("Pick one of the list.".into()),
                        self.leave_devices(),
                    )
                }
            },
            State::FaultReplace => match picked(input).filter(|d| self.by_id.contains_key(d)) {
                Some(dev) => {
                    self.done_or_error(Action::Replacement { dev, ty: None }, "A new one joined")
                        .await
                }
                None => {
                    self.keep(&flow_id, State::FaultReplace);
                    Step::choice(
                        "Which device breaks?",
                        Some("Pick one of the list.".into()),
                        self.replace_devices(),
                    )
                }
            },
            State::Scale => match picked(input).as_deref() {
                Some("s100") => self.scale_to(100, None, None).await,
                Some("s500") => self.scale_to(500, None, None).await,
                Some("none") => self.scale_to(0, None, None).await,
                Some("other") => {
                    self.keep(&flow_id, State::ScaleForm);
                    Step::form("How many sensors?", None, scale_form())
                }
                _ => {
                    self.keep(&flow_id, State::Scale);
                    self.scale_step()
                }
            },
            State::Lines => match lines_read(input) {
                Ok(said) => Step::done("The text arrived", Some(said)),
                Err(problem) => {
                    self.keep(&flow_id, State::Lines);
                    lines_step(Some(problem))
                }
            },
            State::ScaleForm => {
                let count = number_field(input, "count");
                match count {
                    Some(n) if (0.0..=home::MAX_GENERATED as f64).contains(&n) => {
                        let report = number_field(input, "report_s").map(|r| r.clamp(1.0, 3600.0));
                        let rooms = number_field(input, "rooms").map(|r| r.clamp(0.0, 50.0) as u32);
                        self.scale_to(n as u32, report, rooms).await
                    }
                    _ => {
                        self.keep(&flow_id, State::ScaleForm);
                        Step::form(
                            "How many sensors?",
                            Some(format!("A number from 0 to {} is needed.", home::MAX_GENERATED)),
                            scale_form(),
                        )
                    }
                }
            }
        };
        Ok(SetupStep::new(flow_id, step))
    }

    async fn done_or_error(&mut self, action: Action, title: &str) -> Step {
        match self.act(action, None).await {
            Ok(text) => Step::done(title, text),
            Err(e) => Step::error("That did not work", Some(e.message)),
        }
    }

    async fn scale_to(&mut self, count: u32, report_s: Option<f64>, rooms: Option<u32>) -> Step {
        let g = (count > 0).then(|| Generate {
            climate_sensors: count,
            report_s: report_s.or_else(|| self.home.generate.as_ref().and_then(|g| g.report_s)),
            rooms: rooms.or_else(|| self.home.generate.as_ref().and_then(|g| g.rooms)),
            removed: Vec::new(),
        });
        match self.set_generated(g).await {
            Ok((added, removed)) if count == 0 => Step::done(
                "The generated sensors are gone",
                Some(format!("{removed} removed; {added} added.")),
            ),
            Ok((added, removed)) => Step::done(
                format!("{count} generated sensors"),
                Some(format!(
                    "{added} added, {removed} removed: {} values in all, each sensor reporting every {} s.",
                    count * 4,
                    self.home
                        .generate
                        .as_ref()
                        .and_then(|g| g.report_s)
                        .unwrap_or(60.0)
                )),
            ),
            Err(e) => Step::error("The sensors could not be changed", Some(e)),
        }
    }

    fn scale_step(&self) -> Step {
        let now = self
            .home
            .generate
            .as_ref()
            .map(|g| g.climate_sensors)
            .unwrap_or(0);
        let mut choices = vec![
            choice("s100", "100 sensors", Some("400 values: a typical home's size")),
            choice("s500", "500 sensors", Some("2,000 values: the upper target")),
            choice(
                "other",
                "Another number",
                Some("Choose the number, how often they report and how many rooms"),
            ),
        ];
        if now > 0 {
            choices.push(choice("none", "Remove the generated sensors", None));
        }
        Step::choice(
            "How many temperature and humidity sensors?",
            Some(format!(
                "Each has 4 values: temperature, humidity, battery level and low battery. There are {now} now."
            )),
            choices,
        )
    }

    fn listed_devices(&self) -> impl Iterator<Item = &crate::sim::SimDevice> {
        let mut devs: Vec<_> = self.devices.values().filter(|d| !d.generated).collect();
        devs.sort_by_key(|d| d.label());
        devs.into_iter().take(MAX_CHOICES)
    }

    fn event_devices(&self) -> Vec<Choice> {
        self.listed_devices()
            .map(|d| {
                Choice::new(d.id.clone(), d.label()).text(match &d.spec.room {
                    Some(r) => format!("{}, {r}", d.spec.ty.title()),
                    None => d.spec.ty.title().to_owned(),
                })
            })
            .collect()
    }

    /// The devices on a Zigbee network that are on it.
    fn leave_devices(&self) -> Vec<Choice> {
        self.listed_devices()
            .filter(|d| crate::types::on_zigbee(&d.spec) && d.device.left_at.is_none())
            .map(|d| choice(&d.id, &d.label(), Some(d.spec.ty.title())))
            .collect()
    }

    /// Every listed device, to break and replace.
    fn replace_devices(&self) -> Vec<Choice> {
        self.listed_devices()
            .map(|d| choice(&d.id, &d.label(), Some(d.spec.ty.title())))
            .collect()
    }

    fn fault_devices(&self, offline: bool) -> Vec<Choice> {
        self.listed_devices()
            .filter(|d| d.online == offline)
            .map(|d| choice(&d.id, &d.label(), Some(d.spec.ty.title())))
            .collect()
    }

    /// The devices a fault can be done to: those offline or online, or
    /// those whose firmware is not too old, or is.
    fn fault_devices_for(&self, what: Fault) -> Vec<Choice> {
        match what {
            Fault::TooOld | Fault::NewEnough => self
                .listed_devices()
                .filter(|d| d.device.firmware_required.is_some() == (what == Fault::NewEnough))
                .map(|d| choice(&d.id, &d.label(), Some(d.spec.ty.title())))
                .collect(),
            _ => self.fault_devices(!what.brings_back()),
        }
    }

    fn event_choices(&self, id: &str) -> Vec<Choice> {
        let Some(d) = self.by_id.get(id).and_then(|k| self.devices.get(k)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for p in &d.device.parts {
            if p.capabilities.iter().any(|c| c.capability == "button") {
                let name = p
                    .label
                    .clone()
                    .filter(|_| p.part != "main")
                    .unwrap_or_else(|| "the button".into());
                out.push(choice(
                    &format!("press/{}/pressed", p.part),
                    &format!("Press {name}"),
                    None,
                ));
                out.push(choice(
                    &format!("press/{}/multi_pressed", p.part),
                    &format!("Press {name} twice"),
                    None,
                ));
                out.push(choice(
                    &format!("press/{}/long_pressed", p.part),
                    &format!("Hold {name} down"),
                    None,
                ));
            }
        }
        let has = |c: &str, v: &str| d.idx(c, v).is_some();
        if has("occupancy", "occupied") || has("camera", "motion") {
            out.push(choice("motion", "Detect motion", None));
        }
        if has("camera", "person") {
            out.push(choice("set/camera/person/true", "A person is seen", None));
            out.push(choice("set/camera/person/false", "No one is seen", None));
        }
        for name in d.spec.occasions.keys() {
            out.push(choice(
                &format!("show/{name}"),
                &format!("Its picture shows: {}", name.replace('_', " ")),
                Some("For 5 minutes"),
            ));
        }
        if has("contact", "open") {
            out.push(choice("set/contact/open/true", "Open", None));
            out.push(choice("set/contact/open/false", "Close", None));
        }
        if has("water_leak", "leak") {
            out.push(choice("set/water_leak/leak/true", "Water is detected", None));
            out.push(choice("set/water_leak/leak/false", "Dry again", None));
        }
        if has("onoff", "on") {
            out.push(choice("set/onoff/on/true", "Switched on by hand", None));
            out.push(choice("set/onoff/on/false", "Switched off by hand", None));
        }
        if has("temperature_measurement", "temperature") {
            out.push(choice(
                "number/temperature_measurement/temperature",
                "Set the temperature",
                Some("Held for 10 minutes, then it follows the day again"),
            ));
        }
        if has("humidity_measurement", "humidity") {
            out.push(choice(
                "number/humidity_measurement/humidity",
                "Set the humidity",
                None,
            ));
        }
        if has("illuminance_measurement", "illuminance") {
            out.push(choice(
                "number/illuminance_measurement/illuminance",
                "Set the light level",
                None,
            ));
        }
        if has("smoke", "detected") {
            out.push(choice("set/smoke/detected/true", "Smoke is detected", None));
            out.push(choice("set/smoke/detected/false", "The smoke clears", None));
        }
        if has("carbon_monoxide", "detected") {
            out.push(choice(
                "set/carbon_monoxide/detected/true",
                "Carbon monoxide is detected",
                None,
            ));
            out.push(choice(
                "set/carbon_monoxide/detected/false",
                "The carbon monoxide clears",
                None,
            ));
        }
        if has("lock", "state") {
            out.push(choice("set/lock/state/jammed", "The lock jams", None));
            out.push(choice("set/lock/state/locked", "Locked by hand", None));
            out.push(choice("set/lock/state/unlocked", "Unlocked by hand", None));
        }
        if has("alarm_panel", "state") {
            out.push(choice(
                "trigger",
                "The alarm goes off",
                Some("As when a sensor trips it while it is armed"),
            ));
            out.push(choice(
                "set/alarm_panel/state/disarmed",
                "Disarmed at the panel",
                None,
            ));
        }
        if has("siren", "active") {
            out.push(choice("set/siren/active/false", "Silenced at the siren", None));
        }
        if has("vacuum", "state") {
            out.push(choice("set/vacuum/state/error", "It gets stuck", None));
            out.push(choice("set/vacuum/state/docked", "Put back on its dock", None));
        }
        if has("window_covering", "position") {
            out.push(choice(
                "number/window_covering/position",
                "Moved by hand",
                Some("To how far open, in percent"),
            ));
        }
        if has("media_playback", "state") {
            out.push(choice(
                "set/media_playback/state/paused",
                "Paused on the device",
                None,
            ));
        }
        if has("thermostat", "setpoint") {
            out.push(choice(
                "number/thermostat/setpoint",
                "The setpoint is turned on the device",
                None,
            ));
        }
        if has("co2_measurement", "co2") {
            out.push(choice(
                "number/co2_measurement/co2",
                "Set the carbon dioxide",
                Some("Held for 10 minutes"),
            ));
        }
        if has("pm25_measurement", "pm25") {
            out.push(choice(
                "number/pm25_measurement/pm25",
                "Set the fine particles",
                Some("Held for 10 minutes"),
            ));
        }
        if has("battery", "level") {
            out.push(choice("set/battery/level/9", "The battery runs low", None));
            out.push(choice("set/battery/level/100", "A new battery", None));
        }
        out
    }
}

fn clock_step(problem: Option<&str>) -> Step {
    Step::form(
        "Set the clock of the simulated devices",
        problem.map(str::to_owned),
        json!({"type": "object", "properties": {
            "at": {"type": "integer", "title": "Milliseconds since 1970"}}}),
    )
}

fn type_step(text: Option<&str>) -> Step {
    Step::choice(
        "Which simulated device?",
        text.map(str::to_owned),
        types::ALL
            .iter()
            .map(|t| choice(t.id(), t.title(), Some(t.text())))
            .collect(),
    )
}

fn name_step(ty: DeviceType, text: Option<&str>) -> Step {
    Step::form(
        format!("Name the {}", ty.title_in_text()),
        Some(
            text.unwrap_or("The label is the device's own name; the room is a suggestion.")
                .to_owned(),
        ),
        json!({
            "type": "object",
            "required": ["label"],
            "properties": {
                "label": {
                    "type": "string", "title": "Label", "minLength": 1, "maxLength": home::MAX_LABEL,
                    "default": ty.title()
                },
                "room": {
                    "type": "string", "title": "Room", "maxLength": home::MAX_ROOM,
                    "description": "Hall, Living room, Kitchen, Bedroom, Bathroom, or any other"
                }
            }
        }),
    )
}

fn fault_step() -> Step {
    Step::choice(
        "Which fault?",
        None,
        vec![
            choice(
                "offline",
                "Take a device offline",
                Some("Its values become unavailable"),
            ),
            choice(
                "out_of_reach",
                "Take a device out of reach",
                Some("It does not come back, not even when it is reconnected"),
            ),
            choice("online", "Bring a device back online", None),
            choice(
                "quiet",
                "Bring a device back without a report",
                Some(
                    "It is online again but reports nothing, and answers no read until it reports by itself",
                ),
            ),
            choice(
                "leave",
                "Make a Zigbee device leave its network",
                Some("It joins again in the next pairing window on its network"),
            ),
            choice(
                "too_old",
                "Make a device's firmware too old",
                Some("As after an older firmware was put on it: it is shown and not used"),
            ),
            choice(
                "new_enough",
                "Make a device's firmware new enough again",
                Some("For a device whose firmware is too old"),
            ),
            choice(
                "replace",
                "Break a device and bring a new one",
                Some("It stops answering, and a new one of its kind joins, to replace it with"),
            ),
            choice(
                "burst",
                "Send a burst of 10,000 changes",
                Some("Sensor values change as fast as the module can send them"),
            ),
            choice(
                "gap",
                "Lose changes",
                Some("The module drops changes and says so; the core takes new snapshots"),
            ),
            choice("slow", "Answer slowly", Some("The next 5 answers come 3 s late")),
            choice(
                "crash",
                "Stop the module with an error",
                Some("The process exits; the module host restarts it"),
            ),
        ],
    )
}

fn number_form(capability: &str, value: &str) -> Value {
    let def = homesm_base::catalogue::Catalogue::get()
        .capability(capability)
        .and_then(|c| c.value(value));
    let mut field = json!({
        "type": "number",
        "title": def.map(|d| d.title.clone()).unwrap_or_else(|| value.to_owned()),
    });
    if let Some(d) = def {
        if let Some(min) = d.min {
            field["minimum"] = json!(min);
        }
        if let Some(max) = d.max {
            field["maximum"] = json!(max);
        }
        if let Some(unit) = &d.unit {
            field["description"] = json!(format!("In {unit}"));
        }
    }
    json!({ "type": "object", "required": ["value"], "properties": { "value": field } })
}

/// The `lines` conversation's form: one `multiline` field, as a module asks
/// for a configuration file.
fn lines_step(problem: Option<&str>) -> Step {
    Step::form(
        "Paste a text of several lines",
        Some(
            problem
                .unwrap_or(
                    "Paste or type any text of several lines. The simulation says what arrived: \
                     how many lines and characters and which line ends, never the text.",
                )
                .to_owned(),
        ),
        json!({
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": {
                    "type": "string", "title": "Text", "format": "multiline", "minLength": 1,
                    "maxLength": MAX_LINES_TEXT, "description": "Up to 4,096 characters, line ends as typed"
                }
            }
        }),
    )
}

/// What arrived of the `lines` text, counted and never repeated, or what is wrong with it.
fn lines_read(input: &Map<String, Value>) -> Result<String, &'static str> {
    let Some(text) = input
        .get("text")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return Err("A text is needed.");
    };
    let chars = text.chars().count();
    if chars > MAX_LINES_TEXT {
        return Err("The text is longer than 4,096 characters.");
    }
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf + lf == 0 {
        return Err("The text arrived on one line: its line ends were lost. Paste it here again.");
    }
    let ends = match (crlf, lf) {
        (0, _) => "LF",
        (_, 0) => "CRLF",
        _ => "CRLF and LF",
    };
    let lines = match text.lines().count() {
        1 => "1 line".to_owned(),
        n => format!("{n} lines"),
    };
    Ok(format!(
        "{lines} and {chars} characters, with the line ends {ends}."
    ))
}

fn scale_form() -> Value {
    json!({
        "type": "object",
        "required": ["count"],
        "properties": {
            "count": {
                "type": "integer", "title": "Sensors", "minimum": 0, "maximum": home::MAX_GENERATED,
                "default": 100, "description": "Each has 4 values"
            },
            "report_s": {
                "type": "integer", "title": "Seconds between reports", "minimum": 1, "maximum": 3600,
                "default": 60
            },
            "rooms": {
                "type": "integer", "title": "Rooms to spread them over", "minimum": 0, "maximum": 50,
                "default": 0
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_read_in_several_shapes() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(picked(&m(json!({"choice": "plug"}))).as_deref(), Some("plug"));
        assert_eq!(picked(&m(json!({"id": "plug"}))).as_deref(), Some("plug"));
        assert_eq!(picked(&m(json!({"anything": "plug"}))).as_deref(), Some("plug"));
        assert_eq!(picked(&m(json!({"a": "x", "b": "y"}))), None);
        assert_eq!(picked(&m(json!({}))), None);
    }

    #[test]
    fn a_text_of_several_lines_is_counted_in_characters_and_never_said_back() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        let said = lines_read(&m(
            json!({"text": "[Interface]\r\nPrivateKey = secret\n\u{1F600}"}),
        ))
        .unwrap();
        assert_eq!(said, "3 lines and 34 characters, with the line ends CRLF and LF.");
        assert!(!said.contains("secret"));
        let most = "\u{1F600}".repeat(MAX_LINES_TEXT - 1) + "\n";
        assert!(lines_read(&m(json!({ "text": most.clone() }))).is_ok());
        assert!(lines_read(&m(json!({ "text": most + "x" }))).is_err());
        let one = lines_read(&m(json!({"text": "one line"}))).unwrap_err();
        assert!(one.contains("line ends were lost"));
        assert!(lines_read(&m(json!({}))).is_err());
        let form = lines_step(None).form.unwrap();
        assert_eq!(form["properties"]["text"]["format"], "multiline");
    }

    #[test]
    fn forms_use_the_protocol_subset() {
        for form in [
            scale_form(),
            number_form("temperature_measurement", "temperature"),
            name_step(DeviceType::Plug, None).form.unwrap(),
            lines_step(None).form.unwrap(),
        ] {
            assert_eq!(form["type"], "object");
            for (_, f) in form["properties"].as_object().unwrap() {
                let t = f["type"].as_str().unwrap();
                assert!(["string", "integer", "number", "boolean"].contains(&t));
            }
        }
    }
}
