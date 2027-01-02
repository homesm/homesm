//! homesm-tuya: the Tuya module (id `tuya`): devices of the Smart Life and
//! Tuya Smart apps (`docs/modules/tuya.md`).
//!
//! The person signs in with the app's device sharing: the user code the app
//! shows, then a QR code the app scans. Tuya's device-sharing API then lists
//! the homes and devices (`cloud.rs`), and its push service sends their
//! changes (`mqtt.rs`). A Wi-Fi device that is heard on the home network is
//! reached there with its local key (`local.rs`, `frame.rs`), and through
//! the cloud while it is not. What a device is in HomeSM is worked out in
//! `model.rs`; what is kept, in `store.rs`.

#[cfg(test)]
mod broken_tests;
mod cloud;
mod crypto;
mod frame;
mod https;
mod local;
mod model;
mod mqtt;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Choice, Health, HealthState, ModuleInfo, Network, NetworkState, OpState, Operation,
    Reading, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::cloud::{Api, CloudError, Details, Listed, Login, Push, PushConfig, Tokens};
use crate::frame::Version;
use crate::model::{Bind, Plan};
use crate::store::{Known, LocalKey, Secrets, Store};

/// The client id and schema Tuya gives an app for device sharing. HomeSM
/// is built with its own where Tuya has issued one (`HOMESM_TUYA_CLIENT_ID`
/// and `HOMESM_TUYA_SCHEMA` at build time); the same variables at run time
/// take precedence. Without one, signing in is not offered.
const CLIENT_ID: Option<&str> = option_env!("HOMESM_TUYA_CLIENT_ID");
const SCHEMA: Option<&str> = option_env!("HOMESM_TUYA_SCHEMA");

/// Devices at most.
pub const MAX_DEVICES: usize = 200;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Commands waiting for their outcome, at most (the protocol's limit).
const MAX_PENDING: usize = homesm_protocol::MAX_COMMANDS;
/// Jobs waiting for the cloud worker.
const JOBS: usize = 32;
/// The longest a command waits for the device to report its new state.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// How often counted energy is written, at most.
const ENERGY_SAVE: Duration = Duration::from_secs(15 * 60);
/// What Tuya says about a device is asked again after this long.
const DETAILS_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
/// Waits before the push service is tried again: 1 s doubling to 60 s.
const PUSH_BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Waits before the device list is asked for again after a failure.
const SYNC_RETRY: [u64; 4] = [60, 300, 900, 3600];
/// Waits before a device at home is connected again: 5 s, 30 s, 2 and 5
/// minutes.
const LOCAL_RETRY: [u64; 4] = [5, 30, 120, 300];
/// The question that makes 3.5 devices say where they are, at most this often.
const SOLICIT_EVERY: Duration = Duration::from_secs(60);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("tuya", "Tuya (Smart Life)", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with the Smart Life app").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of Tuya"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&[
            "Tuya",
            "Smart Life",
            "Tuya Smart",
            "LSC Smart Connect",
            "Lidl Silvercrest",
            "Nedis",
        ])
}

/// Where the module reaches Tuya and the devices: the defaults, or what
/// the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    pub login_url: String,
    pub client_id: String,
    pub schema: String,
    pub device_port: u16,
    pub broadcast_ports: Vec<u16>,
    /// Whether the question to 3.5 devices is sent (not with test ports).
    pub solicit: bool,
}

