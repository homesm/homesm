//! homesm-wled: the WLED module (id `wled`).
//!
//! Each light gets a task that keeps its WebSocket open: WLED pushes its
//! state on every change, and commands go out on the same connection and
//! are confirmed by the state that comes back. Effect lists and presets are
//! read over HTTP. Lights are found with an mDNS question or added by
//! address, and kept in `lights.json` under ids made from their MAC
//! addresses (`docs/modules/wled.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod checks;
mod http;
mod light;
mod mdns;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Choice, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::api::{Info, Profile};
use crate::light::{FromLight, Light, ToLight};
use crate::store::{Store, Stored};

/// Lights at most.
const MAX_LIGHTS: usize = 64;
/// Commands queued for one light's task, at most.
const LIGHT_QUEUE: usize = 16;
/// Notes from the lights' tasks to the module, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long an mDNS search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// A search for lights that went missing, at most this often.
const SEARCH_EVERY: Duration = Duration::from_secs(300);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("wled", "WLED", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a WLED light").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&["WLED"])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("wled");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let discovery = args
        .rest
        .iter()
        .position(|a| a == "--discovery-ms")
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(DISCOVERY);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, discovery);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// A light someone can pick: where it answered and what it said.
#[derive(Debug, Clone)]
struct Found {
    host: String,
    info: Info,
}

enum Event {
    Found {
        flow: Option<String>,
        lights: Vec<Found>,
    },
    Probed {
        flow: String,
        host: String,
        result: Result<Info, String>,
        reply: Reply<SetupStep>,
    },
}

#[derive(Debug, Clone)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Probing,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToLight>,
    task: JoinHandle<()>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    discovery: Duration,
    store: Store,
    broken: Option<String>,
    /// At most [`MAX_LIGHTS`].
    lights: HashMap<String, Handle>,
    light_tx: mpsc::Sender<FromLight>,
    light_rx: mpsc::Receiver<FromLight>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// Lights that went missing since the last search; at most the lights.
    lost: HashSet<String>,
    last_search: Option<Instant>,
}

/// Finds lights with mDNS and asks each what it is.
async fn search(wait: Duration) -> Vec<Found> {
    let hosts = match mdns::discover(wait).await {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("the mDNS search failed: {e}");
            Vec::new()
        }
    };
    let probes = hosts.into_iter().map(|host| async move {
        let info = http::get_json(&host, "/json/info", 32 * 1024).await.ok()?;
        Some(Found {
            info: Info::parse(&info)?,
            host,
        })
    });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect()
}

async fn probe(host: String) -> Result<Info, String> {
    let v = http::get_json(&host, "/json/info", 32 * 1024)
        .await
        .map_err(|e| format!("No light answered at {host}: {e}."))?;
    Info::parse(&v).ok_or_else(|| format!("{host} answered, but not as a WLED light."))
}

