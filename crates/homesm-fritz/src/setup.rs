//! The set-up conversations:
//!
//! - `add`: an SSDP search for TR-064's device type, a list of the boxes
//!   that answered with "Enter an address", a form for the FRITZ!Box user
//!   (and the address), then a first sign-in to both interfaces; it ends
//!   with the box added, or with what went wrong in plain words.
//! - `follow`: the hosts a box knows, the ones it sees now first, with
//!   "Enter a MAC address"; the one chosen becomes a device whose presence
//!   follows the box.

use std::time::Duration;

use homesm_modkit::local::{self, Target};
use homesm_modkit::ssdp;
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::fritzbox::{self, Conn, Login, ToBox};
use crate::model::{self, Profile};
use crate::store::{Followed, Stored};
use crate::tr064::{self, Fail, Host, Tr064, arg};
use crate::{MAX_BOXES, MAX_FOLLOWED, Module, aha};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Choices offered at most: the hosts a box lists.
const MAX_CHOICES: usize = 30;
const MAX_ADDRESS: usize = 253;
const MAX_USER: usize = 64;
const MAX_PASSWORD: usize = 128;
/// TR-064's device type, which a FRITZ!Box answers an SSDP search for.
const DEVICE_TYPE: &str = "urn:dslforum-org:device:InternetGatewayDevice:1";

/// A box that answered the search.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub host: String,
    pub tr064_port: u16,
    pub title: String,
}

/// A box ready to be added.
#[derive(Clone)]
pub struct Probed {
    pub login: Login,
    pub serial: String,
    pub profile: Profile,
    /// The user may use the smart home; `None` when the box has none.
    pub smart_home: Option<bool>,
}

pub enum Event {
    Found {
        flow: String,
        boxes: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Box<Result<Probed, String>>,
    },
    Listed {
        flow: String,
        box_id: String,
        result: Result<Vec<Host>, String>,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    /// The user and password, and the address when no found box was picked.
    Form(Option<Found>),
    Connecting,
    PickBox(Vec<String>),
    Listing,
    PickHost(String, Vec<Host>),
    Mac(String),
    Ended(Step),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

/// A box from one SSDP answer: its description's address, from a FRITZ!Box
/// (the answer's `SERVER` names AVM).
fn found(m: &ssdp::Message) -> Option<Found> {
    let server = m.server.clone().unwrap_or_default();
    if !server.contains("AVM") && !server.contains("FRITZ") {
        return None;
    }
    let loc = m.location.as_deref()?;
    let rest = loc.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    let (host, port) = local::parse_host(authority, tr064::PORT)?;
    let model = server
        .split(" UPnP")
        .next()
        .map(str::trim)
        .filter(|m| m.starts_with("FRITZ!"))
        .unwrap_or("FRITZ!Box");
    Some(Found {
        title: format!("{model} at {host}"),
        host,
        tr064_port: port,
    })
}

/// Asks the network for FRITZ!Boxes for `wait`; nothing when `wait` is 0.
pub async fn search(wait: Duration) -> Vec<Found> {
    if wait.is_zero() {
        return Vec::new();
    }
    let answers = ssdp::search(&[DEVICE_TYPE], std::net::SocketAddr::V4(ssdp::GROUP), wait)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("the SSDP search failed: {e}");
            Vec::new()
        });
    let mut out: Vec<Found> = Vec::new();
    for f in answers.iter().filter_map(found) {
        if !out.iter().any(|o| o.host == f.host) && out.len() < MAX_BOXES * 2 {
            out.push(f);
        }
    }
    out
}