impl Options {
    pub fn from_args(rest: &[String]) -> Options {
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let ports: Vec<u16> = rest
            .windows(2)
            .filter(|w| w[0] == "--broadcast-port")
            .filter_map(|w| w[1].parse().ok())
            .collect();
        Options {
            login_url: arg("--login-url").unwrap_or_else(|| cloud::LOGIN_URL.to_owned()),
            client_id: arg("--client-id")
                .or_else(|| env("HOMESM_TUYA_CLIENT_ID"))
                .or_else(|| CLIENT_ID.map(str::to_owned))
                .unwrap_or_default(),
            schema: arg("--schema")
                .or_else(|| env("HOMESM_TUYA_SCHEMA"))
                .or_else(|| SCHEMA.map(str::to_owned))
                .unwrap_or_default(),
            device_port: arg("--device-port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(local::PORT),
            solicit: ports.is_empty(),
            broadcast_ports: if ports.is_empty() {
                local::BROADCAST_PORTS.to_vec()
            } else {
                ports
            },
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("tuya");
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

// ---------------------------------------------------------------- the cloud worker

/// Work for the cloud, one job at a time, in the order asked.
enum Job {
    QrToken {
        flow: String,
        login: Login,
        user_code: String,
    },
    Scan {
        flow: String,
        login: Login,
        token: String,
        user_code: String,
    },
    Use(Box<Tokens>),
    Sync {
        flow: Option<String>,
        cached: HashMap<String, (String, i64)>,
    },
    Fetch {
        ids: Vec<String>,
    },
    Command {
        op: String,
        id: String,
        values: Vec<(String, Value)>,
        until: Instant,
    },
    PushConfig,
    SignOut {
        flow: String,
    },
}

struct Synced {
    homes: Vec<String>,
    listed: Vec<Listed>,
    details: HashMap<String, Details>,
}

enum Ev {
    QrToken {
        flow: String,
        result: Result<String, CloudError>,
    },
    Signed {
        flow: String,
        result: Result<Box<Tokens>, CloudError>,
    },
    Synced {
        flow: Option<String>,
        result: Result<Box<Synced>, CloudError>,
    },
    Fetched {
        result: Result<Box<Synced>, CloudError>,
    },
    Commanded {
        op: String,
        result: Result<(), String>,
    },
    PushConfig(Result<Box<PushConfig>, CloudError>),
    SignedOut {
        flow: String,
        result: Result<(), CloudError>,
    },
    Tokens(Box<Tokens>),
    PushEnded(mqtt::End, Duration),
}

async fn worker(client_id: String, mut jobs: mpsc::Receiver<Job>, ev: mpsc::Sender<Ev>) {
    let mut api: Option<Api> = None;
    let none = || CloudError::SignedOut("Not signed in to Tuya.".into());
    while let Some(job) = jobs.recv().await {
        let mut http = https::Client::new();
        let out = match job {
            Job::QrToken {
                flow,
                login,
                user_code,
            } => {
                let result = login.qr_token(&mut http, &user_code).await;
                Some(Ev::QrToken { flow, result })
            }
            Job::Scan {
                flow,
                login,
                token,
                user_code,
            } => {
                let result = login.result(&mut http, &token, &user_code).await.map(Box::new);
                Some(Ev::Signed { flow, result })
            }
            Job::Use(t) => {
                api = Some(Api::new(client_id.clone(), *t));
                None
            }
            Job::Sync { flow, cached } => {
                let result = match api.as_mut() {
                    Some(a) => sync(a, &mut http, &cached).await.map(Box::new),
                    None => Err(none()),
                };
                Some(Ev::Synced { flow, result })
            }
            Job::Fetch { ids } => {
                let result = match api.as_mut() {
                    Some(a) => fetch(a, &mut http, &ids).await.map(Box::new),
                    None => Err(none()),
                };
                Some(Ev::Fetched { result })
            }
            Job::Command {
                op,
                id,
                values,
                until,
            } => {
                let result = if Instant::now() > until {
                    Err("the deadline passed before the command could be sent".to_owned())
                } else {
                    match api.as_mut() {
                        Some(a) => a
                            .command(&mut http, &id, &values)
                            .await
                            .map_err(|e| e.to_string()),
                        None => Err(none().to_string()),
                    }
                };
                Some(Ev::Commanded { op, result })
            }
            Job::PushConfig => Some(Ev::PushConfig(match api.as_mut() {
                Some(a) => a.push_config(&mut http).await.map(Box::new),
                None => Err(none()),
            })),
            Job::SignOut { flow } => {
                let result = match api.as_mut() {
                    Some(a) => a.sign_out(&mut http).await,
                    None => Ok(()),
                };
                api = None;
                Some(Ev::SignedOut { flow, result })
            }
        };
        if let Some(a) = api.as_mut()
            && a.renewed
        {
            a.renewed = false;
            let _ = ev.send(Ev::Tokens(Box::new(a.tokens.clone()))).await;
        }
        if let Some(e) = out
            && ev.send(e).await.is_err()
        {
            return;
        }
    }
}

/// Lists the homes and their devices, and asks about each device that is
/// new, changed product, or was last asked about a week ago.
async fn sync(
    a: &mut Api,
    http: &mut https::Client,
    cached: &HashMap<String, (String, i64)>,
) -> Result<Synced, CloudError> {
    let homes = a.homes(http).await?;
    let mut listed = Vec::new();
    for h in &homes {
        for d in a.devices(http, h).await? {
            if listed.len() < MAX_DEVICES && !listed.iter().any(|x: &Listed| x.id == d.id) {
                listed.push(d);
            }
        }
    }
    let now = homesm_base::time::now_ms();
    let mut details = HashMap::new();
    for d in &listed {
        let fresh = cached
            .get(&d.id)
            .is_some_and(|(product, at)| *product == d.product_id && now - at < DETAILS_TTL_MS);
        if !fresh {
            details.insert(d.id.clone(), a.details(http, &d.id).await?);
        }
    }
    Ok(Synced {
        homes,
        listed,
        details,
    })
}

/// Devices just added in the app.
async fn fetch(a: &mut Api, http: &mut https::Client, ids: &[String]) -> Result<Synced, CloudError> {
    let homes = a.homes(http).await?;
    let mut listed = Vec::new();
    for h in &homes {
        let found = a.devices_by_id(http, ids, h).await?;
        if !found.is_empty() {
            listed = found;
            break;
        }
    }
    let mut details = HashMap::new();
    for d in &listed {
        details.insert(d.id.clone(), a.details(http, &d.id).await?);
    }
    Ok(Synced {
        homes,
        listed,
        details,
    })
}

// ---------------------------------------------------------------- devices

enum Local {
    /// Not reached at home (`why_not_local`).
    Never,
    /// Not heard on the home network yet.
    Unseen,
    /// `fails`: the attempts that failed before this one.
    Connecting {
        tx: mpsc::Sender<local::Set>,
        task: JoinHandle<()>,
        fails: usize,
    },
    Up {
        tx: mpsc::Sender<local::Set>,
        task: JoinHandle<()>,
    },
    Down {
        retry: Instant,
        fails: usize,
    },
    /// The local key did not match: wait for the next device list.
    WrongKey,
}

struct Dev {
    known: Known,
    plan: Plan,
    status: BTreeMap<String, Value>,
    cloud_online: bool,
    local: Local,
    /// The address heard last.
    ip: Option<IpAddr>,
    availability: Availability,
    /// The parts last announced.
    announced: Option<Vec<homesm_protocol::Part>>,
}

impl Dev {
    fn local_up(&self) -> bool {
        matches!(self.local, Local::Up { .. })
    }
    fn availability(&self) -> Availability {
        if self.local_up() || self.cloud_online {
            Availability::Online
        } else {
            Availability::Offline
        }
    }
    /// Whether the device's values come by local number on the push service.
    fn by_number(&self) -> bool {
        self.known.local
    }
}

fn why_not_local(k: &Known, key: Option<&LocalKey>) -> Option<&'static str> {
    if k.sub {
        Some("it is reached through a Tuya gateway")
    } else if !k.local {
        Some("Tuya does not describe its data points plainly")
    } else if key.and_then(LocalKey::bytes).is_none() {
        Some("Tuya gave no local key for it")
    } else {
        None
    }
}

struct Pending {
    op: String,
    id: String,
    values: Vec<(String, Value)>,
    until: Instant,
    sent: Option<&'static str>,
}

// ---------------------------------------------------------------- set-up

enum FlowState {
    UserCode,
    Asking { user_code: String, note: Option<String> },
    Scan { user_code: String, token: String },
    Checking { user_code: String },
    Reading,
    Confirm,
    SigningOut,
    Ended,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

fn waiting(title: &str, text: &str) -> Step {
    let mut s = Step::progress(title, Some(text.to_owned()), 0.0);
    s.progress = None;
    s
}

fn user_code_step(note: Option<&str>) -> Step {
    let text = "In the Smart Life or Tuya Smart app: Me, then the settings at the top, Account and Security, \
                User Code. The devices of the app's homes come into HomeSM; they stay in the app.";
    Step::form(
        "The app's user code",
        Some(match note {
            Some(n) => format!("{n} {text}"),
            None => text.to_owned(),
        }),
        json!({
            "type": "object",
            "required": ["user_code"],
            "properties": {
                "user_code": {
                    "type": "string", "title": "User code", "minLength": 1, "maxLength": 64,
                    "pattern": "[A-Za-z0-9]+"
                }
            }
        }),
    )
}

/// The step that shows the code to scan: its QR code holds the app's sign-in
/// text for the token (`docs/modules/tuya.md`, "Signing in").
fn scan_step(token: &str, note: Option<&str>) -> Step {
    let mut text = String::new();
    if let Some(n) = note {
        text.push_str(n);
        text.push(' ');
    }
    text.push_str(
        "In the Smart Life or Tuya Smart app, tap the scanner at the top of the home page and scan this code. \
         Confirm in the app, then choose Next here.",
    );
    Step::form(
        "Scan the code with the app",
        Some(text),
        json!({"type": "object", "properties": {}}),
    )
    .with_qr(
        format!("{}{token}", cloud::QR_PREFIX),
        "Scan it with the Smart Life or Tuya Smart app",
    )
}

// ---------------------------------------------------------------- the module

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    store: Store,
    secrets: Secrets,
    /// The secrets as they are on disk.
    secrets_kept: Secrets,
    broken: Option<String>,
    devices: BTreeMap<String, Dev>,
    homes: Vec<String>,
    flows: HashMap<String, Flow>,
    pending: Vec<Pending>,
    jobs: mpsc::Sender<Job>,
    ev_tx: mpsc::Sender<Ev>,
    ev_rx: mpsc::Receiver<Ev>,
    local_tx: mpsc::Sender<local::Note>,
    local_rx: mpsc::Receiver<local::Note>,
    heard_tx: mpsc::Sender<local::Heard>,
    heard_rx: mpsc::Receiver<local::Heard>,
    push_tx: mpsc::Sender<mqtt::Up>,
    push_rx: mpsc::Receiver<mqtt::Up>,
    push: Option<(JoinHandle<()>, mpsc::Sender<Vec<String>>, PushConfig)>,
    push_state: (NetworkState, Option<String>),
    push_wait: Duration,
    push_retry: Option<Instant>,
    push_broken: bool,
    cloud_state: (NetworkState, Option<String>),
    sync_fails: usize,
    sync_retry: Option<Instant>,
    syncing: bool,
    energy_dirty: bool,
    energy_saved: Instant,
    last_solicit: Option<Instant>,
    listeners: Vec<JoinHandle<()>>,
    last_health: Option<Health>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let loaded = store::load(&dir).and_then(|s| Ok((s, store::load_secrets(&dir)?)));
        let (store, secrets, broken) = match loaded {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (jobs, jobs_rx) = mpsc::channel(JOBS);
        let (ev_tx, ev_rx) = mpsc::channel(64);
        tokio::spawn(worker(opts.client_id.clone(), jobs_rx, ev_tx.clone()));
        let (local_tx, local_rx) = mpsc::channel(256);
        let (heard_tx, heard_rx) = mpsc::channel(64);
        let (push_tx, push_rx) = mpsc::channel(256);
        Module {
            notifier,
            dir,
            opts,
            store,
            secrets_kept: secrets.clone(),
            secrets,
            broken,
            devices: BTreeMap::new(),
            homes: Vec::new(),
            flows: HashMap::new(),
            pending: Vec::new(),
            jobs,
            ev_tx,
            ev_rx,
            local_tx,
            local_rx,
            heard_tx,
            heard_rx,
            push_tx,
            push_rx,
            push: None,
            push_state: (NetworkState::Stopped, None),
            push_wait: Duration::from_secs(1),
            push_retry: None,
            push_broken: false,
            cloud_state: (NetworkState::Stopped, Some("Not signed in".into())),
            sync_fails: 0,
            sync_retry: None,
            syncing: false,
            energy_dirty: false,
            energy_saved: Instant::now(),
            last_solicit: None,
            listeners: Vec::new(),
            last_health: None,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        // The devices known from before, at once; the cloud then says what
        // changed.
        for k in self.store.devices.clone() {
            self.add_known(k, None, false, BTreeMap::new());
        }
        for port in self.opts.broadcast_ports.clone() {
            match local::broadcast_socket(port) {
                Ok(s) => self
                    .listeners
                    .push(tokio::spawn(local::listen(s, self.heard_tx.clone()))),
                Err(e) => tracing::warn!("the broadcasts on UDP port {port} cannot be heard: {e}"),
            }
        }
        self.solicit();
        if let Some(t) = self.secrets.tokens.clone() {
            self.cloud_state = (NetworkState::Starting, Some("Reading the devices".into()));
            let _ = self.jobs.try_send(Job::Use(Box::new(t)));
            self.sync(None);
        }
        tracing::info!("{} Tuya devices", self.devices.len());
        self.health();
    }

    fn signed_in(&self) -> bool {
        self.secrets.tokens.is_some()
    }

    fn save(&mut self) {
        if self.broken.is_some() {
            return;
        }
        self.store.devices = self.devices.values().map(|d| d.known.clone()).collect();
        // Counted energy is saved every quarter of an hour; the sign-in and
        // the keys change every few hours at most.
        if self.secrets != self.secrets_kept {
            match store::save_secrets(&self.dir, &self.secrets) {
                Ok(()) => self.secrets_kept = self.secrets.clone(),
                Err(e) => tracing::warn!("writing {} failed: {e}", store::SECRETS),
            }
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
        self.energy_dirty = false;
        self.energy_saved = Instant::now();
    }

    fn sync(&mut self, flow: Option<String>) {
        if self.syncing && flow.is_none() {
            return;
        }
        let cached = self
            .devices
            .values()
            .map(|d| (d.known.id.clone(), (d.known.product_id.clone(), d.known.fetched)))
            .collect();
        if self.jobs.try_send(Job::Sync { flow, cached }).is_ok() {
            self.syncing = true;
            self.sync_retry = None;
        } else {
            self.sync_retry = Some(Instant::now() + Duration::from_secs(SYNC_RETRY[0]));
        }
    }

    // ------------------------------------------------------------ devices

    /// Adds or updates a device from what is known about it.
    fn add_known(&mut self, k: Known, name: Option<&str>, online: bool, status: BTreeMap<String, Value>) {
        let plan = Plan::new(&k.category, &k.specs, &k.sum);
        let id = k.id.clone();
        let local = match why_not_local(&k, self.secrets.keys.get(&id)) {
            Some(why) => {
                tracing::debug!("{id} is not reached at home: {why}");
                Local::Never
            }
            None => Local::Unseen,
        };
        let energy = k.energy_wh;
        match self.devices.get_mut(&id) {
            Some(d) => {
                let product_changed = d.known.product_id != k.product_id || d.known.specs != k.specs;
                d.known = Known {
                    energy_wh: d.known.energy_wh.or(k.energy_wh),
                    version: k.version.clone().or(d.known.version.clone()),
                    ..k
                };
                d.plan = plan;
                d.cloud_online = online;
                if matches!(d.local, Local::Never | Local::WrongKey) || product_changed {
                    stop_local(&mut d.local);
                    d.local = local;
                }
            }
            None => {
                if self.devices.len() >= MAX_DEVICES {
                    tracing::warn!("more than {MAX_DEVICES} Tuya devices: {id} is left out");
                    return;
                }
                self.devices.insert(
                    id.clone(),
                    Dev {
                        known: k,
                        plan,
                        status: BTreeMap::new(),
                        cloud_online: online,
                        local,
                        ip: None,
                        availability: Availability::Unknown,
                        announced: None,
                    },
                );
            }
        }
        self.announce(&id, name);
        if let Some(wh) = energy {
            self.energy_reading(&id, wh);
        }
        if !status.is_empty() {
            self.apply(&id, status.into_iter().collect(), false);
        }
        self.availability(&id);
    }

    fn announce(&mut self, id: &str, name: Option<&str>) {
        let Some(d) = self.devices.get_mut(id) else { return };
        if d.plan.is_empty() {
            return;
        }
        let parts = d.plan.protocol_parts();
        if d.announced.as_ref() == Some(&parts) && name.is_none() {
            return;
        }
        let dev = model::device(
            id,
            &d.known.category,
            &d.known.product_name,
            &d.plan,
            d.availability() == Availability::Online,
            name,
        );
        d.announced = Some(parts);
        d.availability = dev.availability;
        self.notifier.device(dev);
    }

    fn availability(&mut self, id: &str) {
        let Some(d) = self.devices.get_mut(id) else { return };
        let a = d.availability();
        if d.announced.is_some() && a != d.availability {
            d.availability = a;
            self.notifier.availability(id, a);
        }
    }

    fn remove(&mut self, id: &str) {
        if let Some(mut d) = self.devices.remove(id) {
            stop_local(&mut d.local);
            if d.announced.is_some() {
                self.notifier.removed(id);
            }
        }
        self.secrets.keys.remove(id);
        self.pending.retain(|p| p.id != id);
    }

    /// New values by code: readings for what they change, energy counted,
    /// commands confirmed.
    fn apply(&mut self, id: &str, values: Vec<(String, Value)>, pushed: bool) {
        let Some(d) = self.devices.get_mut(id) else { return };
        let mut changed = Vec::new();
        for (c, v) in values {
            changed.push(c.clone());
            d.status.insert(c, v);
        }
        let at = homesm_base::time::now_ms();
        for (part, cap, value, data) in d.plan.readings(&d.status, &d.known.specs, Some(&changed)) {
            self.notifier
                .reading(Reading::new(id.to_owned(), part, cap, value, data).at(at));
        }
        // Energy: increments are counted only when the device sends them
        // by itself, so that an answer to a question is never counted twice.
        let mut total = None;
        for (_, caps) in &d.plan.parts {
            for (_, b) in caps {
                if let Bind::Energy { code: c, sum } = b
                    && changed.contains(c)
                    && let Some(raw) = d.status.get(c).and_then(Value::as_f64)
                {
                    let spec = d.known.specs.get(c);
                    let scale = match spec.map(|s| &s.kind) {
                        Some(model::Kind::Int { scale, .. }) => *scale,
                        _ => 0,
                    };
                    let kwh = raw / 10f64.powi(scale as i32);
                    if *sum {
                        if pushed && kwh > 0.0 && kwh < 1000.0 {
                            let t = d.known.energy_wh.unwrap_or(0.0) + kwh * 1000.0;
                            d.known.energy_wh = Some(t);
                            total = Some(t);
                        }
                    } else {
                        d.known.energy_wh = Some(kwh * 1000.0);
                        total = Some(kwh * 1000.0);
                    }
                }
            }
        }
        if let Some(t) = total {
            self.energy_dirty = true;
            self.energy_reading(id, t);
        }
        self.confirm(id);
    }

    fn energy_reading(&self, id: &str, wh: f64) {
        let Some(d) = self.devices.get(id) else { return };
        for (part, caps) in &d.plan.parts {
            if caps.iter().any(|(_, b)| matches!(b, Bind::Energy { .. })) {
                self.notifier
                    .value(id, part, "energy_meter", "imported", Data::Number(wh.round()));
            }
        }
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: homesm_protocol::CommandParams) -> Result<(), RpcError> {
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let d = self
            .devices
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let values = d.plan.command(
            &p.part,
            &p.capability,
            &p.command,
            &p.args,
            &d.status,
            &d.known.specs,
        )?;
        if self.pending.len() >= MAX_PENDING {
            return Err(RpcError::new(
                code::LIMIT,
                "too many commands are waiting for their outcome",
            ));
        }
        let until = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        let at_home = match &d.local {
            Local::Up { tx, .. } => cloud::codes_to_dps(&d.known.dps, &values).and_then(|dps| {
                tx.try_send(local::Set {
                    op: p.op.clone(),
                    dps,
                })
                .ok()
            }),
            _ => None,
        };
        if at_home.is_none() {
            if !self.signed_in() {
                return Err(RpcError::new(
                    code::NOT_READY,
                    "not signed in to Tuya, and the device is not reached at home",
                ));
            }
            self.jobs
                .try_send(Job::Command {
                    op: p.op.clone(),
                    id: p.device.clone(),
                    values: values.clone(),
                    until,
                })
                .map_err(|_| RpcError::new(code::BUSY, "Tuya's cloud is busy: try again later"))?;
        }
        self.pending.push(Pending {
            op: p.op,
            id: p.device,
            values,
            until,
            sent: None,
        });
        Ok(())
    }

    /// Commands whose values the device now reports are confirmed.
    fn confirm(&mut self, id: &str) {
        let Some(d) = self.devices.get(id) else { return };
        let via = if d.local_up() {
            "at home"
        } else {
            "through Tuya's cloud"
        };
        let mut done = Vec::new();
        for (i, p) in self.pending.iter().enumerate() {
            if p.id == id
                && p.values
                    .iter()
                    .all(|(c, v)| d.status.get(c).is_some_and(|s| same(s, v)))
            {
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            let p = self.pending.remove(i);
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence(format!("the device reported the new state {via}")),
            );
        }
    }

    fn sent(&mut self, op: &str, result: Result<(), String>, via: &'static str) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        match result {
            Ok(()) => self.pending[i].sent = Some(via),
            Err(e) => {
                let p = self.pending.remove(i);
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error(e));
            }
        }
    }

    // ------------------------------------------------------------ events

    fn event(&mut self, e: Ev) {
        match e {
            Ev::QrToken { flow, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let (user_code, note) = match &f.state {
                    FlowState::Asking { user_code, note } => (user_code.clone(), note.clone()),
                    _ => return,
                };
                let step = match result {
                    Ok(token) => {
                        let s = scan_step(&token, note.as_deref());
                        f.state = FlowState::Scan { user_code, token };
                        s
                    }
                    Err(e) => {
                        f.state = FlowState::UserCode;
                        Step::error(
                            "Tuya gave no code",
                            Some(format!("{e}. Check the user code and try again.")),
                        )
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Ev::Signed { flow, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let FlowState::Checking { user_code } = &f.state else {
                    return;
                };
                let user_code = user_code.clone();
                match result {
                    Ok(t) => {
                        f.state = FlowState::Reading;
                        self.secrets.tokens = Some((*t).clone());
                        self.save();
                        let _ = self.jobs.try_send(Job::Use(t));
                        self.cloud_state = (NetworkState::Starting, Some("Reading the devices".into()));
                        self.sync(Some(flow.clone()));
                        self.notifier.setup_updated(SetupStep::new(
                            flow,
                            waiting("Signed in", "Reading the homes and devices from Tuya."),
                        ));
                        self.health();
                    }
                    Err(e) => {
                        // The code may have run out: a new one, as Tuya's SDK does.
                        let note = format!("Tuya has not seen the code scanned ({e}). Here is a new one.");
                        f.state = FlowState::Asking {
                            user_code: user_code.clone(),
                            note: Some(note),
                        };
                        let login = self.login();
                        let _ = self.jobs.try_send(Job::QrToken {
                            flow,
                            login,
                            user_code,
                        });
                    }
                }
            }
            Ev::Synced { flow, result } => {
                self.syncing = false;
                let n = match result {
                    Ok(s) => {
                        self.sync_fails = 0;
                        self.cloud_state = (NetworkState::Running, None);
                        let n = self.merge(*s, true);
                        self.start_push();
                        Ok(n)
                    }
                    Err(e) => {
                        self.cloud_failed(&e);
                        Err(e)
                    }
                };
                if let Some(flow) = flow
                    && let Some(f) = self.flows.get_mut(&flow)
                {
                    f.state = FlowState::Ended;
                    let step = match n {
                        Ok(n) => Step::done(
                            "Signed in to Tuya",
                            Some(format!(
                                "{n} devices found. Devices added in the app later come by themselves."
                            )),
                        ),
                        Err(e) => Step::error(
                            "The devices could not be read",
                            Some(format!("{e}. The module tries again by itself.")),
                        ),
                    };
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
                self.health();
            }
            Ev::Fetched { result } => match result {
                Ok(s) => {
                    self.merge(*s, false);
                    self.resubscribe();
                }
                Err(e) => tracing::warn!("a new device could not be read: {e}"),
            },
            Ev::Commanded { op, result } => self.sent(&op, result, "Tuya's cloud accepted it"),
            Ev::PushConfig(r) => match r {
                Ok(cfg) => self.spawn_push(*cfg),
                Err(e) => {
                    self.push_state = (NetworkState::Failed, Some(e.to_string()));
                    if matches!(e, CloudError::SignedOut(_)) {
                        self.cloud_failed(&e);
                    } else {
                        self.push_later();
                    }
                    self.health();
                }
            },
            Ev::PushEnded(end, lasted) => {
                self.push = None;
                if lasted > Duration::from_secs(300) {
                    self.push_wait = Duration::from_secs(1);
                }
                match end {
                    mqtt::End::Renew => {
                        self.push_state = (NetworkState::Starting, Some("Renewing the login".into()));
                        self.request_push();
                    }
                    mqtt::End::Refused(why) | mqtt::End::Broken(why) => {
                        tracing::warn!("Tuya's push service: {why}");
                        self.push_state = (NetworkState::Failed, Some(why));
                        self.push_broken = true;
                        self.push_later();
                    }
                }
                self.health();
            }
            Ev::SignedOut { flow, result } => {
                for id in self.devices.keys().cloned().collect::<Vec<_>>() {
                    self.remove(&id);
                }
                self.secrets = Secrets::default();
                if let Some((task, _, _)) = self.push.take() {
                    task.abort();
                }
                self.push_state = (NetworkState::Stopped, None);
                self.cloud_state = (NetworkState::Stopped, Some("Not signed in".into()));
                self.save();
                if let Some(f) = self.flows.get_mut(&flow) {
                    f.state = FlowState::Ended;
                    let text = match result {
                        Ok(()) => {
                            "HomeSM is signed out of Tuya and has let its devices go. They stay in the app."
                                .to_owned()
                        }
                        Err(e) => format!(
                            "HomeSM has let the sign-in and the devices go; Tuya could not be told ({e})."
                        ),
                    };
                    self.notifier
                        .setup_updated(SetupStep::new(flow, Step::done("Signed out", Some(text))));
                }
                self.health();
            }
            Ev::Tokens(t) => {
                if self.signed_in() {
                    self.secrets.tokens = Some(*t);
                    self.save();
                }
            }
        }
    }

    fn cloud_failed(&mut self, e: &CloudError) {
        if let CloudError::SignedOut(why) = e {
            self.cloud_state = (
                NetworkState::Failed,
                Some(format!("{why} Sign in again with the Smart Life app.")),
            );
            if let Some((task, _, _)) = self.push.take() {
                task.abort();
            }
            self.push_state = (NetworkState::Stopped, None);
            return;
        }
        let wait = SYNC_RETRY[self.sync_fails.min(SYNC_RETRY.len() - 1)];
        self.sync_fails += 1;
        self.sync_retry = Some(Instant::now() + Duration::from_secs(wait));
        self.cloud_state = (
            NetworkState::Failed,
            Some(format!("{e}. Next try in {} minutes.", wait.div_ceil(60))),
        );
    }

    /// Takes what the cloud listed. `all`: the devices not listed are gone.
    fn merge(&mut self, s: Synced, all: bool) -> usize {
        if all {
            self.homes = s.homes.clone();
            let listed: Vec<&str> = s.listed.iter().map(|l| l.id.as_str()).collect();
            for id in self.devices.keys().cloned().collect::<Vec<_>>() {
                if !listed.contains(&id.as_str()) {
                    self.remove(&id);
                }
            }
        }
        let now = homesm_base::time::now_ms();
        for l in &s.listed {
            if !l.local_key.is_empty() && l.local_key.len() <= 64 {
                self.secrets
                    .keys
                    .insert(l.id.clone(), LocalKey::new(l.local_key.clone()));
            }
            let old = self.devices.get(&l.id).map(|d| d.known.clone());
            let k = match (s.details.get(&l.id), old) {
                (Some(det), old) => Known {
                    id: l.id.clone(),
                    home: l.home.clone(),
                    category: l.category.clone(),
                    product_id: l.product_id.clone(),
                    product_name: l.product_name.clone(),
                    sub: l.sub,
                    specs: det.specs.clone(),
                    dps: det.dps.clone(),
                    local: det.local,
                    sum: det.sum.clone(),
                    version: old.as_ref().and_then(|o| o.version.clone()),
                    fetched: now,
                    energy_wh: old.and_then(|o| o.energy_wh),
                },
                (None, Some(o)) => Known {
                    home: l.home.clone(),
                    category: l.category.clone(),
                    product_name: l.product_name.clone(),
                    sub: l.sub,
                    ..o
                },
                (None, None) => continue,
            };
            let fresh = !self.devices.contains_key(&l.id);
            self.add_known(
                k,
                fresh.then_some(l.name.as_str()).filter(|n| !n.is_empty()),
                l.online,
                l.status.clone(),
            );
            // A device that came back with a new local key is tried again.
            if let Some(d) = self.devices.get_mut(&l.id)
                && matches!(d.local, Local::WrongKey)
            {
                d.local = match why_not_local(&d.known, self.secrets.keys.get(&l.id)) {
                    Some(_) => Local::Never,
                    None => Local::Unseen,
                };
            }
        }
        self.save();
        s.listed.len()
    }

    // ------------------------------------------------------------ the push service

    fn push_topics(&self, cfg: &PushConfig) -> Vec<String> {
        let devs: Vec<(String, bool)> = self
            .devices
            .values()
            .map(|d| (d.known.id.clone(), d.by_number()))
            .collect();
        mqtt::topics(cfg, &self.homes, &devs)
    }

    fn start_push(&mut self) {
        if self.push.is_some() {
            return;
        }
        if self.push_retry.is_none() {
            self.push_state = (NetworkState::Starting, None);
            self.request_push();
        }
    }

    /// Asks the worker for a push login; later when its queue is full.
    fn request_push(&mut self) {
        if self.jobs.try_send(Job::PushConfig).is_err() {
            self.push_later();
        }
    }

    fn push_later(&mut self) {
        self.push_retry = Some(Instant::now() + self.push_wait);
        self.push_wait = (self.push_wait * 2).min(PUSH_BACKOFF_MAX);
    }

    fn spawn_push(&mut self, cfg: PushConfig) {
        if let Some((task, _, _)) = self.push.take() {
            task.abort();
        }
        let tls = if cfg.url.starts_with("ssl://") || cfg.url.starts_with("mqtts://") {
            match https::tls_config() {
                Ok(t) => Some(t),
                Err(e) => {
                    self.push_state = (NetworkState::Failed, Some(e));
                    self.push_later();
                    self.health();
                    return;
                }
            }
        } else {
            None
        };
        let topics = self.push_topics(&cfg);
        let (more_tx, more_rx) = mpsc::channel(8);
        let up = self.push_tx.clone();
        let ev = self.ev_tx.clone();
        let c = cfg.clone();
        let task = tokio::spawn(async move {
            let began = Instant::now();
            let end = mqtt::session(&c, tls, topics, more_rx, up).await;
            let _ = ev.send(Ev::PushEnded(end, began.elapsed())).await;
        });
        self.push = Some((task, more_tx, cfg));
    }

    /// New devices: their topics on the running session.
    fn resubscribe(&mut self) {
        let Some((_, more, cfg)) = &self.push else { return };
        let topics = self.push_topics(cfg);
        let _ = more.try_send(topics);
    }

    fn push_message(&mut self, m: mqtt::Up) {
        match m {
            mqtt::Up::Connected => {
                self.push_state = (NetworkState::Running, None);
                if std::mem::take(&mut self.push_broken) {
                    // Changes may have been missed while it was down: the list
                    // has every device's values.
                    self.sync(None);
                }
                self.health();
            }
            mqtt::Up::Message(payload) => match Push::parse(&payload) {
                Some(Push::Codes { device, values })
                    if self.devices.get(&device).is_some_and(|d| !d.local_up()) =>
                {
                    self.apply(&device, values, true);
                }
                Some(Push::Codes { .. }) => {}
                Some(Push::Dps { device, values }) => {
                    let Some(d) = self.devices.get(&device) else {
                        return;
                    };
                    if d.local_up() {
                        return;
                    }
                    let codes = cloud::dps_to_codes(&d.known.dps, &values);
                    self.apply(&device, codes, true);
                }
                Some(Push::Online { device, online }) => {
                    if let Some(d) = self.devices.get_mut(&device) {
                        d.cloud_online = online;
                        self.availability(&device);
                    }
                }
                Some(Push::Added { device }) if cloud::valid_id(&device) => {
                    let _ = self.jobs.try_send(Job::Fetch { ids: vec![device] });
                }
                Some(Push::Added { .. }) => {}
                Some(Push::Removed { device }) => {
                    self.remove(&device);
                    self.save();
                    self.health();
                }
                None => {}
            },
        }
    }

    // ------------------------------------------------------------ at home

    fn solicit(&mut self) {
        if !self.opts.solicit || self.last_solicit.is_some_and(|t| t.elapsed() < SOLICIT_EVERY) {
            return;
        }
        self.last_solicit = Some(Instant::now());
        tokio::spawn(async {
            let Ok(s) = tokio::net::UdpSocket::bind("0.0.0.0:0").await else {
                return;
            };
            // The address this machine reaches the network with; nothing is sent to it.
            let ip = match s
                .connect("192.0.2.1:9")
                .await
                .ok()
                .and_then(|_| s.local_addr().ok())
            {
                Some(a) => a.ip().to_string(),
                None => return,
            };
            let Ok(b) = tokio::net::UdpSocket::bind("0.0.0.0:0").await else {
                return;
            };
            let _ = b.set_broadcast(true);
            let _ = b
                .send_to(&frame::devinfo_request(&ip), "255.255.255.255:7000")
                .await;
        });
    }

    fn heard(&mut self, h: local::Heard) {
        let port = self.opts.device_port;
        let Some(d) = self.devices.get_mut(&h.id) else {
            return;
        };
        let version = h
            .version
            .or_else(|| d.known.version.as_deref().and_then(Version::parse));
        if let Some(v) = h.version
            && d.known.version.as_deref() != Some(v.as_str())
        {
            d.known.version = Some(v.as_str().to_owned());
            self.energy_dirty = true;
        }
        let moved = d.ip != Some(h.ip);
        d.ip = Some(h.ip);
        let (due, fails) = match &d.local {
            Local::Unseen => (true, 0),
            Local::Down { retry, fails } => (moved || Instant::now() >= *retry, *fails + 1),
            _ => (false, 0),
        };
        let (Some(version), true) = (version, due) else {
            return;
        };
        let Some(key) = self.secrets.keys.get(&h.id).and_then(LocalKey::bytes) else {
            return;
        };
        let t = local::Target {
            id: h.id.clone(),
            addr: SocketAddr::new(h.ip, port),
            version,
            key,
            dps: d.known.dps.iter().map(|m| m.dp).collect(),
        };
        let (tx, rx) = mpsc::channel(local::QUEUE);
        let task = tokio::spawn(local::run(t, rx, self.local_tx.clone()));
        d.local = Local::Connecting { tx, task, fails };
    }

    fn local_note(&mut self, n: local::Note) {
        match n {
            local::Note::Up { id } => {
                if let Some(d) = self.devices.get_mut(&id)
                    && let Local::Connecting { .. } = &d.local
                {
                    let Local::Connecting { tx, task, .. } = std::mem::replace(&mut d.local, Local::Unseen)
                    else {
                        return;
                    };
                    d.local = Local::Up { tx, task };
                    tracing::info!("{id} is reached at home");
                    self.availability(&id);
                    self.health();
                }
            }
            local::Note::Values { id, values, pushed } => {
                let Some(d) = self.devices.get(&id) else { return };
                let codes = cloud::dps_to_codes(&d.known.dps, &values);
                self.apply(&id, codes, pushed);
            }
            local::Note::Sent { op, result } => self.sent(&op, result, "the device acknowledged it at home"),
            local::Note::Down { id, why, key } => {
                let Some(d) = self.devices.get_mut(&id) else {
                    return;
                };
                // An attempt that never got as far as the device counts;
                // a connection that was up starts the waits again.
                let fails = match &d.local {
                    Local::Connecting { fails, .. } => *fails,
                    _ => 0,
                };
                tracing::info!("{id} at home: {why}");
                d.local = if key {
                    Local::WrongKey
                } else {
                    let wait = LOCAL_RETRY[fails.min(LOCAL_RETRY.len() - 1)];
                    Local::Down {
                        retry: Instant::now() + Duration::from_secs(wait),
                        fails,
                    }
                };
                self.availability(&id);
                self.solicit();
                self.health();
            }
        }
    }

    /// Devices whose retry time has come, with an address heard before.
    fn retry_local(&mut self) {
        let now = Instant::now();
        let due: Vec<(String, IpAddr)> = self
            .devices
            .values()
            .filter_map(|d| match (&d.local, d.ip) {
                (Local::Down { retry, .. }, Some(ip)) if *retry <= now => Some((d.known.id.clone(), ip)),
                _ => None,
            })
            .collect();
        for (id, ip) in due {
            self.heard(local::Heard {
                id,
                ip,
                version: None,
            });
        }
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for p in &self.pending {
            t = t.min(p.until);
        }
        for d in self.devices.values() {
            if let (Local::Down { retry, .. }, Some(_)) = (&d.local, d.ip) {
                t = t.min(*retry);
            }
        }
        if let Some(r) = self.push_retry {
            t = t.min(r);
        }
        if let Some(r) = self.sync_retry {
            t = t.min(r);
        }
        if self.energy_dirty {
            t = t.min(self.energy_saved + ENERGY_SAVE);
        }
        t
    }

    fn timers(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].until <= now {
                let p = self.pending.remove(i);
                let op = match p.sent {
                    Some(via) => Operation::new(&p.op, OpState::Sent)
                        .evidence(format!("{via}; the device did not report the new state in time")),
                    None => Operation::new(&p.op, OpState::Unknown).evidence("no answer before the deadline"),
                };
                self.notifier.operation(op);
            } else {
                i += 1;
            }
        }
        self.retry_local();
        if self.push_retry.is_some_and(|r| r <= now) && self.signed_in() {
            self.push_retry = None;
            self.push_state = (NetworkState::Starting, None);
            self.request_push();
        }
        if self.sync_retry.is_some_and(|r| r <= now) && self.signed_in() {
            self.sync(None);
        }
        if self.energy_dirty && now >= self.energy_saved + ENERGY_SAVE {
            self.save();
        }
    }

    // ------------------------------------------------------------ requests and health

    fn login(&self) -> Login {
        Login {
            url: self.opts.login_url.trim_end_matches('/').to_owned(),
            client_id: self.opts.client_id.clone(),
            schema: self.opts.schema.clone(),
        }
    }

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
            "sign_in" if self.opts.client_id.is_empty() || self.opts.schema.is_empty() => (
                FlowState::Ended,
                Step::error(
                    "Signing in is not available",
                    Some(
                        "Tuya gives each program that signs people in a client id of its own, and this build \
                         of HomeSM has none. Without it the Smart Life app's sign-in cannot be used."
                            .into(),
                    ),
                ),
            ),
            "sign_in" => (FlowState::UserCode, user_code_step(None)),
            "sign_out" if !self.signed_in() => (FlowState::Ended, Step::done("Not signed in", Some("HomeSM is not signed in to Tuya.".into()))),
            "sign_out" => (
                FlowState::Confirm,
                Step::choice(
                    "Sign out of Tuya",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} Tuya devices, with what was set up for them. \
                         They stay in the app.",
                        self.devices.len()
                    )),
                    vec![Choice::new("sign_out", "Sign out")],
                ),
            ),
            other => return Err(RpcError::new(code::INVALID_ARGUMENTS, format!("no set-up flow {other}"))),
        };
        self.flows.insert(id.clone(), Flow { at: now, state });
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(&mut self, flow_id: String, input: Map<String, Value>) -> Result<SetupStep, RpcError> {
        let login = self.login();
        let f = self.flows.get_mut(&flow_id).ok_or_else(|| {
            RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended; start it again",
            )
        })?;
        let step = match &f.state {
            FlowState::UserCode => {
                let code = input
                    .get("user_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if input.is_empty() {
                    // Back from an error.
                    user_code_step(None)
                } else if code.is_empty()
                    || code.len() > 64
                    || !code.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    user_code_step(Some("The user code is letters and digits."))
                } else {
                    f.state = FlowState::Asking {
                        user_code: code.to_owned(),
                        note: None,
                    };
                    self.jobs
                        .try_send(Job::QrToken {
                            flow: flow_id.clone(),
                            login,
                            user_code: code.to_owned(),
                        })
                        .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                    waiting("Asking Tuya for a code", "This takes a few seconds.")
                }
            }
            FlowState::Scan { user_code, token } => {
                let (user_code, token) = (user_code.clone(), token.clone());
                f.state = FlowState::Checking {
                    user_code: user_code.clone(),
                };
                self.jobs
                    .try_send(Job::Scan {
                        flow: flow_id.clone(),
                        login,
                        token,
                        user_code,
                    })
                    .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                waiting("Checking with Tuya", "This takes a few seconds.")
            }
            FlowState::Confirm => {
                if input.get("choice").and_then(Value::as_str) != Some("sign_out") {
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose Sign out"));
                }
                f.state = FlowState::SigningOut;
                self.jobs
                    .try_send(Job::SignOut {
                        flow: flow_id.clone(),
                    })
                    .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                waiting("Signing out", "Telling Tuya.")
            }
            FlowState::Asking { .. } => waiting("Asking Tuya for a code", "This takes a few seconds."),
            FlowState::Checking { .. } => waiting("Checking with Tuya", "This takes a few seconds."),
            FlowState::Reading => waiting("Signed in", "Reading the homes and devices from Tuya."),
            FlowState::SigningOut => waiting("Signing out", "Telling Tuya."),
            FlowState::Ended => {
                // Back from an error, or after the end: from the start.
                f.state = FlowState::UserCode;
                if self.opts.client_id.is_empty() {
                    return Err(RpcError::new(
                        code::NOT_READY,
                        "signing in is not available in this build",
                    ));
                }
                user_code_step(None)
            }
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn health(&mut self) {
        let at_home = self.devices.values().filter(|d| d.local_up()).count();
        let wrong = self
            .devices
            .values()
            .filter(|d| matches!(d.local, Local::WrongKey))
            .count();
        let mut networks = vec![
            Network::new("tuya_cloud", self.cloud_state.0).detail(self.cloud_state.1.clone()),
            Network::new("tuya_push", self.push_state.0).detail(self.push_state.1.clone()),
        ];
        let mut detail = format!("{at_home} of {} devices reached at home", self.devices.len());
        if wrong > 0 {
            detail.push_str(&format!("; {wrong} did not take their local key"));
        }
        networks.push(Network::new("tuya_home", NetworkState::Running).detail(detail));
        let trouble = match (&self.broken, self.cloud_state.0, self.push_state.0) {
            (Some(why), _, _) => Some(format!("{why}; fix or remove the file, then restart the module")),
            (None, NetworkState::Failed, _) => self.cloud_state.1.clone(),
            (None, _, NetworkState::Failed) if self.signed_in() => Some(format!(
                "Tuya's push service: {}",
                self.push_state.1.clone().unwrap_or_default()
            )),
            _ => None,
        };
        let h = match trouble {
            Some(t) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            None if !self.signed_in() => Health::ok()
                .detail("Not signed in: Sign in with the Smart Life app.")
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
                Some(h) = self.heard_rx.recv() => self.heard(h),
                Some(m) = self.push_rx.recv() => self.push_message(m),
                _ = tokio::time::sleep_until(next) => self.timers(),
            }
        }
        self.save();
        for l in self.listeners.drain(..) {
            l.abort();
        }
        if let Some((task, _, _)) = self.push.take() {
            task.abort();
        }
        for d in self.devices.values_mut() {
            stop_local(&mut d.local);
        }
    }