fn progress(text: &str) -> Step {
    Step::progress("Looking for WLED lights", Some(text.into()), 0.0)
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The light's address",
        Some(
            text.unwrap_or_else(|| {
                "Its IP address or host name, as the WLED app shows it under Info.".into()
            }),
        ),
        json!({
            "type": "object",
            "required": ["address"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": 253,
                    "description": "Such as 192.168.1.50 or wled-kitchen.local"
                }
            }
        }),
    )
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`, or a single
/// text field.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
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

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, discovery: Duration) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (light_tx, light_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            discovery,
            store,
            broken,
            lights: HashMap::new(),
            light_tx,
            light_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            lost: HashSet::new(),
            last_search: None,
        }
    }

    fn start(&mut self) {
        for s in self.store.lights.clone() {
            self.spawn(&s);
        }
        let health = match &self.broken {
            Some(why) => Health::new(HealthState::Degraded)
                .detail(format!("{why}; fix or remove the file, then restart the module")),
            None => Health::ok(),
        };
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} WLED lights", self.lights.len());
        self.notifier.health(health);
    }

    fn spawn(&mut self, s: &Stored) {
        let (tx, rx) = mpsc::channel(LIGHT_QUEUE);
        let light = Light::new(
            s.id.clone(),
            s.mac.clone(),
            s.host.clone(),
            s.profile.clone(),
            self.notifier.clone(),
            self.light_tx.clone(),
        );
        let task = tokio::spawn(light.run(rx));
        self.lights.insert(s.id.clone(), Handle { tx, task });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(e) = self.light_rx.recv() => self.on_light(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.lights.values() {
            let _ = h.tx.try_send(ToLight::Stop);
        }
        for (_, h) in self.lights.drain() {
            let _ = tokio::time::timeout(Duration::from_secs(1), h.task).await;
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => match self.lights.get(&params.device) {
                None => {
                    let _ = reply.send(Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        format!("no light {}", params.device),
                    )));
                }
                Some(h) => {
                    if let Err(e) = h.tx.try_send(ToLight::Command { params, reply })
                        && let ToLight::Command { reply, .. } = e.into_inner()
                    {
                        let _ = reply.send(Err(RpcError::new(code::BUSY, "the light is busy")));
                    }
                }
            },
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the WLED module has no long operations",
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

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let h = self
            .lights
            .remove(id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no light {id}")))?;
        // Stopped at once, so that nothing it says follows its removal.
        h.task.abort();
        self.store.lights.retain(|l| l.id != id);
        self.save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Ok(())
    }

    fn on_light(&mut self, e: FromLight) {
        match e {
            FromLight::Profile { id, host, profile } => {
                if let Some(s) = self.store.lights.iter_mut().find(|l| l.id == id)
                    && (s.profile != profile || s.host != host)
                {
                    s.profile = profile;
                    s.host = host;
                    self.save();
                }
            }
            FromLight::Lost { id } => {
                self.lost.insert(id);
                let due = self.last_search.is_none_or(|t| t.elapsed() >= SEARCH_EVERY);
                if due {
                    self.last_search = Some(Instant::now());
                    let tx = self.events_tx.clone();
                    let wait = self.discovery;
                    tokio::spawn(async move {
                        let lights = search(wait).await;
                        let _ = tx.send(Event::Found { flow: None, lights }).await;
                    });
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow: None, lights } => {
                let mut moved = false;
                for f in lights {
                    let id = api::device_id(&f.info.mac);
                    if !self.lost.contains(&id) {
                        continue;
                    }
                    if let Some(s) = self.store.lights.iter_mut().find(|l| l.id == id)
                        && s.host != f.host
                    {
                        s.host = f.host.clone();
                        moved = true;
                        if let Some(h) = self.lights.get(&id) {
                            let _ = h.tx.try_send(ToLight::Host(f.host.clone()));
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
                lights,
            } => {
                let Some(flow) = self.flows.get_mut(&flow_id) else {
                    return;
                };
                if !matches!(flow.state, FlowState::Searching) {
                    return;
                }
                let step = self.pick_step(&lights, None);
                if let Some(flow) = self.flows.get_mut(&flow_id) {
                    flow.state = FlowState::Pick(lights);
                    flow.at = Instant::now();
                }
                self.notifier.setup_updated(SetupStep::new(flow_id, step));
            }
            Event::Probed {
                flow,
                host,
                result,
                reply,
            } => {
                let step = match result {
                    Ok(info) => {
                        self.flows.remove(&flow);
                        self.add(&host, &info)
                    }
                    Err(e) => {
                        if let Some(f) = self.flows.get_mut(&flow) {
                            f.state = FlowState::Address;
                        }
                        address_step(Some(e))
                    }
                };
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
        }
    }

    /// Adds a light, or gives a light already here its new address.
    fn add(&mut self, host: &str, info: &Info) -> Step {
        let id = api::device_id(&info.mac);
        let name = if info.name.is_empty() {
            "The light".to_owned()
        } else {
            info.name.clone()
        };
        if let Some(s) = self.store.lights.iter_mut().find(|l| l.id == id) {
            s.host = host.to_owned();
            if let Some(h) = self.lights.get(&id) {
                let _ = h.tx.try_send(ToLight::Host(host.to_owned()));
            }
            self.save();
            return Step::done(
                format!("{name} is already here"),
                Some(format!("Its address is {host} now.")),
            );
        }
        if self.lights.len() >= MAX_LIGHTS {
            return Step::error(
                "No more lights",
                Some(format!("This module serves at most {MAX_LIGHTS} lights.")),
            );
        }
        let s = Stored {
            id: id.clone(),
            mac: info.mac.clone(),
            host: host.to_owned(),
            profile: Profile::from_info(info),
        };
        self.store.lights.push(s.clone());
        self.save();
        self.spawn(&s);
        tracing::info!("added {id} at {host}");
        Step::done(
            format!("Added {name}"),
            Some(format!("{} LEDs at {host}.", info.led_count)),
        )
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let id = api::device_id(&f.info.mac);
                let here = if self.lights.contains_key(&id) {
                    ", already added"
                } else {
                    ""
                };
                Choice::new(
                    id,
                    if f.info.name.is_empty() {
                        "WLED".into()
                    } else {
                        f.info.name.clone()
                    },
                )
                .text(format!("{}, {} LEDs{here}", f.host, f.info.led_count))
            })
            .collect();
        choices.push(Choice::new("address", "Enter an address").text("For a light that was not found"));
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No light answered on this network.".to_owned(),
                1 => "One light answered.".to_owned(),
                n => format!("{n} lights answered."),
            })
        });
        Step::choice("Which light?", text, choices)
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

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of lights cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let tx = self.events_tx.clone();
        let wait = self.discovery;
        let id = flow_id.clone();
        tokio::spawn(async move {
            let lights = search(wait).await;
            let _ = tx
                .send(Event::Found {
                    flow: Some(id),
                    lights,
                })
                .await;
        });
        Ok(SetupStep::new(
            flow_id,
            progress("Asking the network for a few seconds."),
        ))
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
        let step = match flow.state.clone() {
            FlowState::Searching => progress("Still looking."),
            FlowState::Probing => progress("Asking the light."),
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) => match found.iter().find(|f| api::device_id(&f.info.mac) == c) {
                    Some(f) => {
                        self.flows.remove(&flow_id);
                        self.add(&f.host, &f.info)
                    }
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => {
                let address = p
                    .input
                    .get("address")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|a| !a.is_empty() && a.len() <= 253 && !a.contains(char::is_whitespace))
                    .map(str::to_owned);
                match address {
                    None => address_step(Some("An address such as 192.168.1.50 is needed.".into())),
                    Some(host) => {
                        self.set_state(&flow_id, FlowState::Probing);
                        let tx = self.events_tx.clone();
                        tokio::spawn(async move {
                            let result = probe(host.clone()).await;
                            let _ = tx
                                .send(Event::Probed {
                                    flow: flow_id,
                                    host,
                                    result,
                                    reply,
                                })
                                .await;
                        });
                        return;
                    }
                }
            }
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A search for a device that cannot be reached runs every few minutes
    /// as long as it is away: it writes only the address of one that moved.
    #[tokio::test]
    async fn a_search_writes_the_store_only_for_a_device_that_moved() {
        let dir = std::env::temp_dir().join(format!("homesm-wled-moved-{}", homesm_base::ids::random(8)));
        let (notifier, _requests, _runner) = homesm_modkit::start(info());
        let mut m = Module::new(dir.clone(), notifier, Duration::from_secs(1));
        let id = "wled_aabbccddeeff".to_owned();
        m.store.lights.push(Stored {
            id: id.clone(),
            mac: "aabbccddeeff".into(),
            host: "192.0.2.1".into(),
            profile: Default::default(),
        });
        let found = |host: &str| Event::Found {
            flow: None,
            lights: vec![Found {
                host: host.into(),
                info: Info {
                    mac: "aabbccddeeff".into(),
                    name: "WLED".into(),
                    ver: String::new(),
                    arch: String::new(),
                    brand: String::new(),
                    ip: None,
                    led_count: 1,
                    rgb: true,
                    cct: false,
                    rssi: None,
                    signal: None,
                },
            }],
        };
        m.lost.insert(id.clone());
        m.event(found("192.0.2.1"));
        assert!(!dir.join(store::FILE).exists(), "nothing changed");
        m.lost.insert(id);
        m.event(found("192.0.2.2"));
        assert_eq!(store::load(&dir).unwrap().lights[0].host, "192.0.2.2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "wled");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn choices_are_read() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(
            picked(&m(json!({"choice": "address"}))).as_deref(),
            Some("address")
        );
        assert_eq!(picked(&m(json!({"x": "wled_1"}))).as_deref(), Some("wled_1"));
        assert_eq!(picked(&m(json!({}))), None);
    }
}