/// Signs in to both interfaces once and reads what the box is.
pub async fn probe(login: Login) -> Result<Probed, String> {
    let mut tr = Tr064::new(
        Target::plain(login.host.clone(), login.tr064_port),
        login.user.clone(),
        login.password.clone(),
    );
    let host = login.host.clone();
    let words = |e: Fail| match e {
        Fail::Unreachable(_) => format!("Nothing answered TR-064 at {host}: is it the FRITZ!Box's address?"),
        Fail::Refused(_) => "The FRITZ!Box refused the user name or password.".to_owned(),
        Fail::Missing(m) => format!("{}.", capital(&m)),
        Fail::Session | Fail::Other(_) => {
            format!("The FRITZ!Box answered what this module cannot read: {e}.")
        }
    };
    let desc = tr.describe().await.map_err(words)?;
    let control = desc
        .control(tr064::DEVICE_INFO)
        .ok_or_else(|| "The box describes no DeviceInfo: it is not a FRITZ!Box.".to_owned())?
        .to_owned();
    let info = tr
        .call(tr064::DEVICE_INFO, &control, "GetInfo", &[])
        .await
        .map_err(words)?;
    let serial = arg(&info, "SerialNumber").unwrap_or_default().to_owned();
    if model::box_id(&serial).is_none() {
        return Err("The FRITZ!Box gave no serial number.".into());
    }
    let profile = Profile {
        model: arg(&info, "ModelName")
            .filter(|m| !m.is_empty())
            .map_or_else(|| desc.model.clone(), str::to_owned),
        firmware: arg(&info, "SoftwareVersion").unwrap_or_default().to_owned(),
        line: desc.control(tr064::COMMON_IF).is_some(),
        guest: desc.guest_wifi(),
    };
    let web = Target::plain(login.host.clone(), login.web_port);
    let smart_home = match aha::login(&web, &login.user, &login.password).await {
        Ok(s) => Some(s.smart_home),
        Err(Fail::Missing(_)) | Err(Fail::Unreachable(_)) => None,
        Err(e) => return Err(words(e)),
    };
    Ok(Probed {
        login,
        serial,
        profile,
        smart_home,
    })
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn failed(text: String) -> Step {
    Step::error("The FRITZ!Box was not added", Some(text))
}

fn login_step(address: bool, text: Option<String>) -> Step {
    let mut props = Map::new();
    if address {
        props.insert(
            "address".into(),
            json!({
                "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                "default": "fritz.box",
                "description": "fritz.box, or its IP address such as 192.168.178.1"
            }),
        );
    }
    props.insert(
        "user".into(),
        json!({"type": "string", "title": "FRITZ!Box user", "minLength": 1, "maxLength": MAX_USER}),
    );
    props.insert(
        "password".into(),
        json!({"type": "string", "title": "Password", "format": "password", "minLength": 1, "maxLength": MAX_PASSWORD}),
    );
    let mut required = vec!["user", "password"];
    if address {
        required.insert(0, "address");
    }
    Step::form(
        "Sign in to the FRITZ!Box",
        Some(text.unwrap_or_else(|| {
            "A FRITZ!Box user with the rights \"FRITZ!Box settings\" and \"Smart Home\" (System › FRITZ!Box Users; make one for HomeSM), and \"Allow access for applications\" on under Home Network › Network › Network Settings."
                .into()
        })),
        json!({"type": "object", "required": required, "properties": props}),
    )
}

fn mac_step(text: Option<String>) -> Step {
    Step::form(
        "The device's MAC address",
        Some(text.unwrap_or_else(|| {
            "As the FRITZ!Box shows it under Home Network › Network, such as 3A:1F:7C:20:9B:44. A phone uses a private address for each Wi-Fi network: take the one the box shows.".into()
        })),
        json!({
            "type": "object", "required": ["mac"],
            "properties": {"mac": {"type": "string", "title": "MAC address", "minLength": 12, "maxLength": 17}}
        }),
    )
}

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
        .filter(|a| !a.is_empty() && a.len() <= max)
        .map(str::to_owned)
}

