//! homesm-roborock: the Roborock module (id `roborock`): Roborock robot
//! vacuums (`docs/modules/roborock.md`).
//!
//! The person signs in with the e-mail address of their Roborock app account
//! and the code Roborock mails to it (`cloud.rs`). Roborock's cloud lists the
//! home's robots, their local keys and the rooms; its broker carries each
//! robot's pushes and the requests to a robot not reached at home
//! (`mqtt.rs`). A robot that answers on the home network is asked there
//! (`local.rs`), in the robots' own messages (`frame.rs`, `rpc.rs`). What a
//! robot is in HomeSM is worked out in `model.rs`; what is kept, in
//! `store.rs`.

#[cfg(test)]
mod broken_tests;
mod cloud;
mod frame;
mod local;
mod model;
mod mqtt;
mod rpc;
mod store;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Choice, CommandParams, Health, HealthState, ModuleInfo, Network, NetworkState, OpState,
    Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Map, Value as Json, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::cloud::{CloudError, Home};
use crate::frame::{Message, protocol};
use crate::rpc::Inbound;
use crate::store::{Account, Robot, Room, Secrets, Store};

/// Robots at most.
pub const MAX_ROBOTS: usize = 16;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Codes e-mailed at most in ten minutes, as Roborock limits them.
const CODES: usize = 3;
const CODES_WINDOW: Duration = Duration::from_secs(600);
/// Jobs waiting for the worker; notes waiting for the module.
const JOBS: usize = 16;
const EVENTS: usize = 256;
/// Requests to robots waiting for their answer, at most; how long one is
/// waited for.
const MAX_RPCS: usize = 64;
const RPC_WAIT: Duration = Duration::from_secs(10);
/// The longest a command waits for the robot to report its new state.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// After a command is acknowledged, the robot's status is read this much later.
const REREAD: Duration = Duration::from_secs(2);
/// The home's robots and rooms are asked for again after this long.
const HOME_TTL: Duration = Duration::from_secs(24 * 3600);
/// A robot's rooms are asked again after this long.
const ROOMS_TTL_MS: i64 = 24 * 3600 * 1000;
/// Waits before a robot at home is connected again.
const LOCAL_RETRY: [u64; 4] = [5, 30, 120, 300];
/// Waits before the broker is connected again: 1 s doubling to 60 s.
const MQTT_RETRY_MAX: Duration = Duration::from_secs(60);
/// Waits before the home is asked for again after a failure.
const RETRY: [u64; 4] = [60, 300, 900, 3600];
/// The category of the products this module speaks for.
const VACUUM: &str = "robot.vacuum.cleaner";

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("roborock", "Roborock", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with the Roborock app's account").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of Roborock"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["Roborock"])
}

/// Where the module reaches Roborock and the robots: the defaults, or what
/// the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    pub bases: Vec<String>,
    pub device_port: u16,
}