    /// Answers one request; false when the module is to stop.
    fn request(&mut self, r: Request) -> bool {
        match r {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "devices are added in the Smart Life app; they come by themselves",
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
                    "a Tuya device is removed in the Smart Life app; it leaves HomeSM then",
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

fn stop_local(l: &mut Local) {
    if let Local::Connecting { task, .. } | Local::Up { task, .. } = l {
        task.abort();
    }
}

/// Whether two values of a data point are the same: numbers by value.
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b || a.as_str().zip(b.as_str()).is_some_and(|(x, y)| json_same(x, y)),
    }
}

/// Colour texts: the same JSON with spaces or another key order.
fn json_same(a: &str, b: &str) -> bool {
    match (serde_json::from_str::<Value>(a), serde_json::from_str::<Value>(b)) {
        (Ok(x), Ok(y)) if x.is_object() => {
            let (Some(x), Some(y)) = (x.as_object(), y.as_object()) else {
                return false;
            };
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn the_secrets_are_written_only_when_they_changed() {
        let dir = std::env::temp_dir().join(format!("homesm-tuya-save-{}", homesm_base::ids::random(8)));
        let (notifier, _requests, _runner) = homesm_modkit::start(info());
        let mut m = Module::new(dir.clone(), notifier, Options::from_args(&[]));
        let (secrets, devices) = (dir.join(store::SECRETS), dir.join(store::FILE));
        m.secrets.keys.insert("d1".into(), LocalKey::new("k".into()));
        m.save();
        assert_eq!(store::load_secrets(&dir).unwrap(), m.secrets);
        std::fs::remove_file(&secrets).unwrap();
        std::fs::remove_file(&devices).unwrap();
        m.save();
        assert!(devices.exists() && !secrets.exists(), "only what changed");
        m.secrets = Secrets::default();
        m.save();
        assert_eq!(store::load_secrets(&dir).unwrap(), Secrets::default());
        assert!(secrets.exists(), "a sign-out is written");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn options_and_values() {
        let o = Options::from_args(&[
            "--client-id".into(),
            "abc".into(),
            "--schema".into(),
            "s".into(),
            "--broadcast-port".into(),
            "40001".into(),
        ]);
        assert_eq!((o.client_id.as_str(), o.schema.as_str()), ("abc", "s"));
        assert_eq!(o.broadcast_ports, [40001]);
        assert!(!o.solicit);
        let d = Options::from_args(&[]);
        assert_eq!(d.device_port, 6668);
        assert_eq!(d.broadcast_ports, [6666, 6667, 7000]);
        assert!(same(&json!(5), &json!(5.0)));
        assert!(same(
            &json!(r#"{"h":1,"s":2,"v":3}"#),
            &json!(r#"{"v":3, "s":2, "h":1}"#)
        ));
        assert!(!same(&json!("a"), &json!("b")));
    }
}