impl Module {
    pub(crate) fn event(&mut self, e: Event) {
        let (flow, state, step) = match e {
            Event::Found { flow, boxes } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = self.pick_step(&boxes);
                (flow, FlowState::Pick(boxes), step)
            }
            Event::Probed { flow, result } => {
                let step = match *result {
                    Ok(p) => self.add(p),
                    Err(why) => failed(why),
                };
                (flow, FlowState::Ended(step.clone()), step)
            }
            Event::Listed { flow, box_id, result } => match result {
                Ok(hosts) => {
                    let step = self.hosts_step(&box_id, &hosts);
                    (flow, FlowState::PickHost(box_id, hosts), step)
                }
                Err(why) => {
                    let step = Step::error("The FRITZ!Box's devices were not read", Some(why));
                    (flow, FlowState::Ended(step.clone()), step)
                }
            },
        };
        if self.flows.contains_key(&flow) {
            self.set_state(&flow, state);
            self.notifier.setup_updated(SetupStep::new(flow, step));
        }
    }

    /// Adds a box, or gives one already here its new address and user.
    fn add(&mut self, p: Probed) -> Step {
        let Some(id) = model::box_id(&p.serial) else {
            return failed("The FRITZ!Box gave no serial number.".into());
        };
        let name = if p.profile.model.is_empty() {
            "The FRITZ!Box".to_owned()
        } else {
            p.profile.model.clone()
        };
        let smart = match p.smart_home {
            Some(true) => format!(
                " Its FRITZ!SmartHome devices are read every {} seconds.",
                fritzbox::AHA_INTERVAL.as_secs()
            ),
            Some(false) => " The user may not use the smart home, so its FRITZ!SmartHome devices are not read: give it the right \"Smart Home\".".to_owned(),
            None => String::new(),
        };
        if let Some(s) = self.store.boxes.iter_mut().find(|b| b.id == id) {
            s.host = p.login.host.clone();
            s.web_port = p.login.web_port;
            s.tr064_port = p.login.tr064_port;
            s.user = p.login.user.clone();
            s.password = p.login.password.clone();
            s.profile = p.profile;
            s.ignored.clear();
            let login = Self::login(s);
            self.save();
            if let Some(h) = self.boxes.get(&id) {
                let _ = h.tx.try_send(ToBox::Login(Box::new(login)));
                let _ = h.tx.try_send(ToBox::Ignored(Vec::new()));
            }
            return Step::done(
                format!("{name} is already here"),
                Some(format!(
                    "It is reached at {} with the user {} now.{smart}",
                    p.login.host, p.login.user
                )),
            );
        }
        if self.store.boxes.len() >= MAX_BOXES {
            return failed(format!("This module serves at most {MAX_BOXES} FRITZ!Boxes."));
        }
        let s = Stored {
            id: id.clone(),
            serial: p.serial,
            host: p.login.host.clone(),
            web_port: p.login.web_port,
            tr064_port: p.login.tr064_port,
            user: p.login.user,
            password: p.login.password,
            profile: p.profile,
            hosts: Vec::new(),
            dect: Vec::new(),
            ignored: Vec::new(),
        };
        self.store.boxes.push(s.clone());
        self.save();
        self.spawn(&s);
        tracing::info!("added {id} at {}", s.host);
        Step::done(
            format!("Added {name}"),
            Some(format!(
                "Reached at {} over TR-064; its line, its guest Wi-Fi and its running time are read every {} seconds.{smart} To follow a phone it sees, choose \"Follow a phone the FRITZ!Box sees\".",
                s.host,
                fritzbox::TR_INTERVAL.as_secs()
            )),
        )
    }

    fn pick_step(&self, found: &[Found]) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .enumerate()
            .map(|(i, f)| Choice::new(format!("b{i}"), f.title.clone()))
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a box that was not found"));
        let text = match found.len() {
            0 => "No FRITZ!Box answered on this network.".to_owned(),
            1 => "One FRITZ!Box answered.".to_owned(),
            n => format!("{n} FRITZ!Boxes answered."),
        };
        Step::choice("Which FRITZ!Box?", Some(text), choices)
    }

    fn hosts_step(&self, box_id: &str, hosts: &[Host]) -> Step {
        let followed: Vec<&str> = self
            .store
            .boxes
            .iter()
            .flat_map(|b| b.hosts.iter().map(|h| h.mac.as_str()))
            .collect();
        let serial = self
            .store
            .boxes
            .iter()
            .find(|b| b.id == box_id)
            .map(|b| b.serial.to_ascii_lowercase())
            .unwrap_or_default();
        let mut list: Vec<&Host> = hosts
            .iter()
            .filter(|h| !followed.contains(&h.mac.as_str()) && h.mac != serial)
            .collect();
        list.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.cmp(&b.name)));
        let mut choices: Vec<Choice> = list
            .iter()
            .take(MAX_CHOICES)
            .map(|h| {
                let title = if h.name.is_empty() {
                    tr064::mac_colons(&h.mac)
                } else {
                    h.name.clone()
                };
                let mut notes = Vec::new();
                if !h.ip.is_empty() {
                    notes.push(h.ip.clone());
                }
                notes.push(if h.active {
                    "seen now".into()
                } else {
                    "not seen now".into()
                });
                if h.guest {
                    notes.push("on the guest Wi-Fi".into());
                }
                Choice::new(h.mac.clone(), title).text(notes.join(", "))
            })
            .collect();
        choices.push(Choice::new("mac", "Enter a MAC address").text("For a device the list does not show"));
        Step::choice(
            "Which phone?",
            Some("The devices the FRITZ!Box knows, those it sees now first. A phone is at home while the box sees it.".into()),
            choices,
        )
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
        if p.flow != "add" && p.flow != "follow" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add, follow", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of FRITZ!Boxes cannot be read", Some(why.clone())),
            ));
        }
        if p.flow == "follow" {
            let ids: Vec<String> = self.store.boxes.iter().map(|b| b.id.clone()).collect();
            return Ok(match ids.as_slice() {
                [] => SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    Step::error(
                        "Add a FRITZ!Box first",
                        Some("Phones are followed through a FRITZ!Box this module reads.".into()),
                    ),
                ),
                [one] => {
                    let one = one.clone();
                    let flow = self.open(FlowState::Listing);
                    let step = self.list(&flow, &one);
                    SetupStep::new(flow, step)
                }
                _ => {
                    let choices = self
                        .store
                        .boxes
                        .iter()
                        .map(|b| {
                            let title = if b.profile.model.is_empty() {
                                "FRITZ!Box".to_owned()
                            } else {
                                b.profile.model.clone()
                            };
                            Choice::new(b.id.clone(), title).text(b.host.clone())
                        })
                        .collect();
                    let flow = self.open(FlowState::PickBox(ids));
                    SetupStep::new(
                        flow,
                        Step::choice("Which FRITZ!Box sees the phone?", None, choices),
                    )
                }
            });
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.settings.discovery;
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let boxes = search(wait).await;
            let _ = tx.send(Event::Found { flow, boxes }).await;
        });
        Ok(SetupStep::new(
            flow_id,
            Step::progress(
                "Looking for FRITZ!Boxes",
                Some("Asking the network for a few seconds.".into()),
                0.0,
            ),
        ))
    }

    /// Reads a box's host list for the `follow` conversation.
    fn list(&mut self, flow_id: &str, box_id: &str) -> Step {
        let Some(s) = self.store.boxes.iter().find(|b| b.id == box_id) else {
            return Step::error("That FRITZ!Box is no longer here", None);
        };
        let login = Self::login(s);
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let box_id = box_id.to_owned();
        tokio::spawn(async move {
            let mut c = Conn::new(&login);
            let result = fritzbox::host_list(&mut c).await.map_err(|e| match e {
                Fail::Missing(_) => {
                    "The FRITZ!Box gives no list of its devices (it needs FRITZ!OS 7.10 or later): enter the phone's MAC address instead.".to_owned()
                }
                e => format!("{}.", capital(&e.to_string())),
            });
            let _ = tx.send(Event::Listed { flow, box_id, result }).await;
        });
        self.set_state(flow_id, FlowState::Listing);
        Step::progress(
            "Reading the FRITZ!Box's devices",
            Some("Asking the box which devices it knows.".into()),
            0.0,
        )
    }

    /// Follows a host as presence.
    fn follow(&mut self, box_id: &str, mac: String, name: String) -> Step {
        let total: usize = self.store.boxes.iter().map(|b| b.hosts.len()).sum();
        if self
            .store
            .boxes
            .iter()
            .any(|b| b.hosts.iter().any(|h| h.mac == mac))
        {
            return Step::done(
                "Already followed",
                Some(format!("{} is followed already.", tr064::mac_colons(&mac))),
            );
        }
        if total >= MAX_FOLLOWED {
            return Step::error(
                "Not followed",
                Some(format!("This module follows at most {MAX_FOLLOWED} devices.")),
            );
        }
        let away = self.away();
        let Some(b) = self.store.boxes.iter_mut().find(|b| b.id == box_id) else {
            return Step::error("That FRITZ!Box is no longer here", None);
        };
        b.hosts.push(Followed {
            mac: mac.clone(),
            name: name.clone(),
        });
        let hosts = b.hosts.clone();
        if let Some(h) = self.boxes.get(box_id) {
            let _ = h.tx.try_send(ToBox::Hosts(hosts));
        }
        self.save();
        let shown = if name.is_empty() {
            tr064::mac_colons(&mac)
        } else {
            name
        };
        Step::done(
            format!("Following {shown}"),
            Some(format!(
                "It is at home while the FRITZ!Box sees it, and away {} after it last did. Link it to a person on their page under \"How HomeSM knows\".",
                match away.as_secs().div_ceil(60) {
                    1 => "a minute".to_owned(),
                    n => format!("{n} minutes"),
                }
            )),
        )
    }

    fn connect(&mut self, flow_id: &str, login: Login) -> Step {
        let tx = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let host = login.host.clone();
        tokio::spawn(async move {
            let result = probe(login).await;
            let _ = tx
                .send(Event::Probed {
                    flow,
                    result: Box::new(result),
                })
                .await;
        });
        self.set_state(flow_id, FlowState::Connecting);
        Step::progress(
            format!("Signing in to {host}"),
            Some("Reading what the FRITZ!Box is.".into()),
            0.0,
        )
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error("This set-up has ended", Some("Start it again.".into())),
            );
        };
        let state = flow.state.clone();
        let step = match state {
            FlowState::Searching => Step::progress(
                "Looking for FRITZ!Boxes",
                Some("Asking the network for a few seconds.".into()),
                0.0,
            ),
            FlowState::Connecting => {
                Step::progress("Signing in", Some("Reading what the FRITZ!Box is.".into()), 0.0)
            }
            FlowState::Listing => Step::progress(
                "Reading the FRITZ!Box's devices",
                Some("Asking the box which devices it knows.".into()),
                0.0,
            ),
            FlowState::Ended(s) => s,
            FlowState::Pick(found) => match picked(&p.input).as_deref() {
                Some("address") => {
                    self.set_state(&flow_id, FlowState::Form(None));
                    login_step(true, None)
                }
                Some(c) => match c
                    .strip_prefix('b')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                {
                    Some(f) => {
                        let f = f.clone();
                        self.set_state(&flow_id, FlowState::Form(Some(f)));
                        login_step(false, None)
                    }
                    None => self.pick_step(&found),
                },
                None => self.pick_step(&found),
            },
            FlowState::Form(f) => {
                let user = field(&p.input, "user", MAX_USER);
                let password = p
                    .input
                    .get("password")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && s.len() <= MAX_PASSWORD)
                    .map(str::to_owned);
                let target = match &f {
                    Some(found) => Some((found.host.clone(), 80, found.tr064_port)),
                    None => field(&p.input, "address", MAX_ADDRESS)
                        .and_then(|a| local::parse_host(&a, 80))
                        .map(|(h, port)| (h, port, self.settings.tr064_port)),
                };
                match (target, user, password) {
                    (Some((host, web_port, tr064_port)), Some(user), Some(password)) => self.connect(
                        &flow_id,
                        Login {
                            host,
                            web_port,
                            tr064_port,
                            user,
                            password,
                        },
                    ),
                    (None, _, _) => login_step(
                        f.is_none(),
                        Some(
                            "That is not an address: fritz.box, or an IP address such as 192.168.178.1."
                                .into(),
                        ),
                    ),
                    _ => login_step(
                        f.is_none(),
                        Some("The FRITZ!Box user and its password are both needed.".into()),
                    ),
                }
            }
            FlowState::PickBox(ids) => match picked(&p.input) {
                Some(id) if ids.contains(&id) => self.list(&flow_id, &id),
                _ => Step::choice(
                    "Which FRITZ!Box sees the phone?",
                    None,
                    ids.iter().map(|i| Choice::new(i.clone(), i.clone())).collect(),
                ),
            },
            FlowState::PickHost(box_id, hosts) => match picked(&p.input).as_deref() {
                Some("mac") => {
                    self.set_state(&flow_id, FlowState::Mac(box_id));
                    mac_step(None)
                }
                Some(mac) => match hosts.iter().find(|h| h.mac == mac) {
                    Some(h) => {
                        let step = self.follow(&box_id, h.mac.clone(), h.name.clone());
                        self.set_state(&flow_id, FlowState::Ended(step.clone()));
                        step
                    }
                    None => self.hosts_step(&box_id, &hosts),
                },
                None => self.hosts_step(&box_id, &hosts),
            },
            FlowState::Mac(box_id) => match field(&p.input, "mac", 17).and_then(|m| tr064::mac12(&m)) {
                Some(mac) => {
                    let step = self.follow(&box_id, mac, String::new());
                    self.set_state(&flow_id, FlowState::Ended(step.clone()));
                    step
                }
                None => mac_step(Some(
                    "That is not a MAC address: six pairs of hexadecimal digits, such as 3A:1F:7C:20:9B:44."
                        .into(),
                )),
            },
        };
        SetupStep::new(flow_id, step)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn ssdp_answers_of_a_fritz_box() {
        let m = ssdp::parse(
            b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.178.1:49000/tr64desc.xml\r\nSERVER: FRITZ!Box 7590 UPnP/1.0 AVM FRITZ!Box 7590 154.07.57\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nST: urn:dslforum-org:device:InternetGatewayDevice:1\r\nUSN: uuid:739f2409-bccb-40e7-8e6c-3431C4000001::urn:dslforum-org:device:InternetGatewayDevice:1\r\n\r\n",
        )
        .unwrap();
        let f = found(&m).unwrap();
        assert_eq!(f.host, "192.168.178.1");
        assert_eq!(f.tr064_port, 49000);
        assert_eq!(f.title, "FRITZ!Box 7590 at 192.168.178.1");
        let other = ssdp::parse(
            b"HTTP/1.1 200 OK\r\nLOCATION: http://192.168.178.9:1400/x.xml\r\nSERVER: Linux UPnP/1.0 Sonos/70\r\nST: urn:dslforum-org:device:InternetGatewayDevice:1\r\nUSN: uuid:x\r\n\r\n",
        )
        .unwrap();
        assert!(found(&other).is_none());
    }
}