impl Options {
    pub fn from_args(rest: &[String]) -> Options {
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        Options {
            bases: arg("--api-url")
                .map(|u| vec![u])
                .unwrap_or_else(|| cloud::BASE_URLS.iter().map(|s| (*s).to_owned()).collect()),
            device_port: arg("--device-port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(local::PORT),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("roborock");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::from_args(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, opts);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

// ---------------------------------------------------------------- the worker

enum Job {
    SendCode {
        flow: String,
        email: String,
        client_id: String,
    },
    Login {
        flow: String,
        email: String,
        base: String,
        code: String,
        client_id: String,
    },
    Home {
        flow: Option<String>,
        account: Box<Account>,
    },
}

enum Ev {
    CodeSent {
        flow: String,
        result: Result<String, CloudError>,
    },
    LoggedIn {
        flow: String,
        result: Result<Box<Account>, CloudError>,
    },
    Home {
        flow: Option<String>,
        result: Result<Box<Home>, CloudError>,
    },
}

async fn worker(opts: Options, mut jobs: mpsc::Receiver<Job>, ev: mpsc::Sender<Ev>) {
    while let Some(job) = jobs.recv().await {
        let client = Client::new(Vec::new());
        let out = match job {
            Job::SendCode {
                flow,
                email,
                client_id,
            } => {
                let result = async {
                    let base = cloud::find_region(&client, &opts.bases, &email).await?;
                    cloud::send_code(&client, &base, &cloud::client_header(&email, &client_id), &email)
                        .await?;
                    Ok(base)
                }
                .await;
                Ev::CodeSent { flow, result }
            }
            Job::Login {
                flow,
                email,
                base,
                code,
                client_id,
            } => {
                let result = async {
                    let header = cloud::client_header(&email, &client_id);
                    let mut a = cloud::login(&client, &base, &header, &email, &code, &client_id).await?;
                    a.home_id = cloud::home_id(&client, &a).await?;
                    Ok(Box::new(a))
                }
                .await;
                Ev::LoggedIn { flow, result }
            }
            Job::Home { flow, account } => Ev::Home {
                flow,
                result: cloud::home(&client, &account).await.map(Box::new),
            },
        };
        if ev.send(out).await.is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------- the module

enum Local {
    /// No address known yet.
    Unknown,
    Connecting {
        tx: mpsc::Sender<local::Req>,
        task: JoinHandle<()>,
    },
    Up {
        tx: mpsc::Sender<local::Req>,
        task: JoinHandle<()>,
    },
    Down {
        retry: Instant,
    },
}

struct Bot {
    robot: Robot,
    name: Option<String>,
    online: bool,
    status: Map<String, Json>,
    consumable: Map<String, Json>,
    sent: HashMap<(&'static str, &'static str, &'static str), Data>,
    announced: Option<Vec<homesm_protocol::Part>>,
    local: Local,
    /// Read its status at this moment.
    reread: Option<Instant>,
    /// Asked about since the module started.
    read: bool,
    /// Connections at home that failed since it was last reached there.
    fails: usize,
}

impl Bot {
    fn local_up(&self) -> bool {
        matches!(self.local, Local::Up { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Status,
    Consumable,
    Network,
    Rooms,
    Command,
}

struct Rpc {
    duid: String,
    purpose: Purpose,
    op: Option<String>,
    until: Instant,
    at_home: bool,
}

enum Expect {
    /// Acknowledged is enough: the command changes no state.
    Done,
    State(&'static [&'static str]),
    Value(&'static str, Data),
}

struct Pending {
    duid: String,
    expect: Expect,
    until: Instant,
    accepted: bool,
    at_home: bool,
}

enum FlowState {
    Email,
    Sending { email: String },
    Code { email: String, base: String },
    Checking { email: String, base: String },
    Reading,
    Confirm,
    Ended,
}

struct Flow {
    state: FlowState,
    at: Instant,
}

struct Mqtt {
    task: JoinHandle<()>,
    out: mpsc::Sender<(String, Vec<u8>)>,
    connected: bool,
    since: Instant,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    secrets: Secrets,
    store: Store,
    broken: Option<String>,
    bots: BTreeMap<String, Bot>,
    /// Room names by the home's room ids.
    room_names: HashMap<String, String>,
    /// Robots of the account this module does not speak for.
    others: usize,
    jobs: mpsc::Sender<Job>,
    ev_rx: mpsc::Receiver<Ev>,
    local_tx: mpsc::Sender<local::Note>,
    local_rx: mpsc::Receiver<local::Note>,
    mqtt_tx: mpsc::Sender<Result<mqtt::Up, mqtt::End>>,
    mqtt_rx: mpsc::Receiver<Result<mqtt::Up, mqtt::End>>,
    mqtt: Option<Mqtt>,
    mqtt_retry: Option<Instant>,
    mqtt_backoff: Duration,
    mqtt_state: (NetworkState, Option<String>),
    cloud_state: (NetworkState, Option<String>),
    refused: Option<String>,
    flows: HashMap<String, Flow>,
    codes: VecDeque<Instant>,
    rpcs: HashMap<u32, Rpc>,
    next_id: u32,
    pending: HashMap<String, Pending>,
    home_at: Option<Instant>,
    home_fails: usize,
    last_health: Option<Health>,
}

fn waiting(title: &str, text: &str) -> Step {
    Step::progress(title, Some(text.into()), 50.0)
}

fn email_step(note: Option<&str>) -> Step {
    let mut text = "The e-mail address of your Roborock app account. Roborock e-mails a code to it; HomeSM never asks for \
                    the account's password."
        .to_owned();
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    Step::form(
        "Sign in with the Roborock app's account",
        Some(text),
        json!({
            "type": "object",
            "required": ["email"],
            "properties": {
                "email": {"type": "string", "title": "E-mail address", "minLength": 3, "maxLength": 254}
            }
        }),
    )
}

fn code_step(email: &str, note: Option<&str>) -> Step {
    let mut text = format!(
        "Roborock sent a code to {email}. Enter it here. If no mail came, look in the spam folder, or go back and ask \
         for a new one."
    );
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    Step::form(
        "Enter the code from Roborock",
        Some(text),
        json!({
            "type": "object",
            "required": ["code"],
            "properties": {
                "code": {"type": "string", "title": "Code", "minLength": 4, "maxLength": 8, "pattern": "^[0-9]+$"}
            }
        }),
    )
}

/// The robot's topic on the broker, out (`o`) or in (`i`).
fn topic(a: &Account, dir: char, duid: &str) -> String {
    let (user, _) = cloud::mqtt_login(&a.rriot);
    format!("rr/m/{dir}/{}/{user}/{duid}", a.rriot.u)
}

fn random() -> u32 {
    let mut b = [0u8; 4];
    let _ = homesm_base::ids::fill(&mut b);
    u32::from_be_bytes(b)
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let mut broken = None;
        let store = store::load(&dir).unwrap_or_else(|e| {
            broken = Some(e);
            Store::default()
        });
        let secrets = store::load_secrets(&dir).unwrap_or_else(|e| {
            broken = Some(e);
            Secrets::default()
        });
        let (jobs, jobs_rx) = mpsc::channel(JOBS);
        let (ev_tx, ev_rx) = mpsc::channel(EVENTS);
        tokio::spawn(worker(opts.clone(), jobs_rx, ev_tx));
        let (local_tx, local_rx) = mpsc::channel(EVENTS);
        let (mqtt_tx, mqtt_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            opts,
            secrets,
            store,
            broken,
            bots: BTreeMap::new(),
            room_names: HashMap::new(),
            others: 0,
            jobs,
            ev_rx,
            local_tx,
            local_rx,
            mqtt_tx,
            mqtt_rx,
            mqtt: None,
            mqtt_retry: None,
            mqtt_backoff: Duration::from_secs(1),
            mqtt_state: (NetworkState::Stopped, Some("Not signed in".into())),
            cloud_state: (NetworkState::Stopped, Some("Not signed in".into())),
            refused: None,
            flows: HashMap::new(),
            codes: VecDeque::new(),
            rpcs: HashMap::new(),
            next_id: 10000 + random() % 20000,
            pending: HashMap::new(),
            home_at: None,
            home_fails: 0,
            last_health: None,
        }
    }

    fn account(&self) -> Option<&Account> {
        self.secrets.account.as_ref()
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for r in self.store.robots.clone() {
            let duid = r.duid.clone();
            self.bots.insert(duid.clone(), new_bot(r));
            self.announce(&duid, Availability::Unknown);
        }
        if let Some(a) = self.account().cloned() {
            let _ = self.jobs.try_send(Job::Home {
                flow: None,
                account: Box::new(a),
            });
            self.cloud_state = (NetworkState::Starting, None);
            self.start_mqtt();
        }
        tracing::info!("{} robots", self.bots.len());
        self.health();
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn save_secrets(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save_secrets(&self.dir, &self.secrets) {
            tracing::warn!("writing {} failed: {e}", store::SECRETS);
        }
    }

    fn keep_robots(&mut self) {
        self.store.robots = self.bots.values().map(|b| b.robot.clone()).collect();
        self.save();
    }

    fn key(&self, duid: &str) -> Option<String> {
        self.secrets.keys.get(duid).map(|k| k.expose().to_owned())
    }

    // ------------------------------------------------------------ devices

    fn announce(&mut self, duid: &str, av: Availability) {
        let Some(b) = self.bots.get_mut(duid) else { return };
        let d = model::device(&b.robot, av, b.name.take());
        if b.announced.as_ref() != Some(&d.parts) || d.suggested_name.is_some() {
            b.announced = Some(d.parts.clone());
            self.notifier.device(d);
        } else {
            self.notifier.availability(duid, av);
        }
    }

    fn publish(&mut self, duid: &str) {
        let Some(b) = self.bots.get_mut(duid) else { return };
        for (part, cap, value, data) in model::values(&b.robot, &b.status, &b.consumable) {
            let key = (part, cap, value);
            if b.sent.get(&key) != Some(&data) {
                self.notifier.value(duid, part, cap, value, data.clone());
                b.sent.insert(key, data);
            }
        }
        self.settle(duid);
    }

    fn settle(&mut self, duid: &str) {
        let Some(b) = self.bots.get(duid) else { return };
        let values = model::values(&b.robot, &b.status, &b.consumable);
        let state = values.iter().find(|v| v.2 == "state").and_then(|v| match &v.3 {
            Data::Text(s) => Some(s.clone()),
            _ => None,
        });
        let met: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| p.duid == duid && p.accepted)
            .filter(|(_, p)| match &p.expect {
                Expect::Done => true,
                Expect::State(s) => state.as_deref().is_some_and(|st| s.contains(&st)),
                Expect::Value(v, want) => values.iter().any(|x| x.0 == "main" && x.2 == *v && x.3 == *want),
            })
            .map(|(op, _)| op.clone())
            .collect();
        for op in met {
            let Some(p) = self.pending.remove(&op) else {
                continue;
            };
            let how = if p.at_home {
                "at home"
            } else {
                "through Roborock's cloud"
            };
            let evidence = match p.expect {
                Expect::Done => format!("the robot acknowledged it {how}"),
                _ => format!("the robot reported the new state {how}"),
            };
            self.notifier
                .operation(Operation::new(&op, OpState::Confirmed).evidence(evidence));
        }
    }

    /// Asks a robot something: at home when it is connected there, else
    /// through the broker.
    fn rpc(
        &mut self,
        duid: &str,
        method: &str,
        params: Json,
        purpose: Purpose,
        op: Option<String>,
    ) -> Result<bool, String> {
        if self.rpcs.len() >= MAX_RPCS {
            return Err("too many requests are waiting for the robots".into());
        }
        let key = self.key(duid).ok_or("the robot's local key is not known")?;
        let account = self.account().cloned().ok_or("not signed in to Roborock")?;
        let id = self.next_id;
        self.next_id = if self.next_id >= 32767 {
            10000
        } else {
            self.next_id + 1
        };
        let b = self.bots.get(duid).ok_or("no such robot")?;
        let at_home = match &b.local {
            Local::Up { tx, .. } => {
                tx.try_send(local::Req {
                    id,
                    method: method.to_owned(),
                    params,
                })
                .map_err(|_| "the robot is busy at home".to_owned())?;
                true
            }
            _ => {
                let Some(m) = self.mqtt.as_ref().filter(|m| m.connected) else {
                    return Err(
                        "the robot can be reached neither at home nor through Roborock's cloud now".into(),
                    );
                };
                let ts = (homesm_base::time::now_ms() / 1000) as u32;
                let msg = Message {
                    seq: id,
                    random: random(),
                    timestamp: ts,
                    protocol: protocol::RPC_REQUEST,
                    payload: Some(rpc::request(id, method, &params, ts)),
                };
                m.out
                    .try_send((topic(&account, 'i', duid), frame::encode(&msg, &key)))
                    .map_err(|_| "Roborock's broker is busy".to_owned())?;
                false
            }
        };
        self.rpcs.insert(
            id,
            Rpc {
                duid: duid.to_owned(),
                purpose,
                op,
                until: Instant::now() + RPC_WAIT,
                at_home,
            },
        );
        Ok(at_home)
    }

    /// Reads a robot's status, consumables, and its rooms when not known
    /// for a day.
    fn read_robot(&mut self, duid: &str) {
        let stale = self
            .bots
            .get(duid)
            .is_some_and(|b| homesm_base::time::now_ms() - b.robot.rooms_at > ROOMS_TTL_MS);
        let _ = self.rpc(duid, "get_status", json!([]), Purpose::Status, None);
        let _ = self.rpc(duid, "get_consumable", json!([]), Purpose::Consumable, None);
        if stale {
            let _ = self.rpc(duid, "get_room_mapping", json!([]), Purpose::Rooms, None);
        }
        if let Some(b) = self.bots.get_mut(duid) {
            b.read = true;
        }
    }

    fn connect_local(&mut self, duid: &str) {
        let key = self.key(duid);
        let port = self.opts.device_port;
        let Some(b) = self.bots.get_mut(duid) else { return };
        let (Some(ip), Some(key)) = (b.robot.ip.clone(), key) else {
            return;
        };
        if matches!(b.local, Local::Connecting { .. } | Local::Up { .. }) {
            return;
        }
        let (tx, rx) = mpsc::channel(16);
        let task = tokio::spawn(local::run(
            duid.to_owned(),
            ip,
            port,
            key,
            rx,
            self.local_tx.clone(),
        ));
        b.local = Local::Connecting { tx, task };
    }

    // ------------------------------------------------------------ the broker

    fn start_mqtt(&mut self) {
        if self.mqtt.is_some() || self.refused.is_some() {
            return;
        }
        let Some(a) = self.account().cloned() else { return };
        let (username, password) = cloud::mqtt_login(&a.rriot);
        let login = mqtt::Login {
            url: a.rriot.mqtt.clone(),
            client_id: format!("homesm-{}", homesm_base::ids::random(12)),
            username,
            password,
        };
        let topics: Vec<String> = self.bots.keys().map(|d| topic(&a, 'o', d)).collect();
        let (out, out_rx) = mpsc::channel(32);
        let up = self.mqtt_tx.clone();
        let task = tokio::spawn(async move {
            let (utx, mut urx) = mpsc::channel(64);
            let fwd = up.clone();
            let pump = tokio::spawn(async move {
                while let Some(m) = urx.recv().await {
                    if fwd.send(Ok(m)).await.is_err() {
                        return;
                    }
                }
            });
            let end = mqtt::session(&login, topics, out_rx, utx).await;
            let _ = pump.await;
            let _ = up.send(Err(end)).await;
        });
        self.mqtt_retry = None;
        self.mqtt_state = (NetworkState::Starting, None);
        self.mqtt = Some(Mqtt {
            task,
            out,
            connected: false,
            since: Instant::now(),
        });
    }

    fn restart_mqtt(&mut self) {
        if let Some(m) = self.mqtt.take() {
            m.task.abort();
        }
        self.start_mqtt();
    }

    fn on_mqtt(&mut self, m: Result<mqtt::Up, mqtt::End>) {
        match m {
            Ok(mqtt::Up::Connected) => {
                if let Some(m) = self.mqtt.as_mut() {
                    m.connected = true;
                }
                self.mqtt_state = (NetworkState::Running, None);
                let duids: Vec<String> = self.bots.keys().cloned().collect();
                for d in duids {
                    let Some(b) = self.bots.get(&d) else { continue };
                    if !b.online || b.local_up() {
                        continue;
                    }
                    if b.robot.ip.is_some() && matches!(b.local, Local::Unknown) {
                        self.connect_local(&d);
                    } else {
                        // Where it is at home, then what it does.
                        let _ = self.rpc(&d, "get_network_info", json!([]), Purpose::Network, None);
                        self.read_robot(&d);
                    }
                }
            }
            Ok(mqtt::Up::Message { topic, payload }) => {
                let duid = topic.rsplit('/').next().unwrap_or_default().to_owned();
                let Some(key) = self.key(&duid) else { return };
                match frame::decode(&payload, &key) {
                    Ok(msg) => {
                        if let Some(i) = msg.payload.as_deref().and_then(rpc::read) {
                            self.inbound(&duid, i);
                        }
                    }
                    Err(e) => tracing::info!("a message from {duid} that cannot be read: {e}"),
                }
            }
            Err(end) => {
                let lasted = self.mqtt.take().map(|m| m.since.elapsed()).unwrap_or_default();
                if lasted >= Duration::from_secs(300) {
                    self.mqtt_backoff = Duration::from_secs(1);
                }
                let why = match end {
                    mqtt::End::Refused(w) | mqtt::End::Broken(w) => w,
                };
                if self.account().is_none() {
                    return;
                }
                let wait = self.mqtt_backoff;
                self.mqtt_backoff = (self.mqtt_backoff * 2).min(MQTT_RETRY_MAX);
                self.mqtt_retry = Some(Instant::now() + wait);
                self.mqtt_state = (
                    NetworkState::Failed,
                    Some(format!("{why}; connected again in {} s", wait.as_secs())),
                );
            }
        }
    }

    // ------------------------------------------------------------ robots' messages

    fn inbound(&mut self, duid: &str, i: Inbound) {
        match i {
            Inbound::Answer { id, result } => {
                let Some(r) = self.rpcs.remove(&id) else { return };
                if r.duid != duid {
                    return;
                }
                self.answer(r, result);
            }
            Inbound::Push(items) => {
                let Some(b) = self.bots.get_mut(duid) else { return };
                let before = b.status.get("state").cloned();
                for (code, v) in items {
                    let Some(k) = model::dps_key(code) else { continue };
                    if k.ends_with("_work_time") {
                        b.consumable.insert(k.to_owned(), v);
                    } else {
                        b.status.insert(k.to_owned(), v);
                    }
                }
                let after = b.status.get("state").cloned();
                if before != after {
                    // Its other values change with its state: read them once.
                    let docked = after.as_ref().and_then(Json::as_i64).map(model::state) == Some("docked");
                    let _ = self.rpc(duid, "get_status", json!([]), Purpose::Status, None);
                    if docked {
                        let _ = self.rpc(duid, "get_consumable", json!([]), Purpose::Consumable, None);
                    }
                }
                self.publish(duid);
            }
        }
    }

    fn answer(&mut self, r: Rpc, result: Result<Json, String>) {
        let duid = r.duid.clone();
        let first = |v: &Json| -> Option<Map<String, Json>> {
            match v {
                Json::Array(a) => a.first().and_then(Json::as_object).cloned(),
                Json::Object(o) => Some(o.clone()),
                _ => None,
            }
        };
        match (r.purpose, result) {
            (Purpose::Status, Ok(v)) => {
                let Some(st) = first(&v) else { return };
                let (fan, water, mop) = model::levels(&st);
                let Some(b) = self.bots.get_mut(&duid) else { return };
                b.status = st;
                let changed = (b.robot.fan.clone(), b.robot.water.clone(), b.robot.mop.clone())
                    != (fan.clone(), water.clone(), mop.clone());
                if changed {
                    b.robot.fan = fan;
                    b.robot.water = water;
                    b.robot.mop = mop;
                    self.announce(&duid, Availability::Online);
                    self.keep_robots();
                }
                self.publish(&duid);
            }
            (Purpose::Consumable, Ok(v)) => {
                let Some(c) = first(&v) else { return };
                if let Some(b) = self.bots.get_mut(&duid) {
                    b.consumable = c;
                }
                self.publish(&duid);
            }
            (Purpose::Network, Ok(v)) => {
                let ip = first(&v).and_then(|o| o.get("ip").and_then(Json::as_str).map(str::to_owned));
                let Some(ip) = ip.filter(|i| i.parse::<std::net::IpAddr>().is_ok()) else {
                    return;
                };
                if let Some(b) = self.bots.get_mut(&duid)
                    && b.robot.ip.as_deref() != Some(&ip)
                {
                    b.robot.ip = Some(ip);
                    b.local = Local::Unknown;
                    self.keep_robots();
                }
                self.connect_local(&duid);
            }
            (Purpose::Rooms, Ok(Json::Array(list))) => {
                let mut rooms = Vec::new();
                for e in list {
                    let Some(e) = e.as_array() else { continue };
                    let seg = e.first().and_then(Json::as_u64);
                    let iot = e.get(1).map(|v| match v {
                        Json::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                    if let (Some(seg), Some(iot)) = (seg, iot)
                        && let Some(name) = self.room_names.get(&iot)
                    {
                        rooms.push(Room {
                            segment: seg as u32,
                            name: name.clone(),
                        });
                    }
                }
                if let Some(b) = self.bots.get_mut(&duid) {
                    b.robot.rooms_at = homesm_base::time::now_ms();
                    if b.robot.rooms != rooms {
                        b.robot.rooms = rooms;
                        self.announce(&duid, Availability::Online);
                    }
                }
                self.keep_robots();
            }
            (Purpose::Command, res) => {
                let Some(op) = r.op else { return };
                let ok = match &res {
                    Ok(v) if rpc::is_ok(v) => Ok(()),
                    Ok(v) => Err(format!("the robot answered {v}")),
                    Err(e) => Err(format!("the robot refused it: {e}")),
                };
                match ok {
                    Ok(()) => {
                        if let Some(p) = self.pending.get_mut(&op) {
                            p.accepted = true;
                            p.at_home = r.at_home;
                        }
                        if let Some(b) = self.bots.get_mut(&duid) {
                            b.reread = Some(Instant::now() + REREAD);
                        }
                        self.settle(&duid);
                    }
                    Err(e) => {
                        if self.pending.remove(&op).is_some() {
                            self.notifier
                                .operation(Operation::new(&op, OpState::Failed).error(e));
                        }
                    }
                }
            }
            (_, Err(e)) => tracing::info!("{duid} refused a request: {e}"),
            _ => {}
        }
    }

    fn local_note(&mut self, n: local::Note) {
        match n {
            local::Note::Up(duid) => {
                if let Some(b) = self.bots.get_mut(&duid)
                    && let Local::Connecting { tx, task } = std::mem::replace(&mut b.local, Local::Unknown)
                {
                    b.local = Local::Up { tx, task };
                    b.fails = 0;
                }
                tracing::info!("{duid} is reached at home");
                self.read_robot(&duid);
            }
            local::Note::Down(duid, why) => {
                let Some(b) = self.bots.get_mut(&duid) else { return };
                let wait = LOCAL_RETRY[b.fails.min(LOCAL_RETRY.len() - 1)];
                b.fails += 1;
                b.local = Local::Down {
                    retry: Instant::now() + Duration::from_secs(wait),
                };
                tracing::info!("{duid} at home: {why}; tried again in {wait} s");
                if !b.read {
                    self.read_robot(&duid);
                }
            }
            local::Note::Inbound(duid, i) => self.inbound(&duid, i),
        }
        self.health();
    }

    // ------------------------------------------------------------ cloud events

    fn event(&mut self, e: Ev) {
        match e {
            Ev::CodeSent { flow, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let email = match &f.state {
                    FlowState::Sending { email } => email.clone(),
                    _ => return,
                };
                let step = match result {
                    Ok(base) => {
                        f.state = FlowState::Code {
                            email: email.clone(),
                            base,
                        };
                        code_step(&email, None)
                    }
                    Err(e) => {
                        f.state = FlowState::Email;
                        email_step(Some(&match e {
                            CloudError::Said(2008, _) | CloudError::Said(0, _) => {
                                "Roborock knows no account with that address.".to_owned()
                            }
                            CloudError::Said(9002, _) => {
                                "Roborock has sent too many codes to this address; wait a while.".to_owned()
                            }
                            other => format!("No code was sent: {other}."),
                        }))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Ev::LoggedIn { flow, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let (email, base) = match &f.state {
                    FlowState::Checking { email, base } => (email.clone(), base.clone()),
                    _ => return,
                };
                match result {
                    Ok(a) => {
                        f.state = FlowState::Reading;
                        self.secrets.account = Some(*a.clone());
                        self.save_secrets();
                        self.refused = None;
                        let _ = self.jobs.try_send(Job::Home {
                            flow: Some(flow),
                            account: a,
                        });
                        self.cloud_state = (NetworkState::Starting, None);
                    }
                    Err(e) => {
                        let step = match e {
                            CloudError::Said(2018, _) => {
                                f.state = FlowState::Code {
                                    email: email.clone(),
                                    base,
                                };
                                code_step(&email, Some("That code is not right."))
                            }
                            CloudError::Said(3009 | 3006, _) => {
                                f.state = FlowState::Ended;
                                Step::error(
                                    "Accept Roborock's user agreement first",
                                    Some("Open the Roborock app, accept its user agreement, then sign in here again. A Mi Home account is not a Roborock account.".into()),
                                )
                            }
                            other => {
                                f.state = FlowState::Ended;
                                Step::error("Signing in did not work", Some(other.to_string()))
                            }
                        };
                        self.notifier.setup_updated(SetupStep::new(flow, step));
                    }
                }
            }
            Ev::Home { flow, result } => match result {
                Ok(h) => {
                    self.home_fails = 0;
                    self.home_at = Some(Instant::now() + HOME_TTL);
                    self.cloud_state = (NetworkState::Running, None);
                    let n = self.home(*h);
                    if let Some(flow) = flow
                        && let Some(f) = self.flows.get_mut(&flow)
                    {
                        f.state = FlowState::Ended;
                        let text = match n {
                            0 => "No robot vacuum was found in the account. Add it in the Roborock app; sign in here again then.".to_owned(),
                            1 => "One robot vacuum was found.".to_owned(),
                            n => format!("{n} robot vacuums were found."),
                        };
                        self.notifier.setup_updated(SetupStep::new(
                            flow,
                            Step::done("Signed in to Roborock", Some(text)),
                        ));
                    }
                }
                Err(e) => {
                    let wait = RETRY[self.home_fails.min(RETRY.len() - 1)];
                    self.home_fails += 1;
                    self.home_at = Some(Instant::now() + Duration::from_secs(wait));
                    match &e {
                        CloudError::SignedOut(why) => self.signed_out(why.clone()),
                        other => {
                            self.cloud_state = (
                                NetworkState::Failed,
                                Some(format!("{other}; tried again in {} minutes", (wait / 60).max(1))),
                            )
                        }
                    }
                    if let Some(flow) = flow
                        && let Some(f) = self.flows.get_mut(&flow)
                    {
                        f.state = FlowState::Ended;
                        self.notifier.setup_updated(SetupStep::new(
                            flow,
                            Step::error("Signed in, but the robots could not be read", Some(e.to_string())),
                        ));
                    }
                }
            },
        }
        self.health();
    }

    /// The home's robots as Roborock lists them; how many this module
    /// speaks for.
    fn home(&mut self, h: Home) -> usize {
        self.room_names = h.rooms.into_iter().collect();
        let mut listed = Vec::new();
        self.others = 0;
        for l in h.robots {
            if !(l.category.is_empty() || l.category == VACUUM) || !(l.pv.is_empty() || l.pv == "1.0") {
                self.others += 1;
                continue;
            }
            if listed.len() >= MAX_ROBOTS {
                break;
            }
            listed.push(l.duid.clone());
            self.secrets.keys.insert(l.duid.clone(), l.local_key.clone());
            let new = !self.bots.contains_key(&l.duid);
            let b = self.bots.entry(l.duid.clone()).or_insert_with(|| {
                new_bot(Robot {
                    duid: l.duid.clone(),
                    product: String::new(),
                    model: String::new(),
                    firmware: String::new(),
                    pv: String::new(),
                    rooms: Vec::new(),
                    ip: None,
                    fan: Vec::new(),
                    water: Vec::new(),
                    mop: Vec::new(),
                    rooms_at: 0,
                })
            });
            if new && !l.name.is_empty() {
                b.name = Some(l.name.clone());
            }
            b.robot.product = l.product;
            b.robot.model = l.model;
            b.robot.firmware = l.firmware;
            b.robot.pv = l.pv;
            b.online = l.online;
            let av = if l.online {
                Availability::Online
            } else {
                Availability::Offline
            };
            self.announce(&l.duid, av);
        }
        let gone: Vec<String> = self
            .bots
            .keys()
            .filter(|d| !listed.contains(d))
            .cloned()
            .collect();
        for d in gone {
            self.remove_bot(&d);
        }
        self.secrets.keys.retain(|d, _| listed.contains(d));
        self.save_secrets();
        self.keep_robots();
        // The broker's topics follow the robots.
        self.restart_mqtt();
        listed.len()
    }

    fn remove_bot(&mut self, duid: &str) {
        if let Some(b) = self.bots.remove(duid) {
            if let Local::Connecting { task, .. } | Local::Up { task, .. } = b.local {
                task.abort();
            }
            if b.announced.is_some() {
                self.notifier.removed(duid);
            }
        }
    }

    fn signed_out(&mut self, why: String) {
        tracing::warn!("Roborock refused the sign-in: {why}");
        self.refused = Some(why);
        if let Some(m) = self.mqtt.take() {
            m.task.abort();
        }
        self.mqtt_retry = None;
        self.mqtt_state = (NetworkState::Stopped, Some("Signed out".into()));
        self.cloud_state = (NetworkState::Failed, Some("Roborock refused the sign-in".into()));
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let Some(b) = self.bots.get(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no robot {}", p.device),
            ));
        };
        if self.account().is_none() || self.refused.is_some() {
            return Err(RpcError::new(code::NOT_READY, "not signed in to Roborock"));
        }
        if self.pending.len() >= homesm_protocol::MAX_COMMANDS {
            return Err(RpcError::new(
                code::BUSY,
                "too many commands are waiting for their outcome",
            ));
        }
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the robot does not take {}", p.command),
            )
        };
        if p.part != "main" {
            return Err(unsupported());
        }
        let r = &b.robot;
        let text = |k: &str| match p.args.get(k) {
            Some(Data::Text(t)) => Ok(t.clone()),
            _ => Err(RpcError::new(code::INVALID_ARGUMENTS, format!("{k} is a text"))),
        };
        let level = |offered: &[u32], arg: &str| -> Result<u32, RpcError> {
            if offered.is_empty() {
                return Err(unsupported());
            }
            let name = text(arg)?;
            model::level_code(offered, &name).ok_or_else(|| {
                RpcError::new(code::INVALID_ARGUMENTS, format!("the robot has no {arg} {name}"))
            })
        };
        let (method, params, expect): (&str, Json, Expect) = match (p.capability.as_str(), p.command.as_str())
        {
            ("vacuum", "start") => ("app_start", json!([]), Expect::State(&["cleaning"])),
            ("vacuum", "pause") => ("app_pause", json!([]), Expect::State(&["paused", "idle"])),
            ("vacuum", "return_to_dock") => {
                ("app_charge", json!([]), Expect::State(&["returning", "docked"]))
            }
            ("vacuum", "clean_rooms") => {
                if r.rooms.is_empty() {
                    return Err(unsupported());
                }
                let mut segments = Vec::new();
                for name in text("rooms")?.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    let room = r
                        .rooms
                        .iter()
                        .find(|x| x.name.eq_ignore_ascii_case(name))
                        .ok_or_else(|| {
                            RpcError::new(
                                code::INVALID_ARGUMENTS,
                                format!("the robot's map has no room {name}"),
                            )
                        })?;
                    if !segments.contains(&room.segment) {
                        segments.push(room.segment);
                    }
                }
                if segments.is_empty() {
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "name at least one room"));
                }
                (
                    "app_segment_clean",
                    json!([{"segments": segments}]),
                    Expect::State(&["cleaning"]),
                )
            }
            ("vacuum", "set_fan_speed") => {
                let c = level(&r.fan, "fan_speed")?;
                let name = model::level_name(c).unwrap_or_default();
                (
                    "set_custom_mode",
                    json!([c]),
                    Expect::Value("fan_speed", Data::Text(name.into())),
                )
            }
            ("vacuum", "set_water_level") => {
                let c = level(&r.water, "water_level")?;
                let name = model::level_name(c).unwrap_or_default();
                (
                    "set_water_box_custom_mode",
                    json!([c]),
                    Expect::Value("water_level", Data::Text(name.into())),
                )
            }
            ("vacuum", "set_mop_mode") => {
                let c = level(&r.mop, "mop_mode")?;
                let name = model::level_name(c).unwrap_or_default();
                (
                    "set_mop_mode",
                    json!([c]),
                    Expect::Value("mop_mode", Data::Text(name.into())),
                )
            }
            ("identify", "identify") => ("find_me", json!([]), Expect::Done),
            _ => return Err(unsupported()),
        };
        let at_home = self
            .rpc(&p.device, method, params, Purpose::Command, Some(p.op.clone()))
            .map_err(|e| RpcError::new(code::NOT_READY, e))?;
        let until = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        self.pending.insert(
            p.op,
            Pending {
                duid: p.device,
                expect,
                until,
                accepted: false,
                at_home,
            },
        );
        Ok(())
    }

    // ------------------------------------------------------------ set-up

    fn setup_start(&mut self, flow: &str) -> Result<SetupStep, RpcError> {
        let now = Instant::now();
        self.flows.retain(|_, f| now.duration_since(f.at) < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS {
            return Err(RpcError::new(
                code::LIMIT,
                "too many set-up conversations are open",
            ));
        }
        let id = homesm_base::ids::new("f_");
        let (state, step) = match flow {
            "sign_in" => (FlowState::Email, email_step(None)),
            "sign_out" if self.account().is_none() => (
                FlowState::Ended,
                Step::done(
                    "Not signed in",
                    Some("HomeSM is not signed in to Roborock.".into()),
                ),
            ),
            "sign_out" => (
                FlowState::Confirm,
                Step::choice(
                    "Sign out of Roborock",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} robots, with what was set up for them. They stay in the \
                         Roborock app.",
                        self.bots.len()
                    )),
                    vec![Choice::new("sign_out", "Sign out")],
                ),
            ),
            other => {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("no set-up conversation {other}"),
                ));
            }
        };
        self.flows.insert(id.clone(), Flow { state, at: now });
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(&mut self, flow_id: String, input: Map<String, Json>) -> Result<SetupStep, RpcError> {
        let now = Instant::now();
        while self
            .codes
            .front()
            .is_some_and(|t| now.duration_since(*t) >= CODES_WINDOW)
        {
            self.codes.pop_front();
        }
        let too_many = self.codes.len() >= CODES;
        let client_id = self
            .account()
            .map(|a| a.client_id.clone())
            .unwrap_or_else(|| homesm_base::ids::secret(16));
        let f = self.flows.get_mut(&flow_id).ok_or_else(|| {
            RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended; start it again",
            )
        })?;
        let busy = || RpcError::new(code::BUSY, "busy: try again in a moment");
        let step = match &f.state {
            FlowState::Email | FlowState::Ended if input.is_empty() => {
                f.state = FlowState::Email;
                email_step(None)
            }
            FlowState::Email | FlowState::Ended => {
                let email = input
                    .get("email")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                if email.len() < 3 || !email.contains('@') || email.contains(char::is_whitespace) {
                    email_step(Some("That is not an e-mail address."))
                } else if too_many {
                    email_step(Some(
                        "Three codes were asked for in the last ten minutes; wait a little.",
                    ))
                } else {
                    f.state = FlowState::Sending { email: email.clone() };
                    self.codes.push_back(now);
                    self.jobs
                        .try_send(Job::SendCode {
                            flow: flow_id.clone(),
                            email,
                            client_id,
                        })
                        .map_err(|_| busy())?;
                    waiting("Asking Roborock for a code", "This takes a few seconds.")
                }
            }
            FlowState::Code { email, base } => {
                let (email, base) = (email.clone(), base.clone());
                if input.is_empty() {
                    // Back: another address, or a new code.
                    f.state = FlowState::Email;
                    email_step(None)
                } else {
                    let code_in = input
                        .get("code")
                        .and_then(Json::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_owned();
                    if code_in.len() < 4 || code_in.len() > 8 || !code_in.bytes().all(|c| c.is_ascii_digit())
                    {
                        code_step(&email, Some("The code is the digits in Roborock's mail."))
                    } else {
                        f.state = FlowState::Checking {
                            email: email.clone(),
                            base: base.clone(),
                        };
                        self.jobs
                            .try_send(Job::Login {
                                flow: flow_id.clone(),
                                email,
                                base,
                                code: code_in,
                                client_id,
                            })
                            .map_err(|_| busy())?;
                        waiting("Signing in to Roborock", "This takes a few seconds.")
                    }
                }
            }
            FlowState::Confirm => {
                if input.get("choice").and_then(Json::as_str) != Some("sign_out") {
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose Sign out"));
                }
                f.state = FlowState::Ended;
                self.sign_out();
                Step::done(
                    "Signed out of Roborock",
                    Some("HomeSM forgot the sign-in and the robots. They stay in the Roborock app.".into()),
                )
            }
            FlowState::Sending { .. } => waiting("Asking Roborock for a code", "This takes a few seconds."),
            FlowState::Checking { .. } => waiting("Signing in to Roborock", "This takes a few seconds."),
            FlowState::Reading => waiting("Signed in", "Reading the robots from Roborock."),
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn sign_out(&mut self) {
        self.secrets = Secrets::default();
        self.save_secrets();
        self.refused = None;
        self.home_at = None;
        if let Some(m) = self.mqtt.take() {
            m.task.abort();
        }
        self.mqtt_retry = None;
        let duids: Vec<String> = self.bots.keys().cloned().collect();
        for d in duids {
            self.remove_bot(&d);
        }
        self.keep_robots();
        for (op, _) in self.pending.drain() {
            self.notifier
                .operation(Operation::new(&op, OpState::Failed).error("signed out of Roborock".to_owned()));
        }
        self.rpcs.clear();
        self.mqtt_state = (NetworkState::Stopped, Some("Not signed in".into()));
        self.cloud_state = (NetworkState::Stopped, Some("Not signed in".into()));
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for x in [self.mqtt_retry, self.home_at].into_iter().flatten() {
            t = t.min(x);
        }
        for p in self.pending.values() {
            t = t.min(p.until);
        }
        for r in self.rpcs.values() {
            t = t.min(r.until);
        }
        for b in self.bots.values() {
            if let Some(x) = b.reread {
                t = t.min(x);
            }
            if let Local::Down { retry } = b.local {
                t = t.min(retry);
            }
        }
        t
    }

    fn timers(&mut self) {
        let now = Instant::now();
        if self.mqtt_retry.is_some_and(|t| t <= now) {
            self.mqtt_retry = None;
            self.start_mqtt();
        }
        if self.home_at.is_some_and(|t| t <= now) {
            self.home_at = Some(now + HOME_TTL);
            if let Some(a) = self.account().cloned()
                && self.refused.is_none()
            {
                let _ = self.jobs.try_send(Job::Home {
                    flow: None,
                    account: Box::new(a),
                });
            }
        }
        self.rpcs.retain(|_, r| r.until > now);
        let due: Vec<String> = self
            .bots
            .iter()
            .filter(|(_, b)| b.reread.is_some_and(|t| t <= now))
            .map(|(d, _)| d.clone())
            .collect();
        for d in due {
            if let Some(b) = self.bots.get_mut(&d) {
                b.reread = None;
            }
            let _ = self.rpc(&d, "get_status", json!([]), Purpose::Status, None);
        }
        let retry: Vec<String> = self
            .bots
            .iter()
            .filter(|(_, b)| matches!(b.local, Local::Down { retry } if retry <= now))
            .map(|(d, _)| d.clone())
            .collect();
        for d in retry {
            let port = self.opts.device_port;
            let key = self.key(&d);
            let Some(b) = self.bots.get_mut(&d) else { continue };
            if let (Some(ip), Some(key)) = (b.robot.ip.clone(), key) {
                let (tx, rx) = mpsc::channel(16);
                let task = tokio::spawn(local::run(d.clone(), ip, port, key, rx, self.local_tx.clone()));
                b.local = Local::Connecting { tx, task };
            }
        }
        let late: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| p.until <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for op in late {
            let Some(p) = self.pending.remove(&op) else {
                continue;
            };
            self.notifier.operation(if p.accepted {
                Operation::new(&op, OpState::Sent)
                    .evidence("the robot acknowledged it; it did not report the new state in time".to_owned())
            } else {
                Operation::new(&op, OpState::Unknown)
                    .evidence("the robot did not answer before the deadline".to_owned())
            });
        }
        self.health();
    }

    // ------------------------------------------------------------ health

    fn health(&mut self) {
        let at_home = self.bots.values().filter(|b| b.local_up()).count();
        let mut home = format!("{at_home} of {} robots reached at home", self.bots.len());
        if self.others > 0 {
            home.push_str(&format!(
                "; {} devices of the account are of kinds this module does not cover",
                self.others
            ));
        }
        let networks = vec![
            Network::new("roborock_cloud", self.cloud_state.0).detail(self.cloud_state.1.clone()),
            Network::new("roborock_broker", self.mqtt_state.0).detail(self.mqtt_state.1.clone()),
            Network::new("roborock_home", NetworkState::Running).detail(home),
        ];
        let trouble = match (&self.broken, &self.refused) {
            (Some(why), _) => Some(format!("{why}; fix or remove the file, then restart the module")),
            (None, Some(why)) => Some(format!("Sign in again with the Roborock app's account: {why}")),
            _ if self.cloud_state.0 == NetworkState::Failed => {
                self.cloud_state.1.clone().map(|d| format!("Roborock: {d}"))
            }
            _ if self.mqtt_state.0 == NetworkState::Failed => self
                .mqtt_state
                .1
                .clone()
                .map(|d| format!("Roborock's broker: {d}")),
            _ => None,
        };
        let h = match trouble {
            Some(t) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            None if self.account().is_none() => Health::ok()
                .detail("Not signed in: Sign in with the Roborock app's account.".to_owned())
                .networks(networks),
            None => Health::ok().networks(networks),
        };
        if self.last_health.as_ref() != Some(&h) {
            self.notifier.health(h.clone());
            self.last_health = Some(h);
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let next = self.next_timer();
            tokio::select! {
                r = requests.recv() => {
                    let Some(r) = r else { break };
                    if !self.request(r) {
                        break;
                    }
                }
                Some(e) = self.ev_rx.recv() => self.event(e),
                Some(n) = self.local_rx.recv() => self.local_note(n),
                Some(m) = self.mqtt_rx.recv() => { self.on_mqtt(m); self.health(); }
                _ = tokio::time::sleep_until(next) => self.timers(),
            }
        }
        self.save();
        if let Some(m) = self.mqtt.take() {
            m.task.abort();
        }
        for b in self.bots.values() {
            if let Local::Connecting { task, .. } | Local::Up { task, .. } = &b.local {
                task.abort();
            }
        }
    }

    fn request(&mut self, r: Request) -> bool {
        match r {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "robots are added in the Roborock app; sign in here again then",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(&params.flow));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(self.setup_step(params.flow_id, params.input));
            }
            Request::RemoveDevice { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "a robot is removed in the Roborock app; it leaves HomeSM then",
                )));
            }
            Request::Backup { folder, reply } => {
                self.save();
                let _ = reply.send(
                    homesm_modkit::copy_for_backup(&self.dir, &folder)
                        .map_err(|e| RpcError::new(code::INTERNAL, format!("the backup failed: {e}"))),
                );
            }
            Request::Shutdown { .. } => return false,
            other => other.refuse(),
        }
        self.health();
        true
    }
}

fn new_bot(robot: Robot) -> Bot {
    Bot {
        robot,
        name: None,
        online: true,
        status: Map::new(),
        consumable: Map::new(),
        sent: HashMap::new(),
        announced: None,
        local: Local::Unknown,
        reread: None,
        read: false,
        fails: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_signing_in_and_out() {
        let i = info();
        assert_eq!(i.id, "roborock");
        assert_eq!(i.setup[0].id, "sign_in");
    }
}
