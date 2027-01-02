//! homesm-homeconnect: the Home Connect module (id `homeconnect`):
//! Bosch, Siemens, Neff, Gaggenau and Thermador appliances through Home
//! Connect's cloud (`docs/modules/homeconnect.md`).
//!
//! The person signs in on Home Connect's own page with the device flow
//! (RFC 8628): the module shows a code and a link, the person enters the
//! code there, and Next asks Home Connect once whether they did. Home
//! Connect's API then lists the appliances, their status, settings and
//! programs (`api.rs`), and its event stream pushes every change
//! (`sse.rs`); nothing is polled. What an appliance is in HomeSM is worked
//! out in `model.rs`; what is kept, in `store.rs`.

mod api;
#[cfg(test)]
mod broken_tests;
mod model;
mod sse;
mod store;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::{Client, Streaming};
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{DeviceAnswer, DeviceCode, TokenError, Tokens};
use homesm_protocol::{
    Availability, Choice, CommandParams, Health, HealthState, ModuleInfo, Network, NetworkState, OpState,
    Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Map, Value as Json, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::api::{Api, ApiError, Item, Listed, Registration};
use crate::model::Live;
use crate::store::{Known, Program, Secrets, Store};

/// What the project registered with Home Connect: a client id for the
/// device flow and its secret, given when HomeSM is built; the same variables at
/// run time take precedence. Without a client id, signing in is not
/// offered.
const CLIENT_ID: Option<&str> = option_env!("HOMESM_HOMECONNECT_CLIENT_ID");
const CLIENT_SECRET: Option<&str> = option_env!("HOMESM_HOMECONNECT_CLIENT_SECRET");

/// Appliances at most.
pub const MAX_APPLIANCES: usize = 50;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Jobs waiting for the worker, at most.
const JOBS: usize = 32;
/// Notes from the worker and the event stream waiting, at most.
const EVENTS: usize = 256;
/// The longest a command waits for the appliance to report its new state.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// An appliance is read in full at most this often in an hour.
const READS_PER_HOUR: usize = 8;
/// The programs and commands an appliance offers are asked again after this
/// long.
const DETAILS_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
/// Waits before the event stream is opened again: 10 s doubling to an hour,
/// from 10 s after a stream that lasted five minutes.
const STREAM_RETRY: Duration = Duration::from_secs(10);
const STREAM_RETRY_MAX: Duration = Duration::from_secs(3600);
const STREAM_STEADY: Duration = Duration::from_secs(300);
/// Home Connect sends a keep-alive every 55 s: this long without anything
/// heard ends the stream.
const STREAM_SILENCE: Duration = Duration::from_secs(120);
/// Waits before a failed device list or renewal is tried again.
const RETRY: [u64; 4] = [60, 300, 900, 3600];
/// An end that moves by less than this is not sent again.
const ENDS_AT_STEP_MS: i64 = 60_000;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("homeconnect", "Home Connect", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with Home Connect").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of Home Connect"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&[
            "Home Connect",
            "Bosch",
            "Siemens",
            "Neff",
            "Gaggenau",
            "Thermador",
            "Balay",
            "Constructa",
            "Pitsos",
            "Profilo",
        ])
}

/// Where the module reaches Home Connect: the defaults, or what the tests
/// give.
#[derive(Debug, Clone)]
pub struct Options {
    pub api_url: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub stream_retry: Duration,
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
            api_url: arg("--api-url").unwrap_or_else(|| api::API_URL.to_owned()),
            client_id: arg("--client-id")
                .or_else(|| homesm_oauth::setting("HOMESM_HOMECONNECT_CLIENT_ID", CLIENT_ID))
                .unwrap_or_default(),
            client_secret: arg("--client-secret")
                .or_else(|| homesm_oauth::setting("HOMESM_HOMECONNECT_CLIENT_SECRET", CLIENT_SECRET)),
            stream_retry: arg("--stream-retry-ms")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(STREAM_RETRY),
        }
    }
    fn registration(&self) -> Registration {
        Registration {
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.clone().map(Secret::new),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("homeconnect");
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

/// Work for Home Connect, one request at a time, in the order asked.
enum Job {
    DeviceStart {
        flow: String,
    },
    DeviceAsk {
        flow: String,
        code: Box<DeviceCode>,
    },
    Use(Box<Tokens>, i64),
    Sync {
        flow: Option<String>,
        only: Option<Vec<String>>,
        known: HashMap<String, Known>,
    },
    Renew,
    OpenStream,
    Start {
        op: String,
        id: String,
        program: String,
        until: Instant,
    },
    Stop {
        op: String,
        id: String,
        until: Instant,
    },
    Command {
        op: String,
        id: String,
        key: String,
        until: Instant,
    },
    Set {
        op: String,
        id: String,
        key: String,
        value: Json,
        until: Instant,
    },
    Forget,
}

/// What Home Connect said of one appliance.
#[derive(Debug, Default)]
struct Detail {
    status: Vec<Item>,
    settings: Option<Vec<Item>>,
    programs: Option<Vec<Program>>,
    active: Option<Option<(String, Vec<Item>)>>,
    selected: Option<Option<String>>,
    commands: Option<Vec<String>>,
    power_off: Option<String>,
}

struct Synced {
    listed: Vec<Listed>,
    details: HashMap<String, Detail>,
    /// Only these were asked about.
    only: Option<Vec<String>>,
}

enum Ev {
    Code {
        flow: String,
        result: Result<Box<DeviceCode>, TokenError>,
    },
    Answer {
        flow: String,
        code: Box<DeviceCode>,
        result: Result<DeviceAnswer, TokenError>,
    },
    Synced {
        flow: Option<String>,
        result: Result<Box<Synced>, ApiError>,
    },
    Done {
        op: String,
        result: Result<(), ApiError>,
    },
    Tokens(Box<Tokens>, i64),
    Renewed(Result<(), ApiError>),
    Opened(Result<Box<Streaming>, ApiError>),
    Message(sse::Message),
    StreamEnded(String),
}

async fn worker(opts: Options, mut jobs: mpsc::Receiver<Job>, ev: mpsc::Sender<Ev>) {
    let reg = opts.registration();
    let mut api: Option<Api> = None;
    let none = || ApiError::SignedOut("Not signed in to Home Connect.".into());
    let late = || ApiError::Failed("the deadline passed before the command could be sent".into());
    while let Some(job) = jobs.recv().await {
        let client = Client::new(Vec::new());
        let out = match job {
            Job::DeviceStart { flow } => Some(Ev::Code {
                flow,
                result: api::device_start(&client, &opts.api_url, &reg)
                    .await
                    .map(Box::new),
            }),
            Job::DeviceAsk { flow, code } => {
                let result = api::device_ask(&client, &opts.api_url, &reg, &code).await;
                Some(Ev::Answer { flow, code, result })
            }
            Job::Use(t, issued) => {
                api = Some(Api::new(opts.api_url.clone(), reg.clone(), *t, issued));
                None
            }
            Job::Sync { flow, only, known } => {
                let result = match api.as_mut() {
                    Some(a) => sync(a, &client, only, &known).await.map(Box::new),
                    None => Err(none()),
                };
                Some(Ev::Synced { flow, result })
            }
            Job::Renew => Some(Ev::Renewed(match api.as_mut() {
                Some(a) => a.renew(&client).await,
                None => Err(none()),
            })),
            Job::OpenStream => Some(Ev::Opened(match api.as_mut() {
                Some(a) => a.events(&client).await.map(Box::new),
                None => Err(none()),
            })),
            Job::Start {
                op,
                id,
                program,
                until,
            } => {
                let result = match api.as_mut() {
                    _ if Instant::now() > until => Err(late()),
                    Some(a) => a.start(&client, &id, &program).await,
                    None => Err(none()),
                };
                Some(Ev::Done { op, result })
            }
            Job::Stop { op, id, until } => {
                let result = match api.as_mut() {
                    _ if Instant::now() > until => Err(late()),
                    Some(a) => a.stop(&client, &id).await,
                    None => Err(none()),
                };
                Some(Ev::Done { op, result })
            }
            Job::Command { op, id, key, until } => {
                let result = match api.as_mut() {
                    _ if Instant::now() > until => Err(late()),
                    Some(a) => a.command(&client, &id, &key).await,
                    None => Err(none()),
                };
                Some(Ev::Done { op, result })
            }
            Job::Set {
                op,
                id,
                key,
                value,
                until,
            } => {
                let result = match api.as_mut() {
                    _ if Instant::now() > until => Err(late()),
                    Some(a) => a.set(&client, &id, &key, value).await,
                    None => Err(none()),
                };
                Some(Ev::Done { op, result })
            }
            Job::Forget => {
                api = None;
                None
            }
        };
        if let Some(a) = api.as_mut()
            && a.renewed
        {
            a.renewed = false;
            let _ = ev.send(Ev::Tokens(Box::new(a.tokens.clone()), a.issued_at)).await;
        }
        if let Some(e) = out
            && ev.send(e).await.is_err()
        {
            return;
        }
    }
}

/// Lists the appliances and reads each connected one (or only those asked
/// about): its status, settings, programs, the program running and the one
/// chosen; its commands and how it turns off when not known yet or a week
/// old. An appliance that cannot be read now (409: off, a door open) keeps
/// what was read before.
async fn sync(
    a: &mut Api,
    client: &Client,
    only: Option<Vec<String>>,
    known: &HashMap<String, Known>,
) -> Result<Synced, ApiError> {
    let listed: Vec<Listed> = a
        .appliances(client)
        .await?
        .into_iter()
        .take(MAX_APPLIANCES)
        .collect();
    let now = homesm_base::time::now_ms();
    let mut details = HashMap::new();
    for l in &listed {
        if !l.connected || only.as_ref().is_some_and(|o| !o.contains(&l.id)) {
            continue;
        }
        let k = known.get(&l.id);
        let mut d = Detail::default();
        match a.status(client, &l.id).await {
            Ok(s) => d.status = s,
            Err(ApiError::Refused { .. }) => continue,
            Err(e) => return Err(e),
        }
        d.settings = match a.settings(client, &l.id).await {
            Ok(s) => Some(s),
            Err(ApiError::Refused { .. }) => None,
            Err(e) => return Err(e),
        };
        if model::has_programs(&l.kind) {
            d.programs = a.programs(client, &l.id).await?;
            d.active = Some(a.active(client, &l.id).await?);
            d.selected = Some(a.selected(client, &l.id).await?);
            if k.is_none_or(|k| now - k.read_at > DETAILS_TTL_MS || k.commands.is_empty()) {
                d.commands = Some(a.commands(client, &l.id).await?);
            }
        }
        let has_power = d
            .settings
            .as_ref()
            .is_some_and(|s| s.iter().any(|i| i.key == model::POWER));
        if has_power && k.and_then(|k| k.power_off.as_ref()).is_none() {
            d.power_off = Some(a.power_off(client, &l.id).await?);
        }
        details.insert(l.id.clone(), d);
    }
    Ok(Synced {
        listed,
        details,
        only,
    })
}

/// Reads the event stream until it ends, and says why.
async fn read_stream(mut s: Streaming, ev: mpsc::Sender<Ev>) {
    let mut reader = sse::Reader::default();
    let why = loop {
        match tokio::time::timeout(STREAM_SILENCE, s.next()).await {
            Err(_) => break format!("nothing heard for {} s", STREAM_SILENCE.as_secs()),
            Ok(None) => break "Home Connect closed the event stream".to_owned(),
            Ok(Some(Err(e))) => break e,
            Ok(Some(Ok(chunk))) => {
                let mut out = Vec::new();
                if let Err(e) = reader.push(&chunk, &mut out) {
                    break e;
                }
                for m in out {
                    if m.event != "KEEP-ALIVE" && ev.send(Ev::Message(m)).await.is_err() {
                        return;
                    }
                }
            }
        }
    };
    let _ = ev.send(Ev::StreamEnded(why)).await;
}

// ---------------------------------------------------------------- the module

struct App {
    known: Known,
    live: Live,
    availability: Availability,
    /// The parts last announced.
    announced: Option<Vec<homesm_protocol::Part>>,
    /// The name the person gave in the app, sent once when it first appears.
    name: Option<String>,
    sent: HashMap<(&'static str, &'static str, &'static str), Data>,
    /// When it was read in full, in the last hour.
    reads: VecDeque<Instant>,
}

enum Expect {
    /// The program's state is one of these.
    State(&'static [&'static str]),
    /// A value is this.
    Value(&'static str, &'static str, &'static str, Data),
}

struct Pending {
    device: String,
    expect: Expect,
    until: Instant,
    accepted: bool,
}

enum FlowState {
    /// Asking for a code; `note` goes on the next code step.
    Asking {
        note: Option<String>,
    },
    Code(Box<DeviceCode>),
    Checking,
    Reading,
    Confirm,
    Ended,
}

struct Flow {
    state: FlowState,
    at: Instant,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    secrets: Secrets,
    store: Store,
    broken: Option<String>,
    apps: BTreeMap<String, App>,
    jobs: mpsc::Sender<Job>,
    ev_tx: mpsc::Sender<Ev>,
    ev_rx: mpsc::Receiver<Ev>,
    flows: HashMap<String, Flow>,
    pending: HashMap<String, Pending>,
    stream: Option<(JoinHandle<()>, Instant)>,
    stream_wanted: bool,
    stream_retry: Option<Instant>,
    stream_backoff: Duration,
    stream_broken: bool,
    stream_state: (NetworkState, Option<String>),
    cloud_state: (NetworkState, Option<String>),
    /// Why the person must sign in again.
    refused: Option<String>,
    renew_at: Option<Instant>,
    renew_fails: usize,
    sync_retry: Option<(Instant, usize)>,
    syncing: bool,
    last_health: Option<Health>,
}

fn in_ms(ms: i64) -> Instant {
    Instant::now() + Duration::from_millis(ms.max(0) as u64)
}

fn waiting(title: &str, text: &str) -> Step {
    Step::progress(title, Some(text.into()), 50.0)
}

fn empty_form() -> Json {
    json!({"type": "object", "properties": {}})
}

fn code_step(code: &DeviceCode, note: Option<&str>) -> Step {
    let url = code
        .verification_uri_complete
        .clone()
        .unwrap_or_else(|| code.verification_uri.clone());
    let mut text = format!(
        "Open Home Connect's page and sign in with the account of the Home Connect app. Enter the code {} \
         where the page asks for it, and allow HomeSM to see and control your appliances. Then choose Next here. \
         The code lasts {} minutes.",
        code.user_code,
        ((code.expires_at - homesm_base::time::now_ms()).max(60_000) / 60_000)
    );
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    let mut step = Step::form("Sign in with Home Connect", Some(text), empty_form())
        .with_link(url.clone(), "Open Home Connect's sign-in page");
    if url.len() <= homesm_protocol::MAX_QR_TEXT {
        step = step.with_qr(url, "Scan it to open the page on a phone");
    }
    step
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
        tokio::spawn(worker(opts.clone(), jobs_rx, ev_tx.clone()));
        let stream_backoff = opts.stream_retry;
        Module {
            notifier,
            dir,
            opts,
            secrets,
            store,
            broken,
            apps: BTreeMap::new(),
            jobs,
            ev_tx,
            ev_rx,
            flows: HashMap::new(),
            pending: HashMap::new(),
            stream: None,
            stream_wanted: false,
            stream_retry: None,
            stream_backoff,
            stream_broken: false,
            stream_state: (NetworkState::Stopped, Some("Not signed in".into())),
            cloud_state: (NetworkState::Stopped, Some("Not signed in".into())),
            refused: None,
            renew_at: None,
            renew_fails: 0,
            sync_retry: None,
            syncing: false,
            last_health: None,
        }
    }

    fn signed_in(&self) -> bool {
        self.secrets.tokens.is_some()
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for k in self.store.appliances.clone() {
            let id = k.id.clone();
            self.apps.insert(
                id.clone(),
                App {
                    known: k,
                    live: Live::default(),
                    availability: Availability::Unknown,
                    announced: None,
                    name: None,
                    sent: HashMap::new(),
                    reads: VecDeque::new(),
                },
            );
            self.announce(&id);
        }
        if let Some(t) = self.secrets.tokens.clone() {
            self.use_tokens(t, self.secrets.issued_at);
            self.request_sync(None, None);
        }
        tracing::info!("{} appliances", self.apps.len());
        self.health();
    }

    fn use_tokens(&mut self, t: Tokens, issued: i64) {
        let renew = t.renew_at(issued);
        let _ = self.jobs.try_send(Job::Use(Box::new(t), issued));
        self.renew_at = Some(in_ms(renew - homesm_base::time::now_ms()));
        self.cloud_state = (NetworkState::Starting, None);
        self.stream_wanted = true;
        if self.stream.is_none() && self.stream_retry.is_none() {
            self.open_stream();
        }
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

    fn keep_known(&mut self) {
        self.store.appliances = self.apps.values().map(|a| a.known.clone()).collect();
        self.save();
    }

    // ------------------------------------------------------------ devices

    fn announce(&mut self, id: &str) {
        let Some(a) = self.apps.get_mut(id) else { return };
        let Some(d) = model::device(&a.known, a.availability, a.name.take()) else {
            if a.announced.take().is_some() {
                self.notifier.removed(id);
            }
            return;
        };
        if a.announced.as_ref() != Some(&d.parts) || d.suggested_name.is_some() {
            a.announced = Some(d.parts.clone());
            self.notifier.device(d);
        }
    }

    fn set_availability(&mut self, id: &str, av: Availability) {
        if let Some(a) = self.apps.get_mut(id)
            && a.availability != av
        {
            a.availability = av;
            if a.announced.is_some() {
                self.notifier.availability(id, av);
            }
        }
    }

    /// Sends the values that changed, and settles the commands they confirm.
    fn publish(&mut self, id: &str) {
        let Some(a) = self.apps.get_mut(id) else { return };
        if a.announced.is_none() {
            return;
        }
        for (part, cap, value, data) in model::values(&a.known, &a.live) {
            let key = (part, cap, value);
            let same = match (a.sent.get(&key), &data) {
                (Some(Data::Text(old)), Data::Text(new)) if value == "ends_at" => {
                    match (
                        homesm_base::time::parse_rfc3339(old),
                        homesm_base::time::parse_rfc3339(new),
                    ) {
                        (Some(x), Some(y)) => (x - y).abs() < ENDS_AT_STEP_MS,
                        _ => old == new,
                    }
                }
                (Some(old), new) => old == new,
                (None, _) => false,
            };
            if !same {
                self.notifier.value(id, part, cap, value, data.clone());
                a.sent.insert(key, data);
            }
        }
        self.settle(id);
    }

    fn settle(&mut self, id: &str) {
        let Some(a) = self.apps.get(id) else { return };
        let values = model::values(&a.known, &a.live);
        let state = model::op_state(&a.live);
        let met: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| p.device == id)
            .filter(|(_, p)| match &p.expect {
                Expect::State(s) => s.contains(&state),
                Expect::Value(part, cap, value, want) => values
                    .iter()
                    .any(|v| v.0 == *part && v.1 == *cap && v.2 == *value && v.3 == *want),
            })
            .map(|(op, _)| op.clone())
            .collect();
        for op in met {
            self.pending.remove(&op);
            self.notifier.operation(
                Operation::new(&op, OpState::Confirmed)
                    .evidence("the appliance reported the new state through Home Connect".to_owned()),
            );
        }
    }

    fn apply_items(&mut self, id: &str, items: &[Item]) {
        let now = homesm_base::time::now_ms();
        if let Some(a) = self.apps.get_mut(id) {
            for i in items {
                a.live.set(&i.key, i.value.clone(), i.unit.clone(), now);
            }
        }
    }

    fn synced(&mut self, s: Synced) {
        let full = s.only.is_none();
        let now = homesm_base::time::now_ms();
        let listed: Vec<String> = s.listed.iter().map(|l| l.id.clone()).collect();
        let mut details = s.details;
        for l in s.listed {
            if s.only.as_ref().is_some_and(|o| !o.contains(&l.id)) {
                continue;
            }
            let new = !self.apps.contains_key(&l.id);
            let a = self.apps.entry(l.id.clone()).or_insert_with(|| App {
                known: Known {
                    id: l.id.clone(),
                    kind: l.kind.clone(),
                    brand: String::new(),
                    vib: String::new(),
                    enumber: String::new(),
                    programs: Vec::new(),
                    commands: Vec::new(),
                    settings: Vec::new(),
                    status: Vec::new(),
                    power_off: None,
                    read_at: 0,
                },
                live: Live::default(),
                availability: Availability::Unknown,
                announced: None,
                name: None,
                sent: HashMap::new(),
                reads: VecDeque::new(),
            });
            if new && !l.name.is_empty() {
                a.name = Some(l.name.clone());
            }
            a.known.kind = l.kind.clone();
            a.known.brand = l.brand.clone();
            a.known.vib = l.vib.clone();
            a.known.enumber = l.enumber.clone();
            a.live.connected = l.connected;
            if let Some(d) = details.remove(&l.id) {
                a.known.status = d.status.iter().map(|i| i.key.clone()).collect();
                for i in &d.status {
                    a.live.set(&i.key, i.value.clone(), i.unit.clone(), now);
                }
                if let Some(st) = &d.settings {
                    a.known.settings = st.iter().map(|i| i.key.clone()).collect();
                    for i in st {
                        a.live.set(&i.key, i.value.clone(), i.unit.clone(), now);
                    }
                }
                if let Some(p) = d.programs {
                    a.known.programs = p;
                }
                if let Some(c) = d.commands {
                    a.known.commands = c;
                    a.known.read_at = now;
                }
                if d.power_off.is_some() {
                    a.known.power_off = d.power_off;
                }
                if let Some(active) = d.active {
                    match active {
                        Some((key, options)) => {
                            a.live.set(model::ACTIVE, Json::String(key), None, now);
                            for i in options {
                                a.live.set(&i.key, i.value, i.unit, now);
                            }
                        }
                        None => a.live.set(model::ACTIVE, Json::Null, None, now),
                    }
                }
                if let Some(sel) = d.selected {
                    a.live
                        .set(model::SELECTED, sel.map_or(Json::Null, Json::String), None, now);
                }
            }
            let av = if l.connected {
                Availability::Online
            } else {
                Availability::Offline
            };
            a.availability = av;
            self.announce(&l.id);
            self.notifier.availability(&l.id, av);
            self.publish(&l.id);
        }
        if full {
            let gone: Vec<String> = self
                .apps
                .keys()
                .filter(|k| !listed.contains(k))
                .cloned()
                .collect();
            for id in gone {
                self.remove_app(&id);
            }
        }
        self.keep_known();
    }

    fn remove_app(&mut self, id: &str) {
        if let Some(a) = self.apps.remove(id)
            && a.announced.is_some()
        {
            self.notifier.removed(id);
        }
    }

    /// Asks for the appliances again: all of them, or only these, each at
    /// most [`READS_PER_HOUR`] times an hour.
    fn request_sync(&mut self, flow: Option<String>, only: Option<Vec<String>>) {
        let now = Instant::now();
        let only = only.map(|ids| {
            ids.into_iter()
                .filter(|id| {
                    let Some(a) = self.apps.get_mut(id) else {
                        return true;
                    };
                    while a
                        .reads
                        .front()
                        .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(3600))
                    {
                        a.reads.pop_front();
                    }
                    if a.reads.len() >= READS_PER_HOUR {
                        return false;
                    }
                    a.reads.push_back(now);
                    true
                })
                .collect::<Vec<_>>()
        });
        if only.as_ref().is_some_and(Vec::is_empty) && flow.is_none() {
            return;
        }
        let known = self
            .apps
            .iter()
            .map(|(k, a)| (k.clone(), a.known.clone()))
            .collect();
        if self.jobs.try_send(Job::Sync { flow, only, known }).is_ok() {
            self.syncing = true;
        }
    }

    // ------------------------------------------------------------ the stream

    fn open_stream(&mut self) {
        if self.stream.is_some() || !self.signed_in() || self.refused.is_some() {
            return;
        }
        self.stream_retry = None;
        self.stream_state = (NetworkState::Starting, None);
        let _ = self.jobs.try_send(Job::OpenStream);
    }

    fn stream_failed(&mut self, why: String, wait: Option<Duration>) {
        let wait = wait.unwrap_or(self.stream_backoff);
        self.stream_backoff = (self.stream_backoff * 2).min(STREAM_RETRY_MAX);
        self.stream_retry = Some(Instant::now() + wait);
        self.stream_broken = true;
        self.stream_state = (
            NetworkState::Failed,
            Some(format!("{why}; opened again in {} s", wait.as_secs().max(1))),
        );
        tracing::info!("the event stream: {why}");
    }

    fn message(&mut self, m: sse::Message) {
        let id = m.id.clone();
        let data: Json = serde_json::from_str(&m.data).unwrap_or(Json::Null);
        let items: Vec<Item> = data
            .get("items")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|i| {
                        Some(Item {
                            key: i.get("key")?.as_str()?.to_owned(),
                            value: i.get("value").cloned().unwrap_or(Json::Null),
                            unit: i.get("unit").and_then(Json::as_str).map(str::to_owned),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        match m.event.as_str() {
            "STATUS" | "NOTIFY" => {
                if !self.apps.contains_key(&id) {
                    return;
                }
                // A new program run starts without the last one's progress.
                if items.iter().any(|i| i.key == model::ACTIVE)
                    && let Some(a) = self.apps.get_mut(&id)
                {
                    a.live.items.remove(model::REMAINING);
                    a.live.items.remove(model::PROGRESS);
                }
                let mut learned = false;
                if let Some(a) = self.apps.get_mut(&id) {
                    for i in &items {
                        let list = if i.key.contains(".Status.") {
                            &mut a.known.status
                        } else if i.key.contains(".Setting.") {
                            &mut a.known.settings
                        } else {
                            continue;
                        };
                        if !list.contains(&i.key) {
                            list.push(i.key.clone());
                            learned = true;
                        }
                    }
                }
                self.apply_items(&id, &items);
                if learned {
                    self.announce(&id);
                    self.keep_known();
                }
                self.publish(&id);
            }
            "EVENT" => {
                for i in items {
                    if i.value.as_str() != Some(model::PRESENT) || !self.apps.contains_key(&id) {
                        continue;
                    }
                    if i.key == model::FINISHED {
                        self.notifier
                            .event(&id, "main", "operational_state", "finished", None);
                    } else if let Some(text) = model::alert(&i.key) {
                        let data = BTreeMap::from([("text".to_owned(), Data::Text(text.to_owned()))]);
                        self.notifier
                            .event(&id, "main", "operational_state", "alert", Some(data));
                    }
                }
            }
            "CONNECTED" => {
                if let Some(a) = self.apps.get_mut(&id) {
                    a.live.connected = true;
                }
                self.set_availability(&id, Availability::Online);
                // What it did while away is read again.
                self.request_sync(None, Some(vec![id]));
            }
            "DISCONNECTED" => {
                if let Some(a) = self.apps.get_mut(&id) {
                    a.live.connected = false;
                }
                self.set_availability(&id, Availability::Offline);
            }
            "PAIRED" if !id.is_empty() => self.request_sync(None, Some(vec![id])),
            "DEPAIRED" => {
                self.remove_app(&id);
                self.keep_known();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ events

    fn event(&mut self, e: Ev) {
        match e {
            Ev::Code { flow, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let note = match &f.state {
                    FlowState::Asking { note } => note.clone(),
                    _ => None,
                };
                let step = match result {
                    Ok(c) => {
                        let s = code_step(&c, note.as_deref());
                        f.state = FlowState::Code(c);
                        s
                    }
                    Err(e) => {
                        f.state = FlowState::Ended;
                        Step::error("Home Connect gave no code", Some(e.to_string()))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Ev::Answer { flow, code, result } => {
                let Some(f) = self.flows.get_mut(&flow) else {
                    return;
                };
                let step = match result {
                    Ok(DeviceAnswer::Pending | DeviceAnswer::SlowDown) => {
                        let s = code_step(
                            &code,
                            Some(
                                "Home Connect has not seen the code entered yet. Enter it on the page, then choose Next again.",
                            ),
                        );
                        f.state = FlowState::Code(code);
                        s
                    }
                    Ok(DeviceAnswer::Expired) => {
                        f.state = FlowState::Asking {
                            note: Some("The code ran out; here is a new one.".into()),
                        };
                        let _ = self.jobs.try_send(Job::DeviceStart { flow: flow.clone() });
                        return;
                    }
                    Ok(DeviceAnswer::Denied) => {
                        f.state = FlowState::Ended;
                        Step::error(
                            "Not allowed",
                            Some("Home Connect says access was not allowed. Start again and allow HomeSM on the page.".into()),
                        )
                    }
                    Ok(DeviceAnswer::Done(t)) => {
                        f.state = FlowState::Reading;
                        let now = homesm_base::time::now_ms();
                        self.secrets.tokens = Some(t.clone());
                        self.secrets.issued_at = now;
                        self.save_secrets();
                        self.refused = None;
                        self.use_tokens(t, now);
                        self.request_sync(Some(flow), None);
                        self.health();
                        return;
                    }
                    Err(e) => {
                        f.state = FlowState::Ended;
                        Step::error("Signing in did not work", Some(e.to_string()))
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Ev::Synced { flow, result } => {
                self.syncing = false;
                match result {
                    Ok(s) => {
                        self.cloud_state = (NetworkState::Running, None);
                        self.sync_retry = None;
                        self.synced(*s);
                        if let Some(flow) = flow
                            && let Some(f) = self.flows.get_mut(&flow)
                        {
                            f.state = FlowState::Ended;
                            let n = self.apps.values().filter(|a| a.announced.is_some()).count();
                            let text = match n {
                                0 => "No appliances were found in the Home Connect account. Add them in the Home Connect app; they come by themselves.".to_owned(),
                                1 => "One appliance was found. Appliances added in the Home Connect app later come by themselves.".to_owned(),
                                n => format!("{n} appliances were found. Appliances added in the Home Connect app later come by themselves."),
                            };
                            self.notifier.setup_updated(SetupStep::new(
                                flow,
                                Step::done("Signed in to Home Connect", Some(text)),
                            ));
                        }
                    }
                    Err(e) => {
                        let tries = self.sync_retry.map_or(0, |(_, n)| n);
                        let wait = RETRY[tries.min(RETRY.len() - 1)];
                        self.sync_retry = Some((Instant::now() + Duration::from_secs(wait), tries + 1));
                        self.cloud_failed(&e, wait);
                        if let Some(flow) = flow
                            && let Some(f) = self.flows.get_mut(&flow)
                        {
                            f.state = FlowState::Ended;
                            self.notifier.setup_updated(SetupStep::new(
                                flow,
                                Step::error(
                                    "Signed in, but the appliances could not be read",
                                    Some(e.to_string()),
                                ),
                            ));
                        }
                    }
                }
            }
            Ev::Done { op, result } => match result {
                Ok(()) => {
                    if let Some(p) = self.pending.get_mut(&op) {
                        p.accepted = true;
                    }
                }
                Err(e) => {
                    if self.pending.remove(&op).is_some() {
                        self.notifier
                            .operation(Operation::new(&op, OpState::Failed).error(e.to_string()));
                    }
                    if let ApiError::SignedOut(why) = e {
                        self.signed_out(why);
                    }
                }
            },
            Ev::Tokens(t, issued) => {
                self.secrets.tokens = Some(*t.clone());
                self.secrets.issued_at = issued;
                self.save_secrets();
                self.renew_at = Some(in_ms(t.renew_at(issued) - homesm_base::time::now_ms()));
            }
            Ev::Renewed(r) => match r {
                Ok(()) => self.renew_fails = 0,
                Err(ApiError::SignedOut(why)) => self.signed_out(why),
                Err(e) => {
                    let wait = RETRY[self.renew_fails.min(RETRY.len() - 1)];
                    self.renew_fails += 1;
                    self.renew_at = Some(Instant::now() + Duration::from_secs(wait));
                    self.cloud_failed(&e, wait);
                }
            },
            Ev::Opened(r) => match r {
                Ok(s) => {
                    let task = tokio::spawn(read_stream(*s, self.ev_tx.clone()));
                    self.stream = Some((task, Instant::now()));
                    self.stream_state = (NetworkState::Running, None);
                    if self.stream_broken {
                        // Changes may have been missed while it was closed.
                        self.stream_broken = false;
                        let ids: Vec<String> = self.apps.keys().cloned().collect();
                        self.request_sync(None, Some(ids));
                    }
                }
                Err(ApiError::SignedOut(why)) => {
                    // The token may have ended: renew it, then open again.
                    let _ = self.jobs.try_send(Job::Renew);
                    self.stream_failed(why, Some(Duration::from_secs(5)));
                }
                Err(ApiError::Limited { wait_ms, text }) => {
                    self.stream_failed(text, Some(Duration::from_millis(wait_ms.max(1000) as u64)))
                }
                Err(e) => self.stream_failed(e.to_string(), None),
            },
            Ev::Message(m) => self.message(m),
            Ev::StreamEnded(why) => {
                if let Some((_, since)) = self.stream.take() {
                    if since.elapsed() >= STREAM_STEADY {
                        self.stream_backoff = self.opts.stream_retry;
                    }
                    if self.stream_wanted {
                        self.stream_failed(why, None);
                    }
                }
            }
        }
        self.health();
    }

    fn cloud_failed(&mut self, e: &ApiError, wait_s: u64) {
        match e {
            ApiError::SignedOut(why) => self.signed_out(why.clone()),
            e => {
                self.cloud_state = (
                    NetworkState::Failed,
                    Some(format!("{e}; tried again in {} minutes", (wait_s / 60).max(1))),
                );
            }
        }
    }

    /// Home Connect refused the sign-in: the person signs in again.
    fn signed_out(&mut self, why: String) {
        tracing::warn!("Home Connect refused the sign-in: {why}");
        self.refused = Some(why);
        self.renew_at = None;
        self.stream_wanted = false;
        self.stream_retry = None;
        if let Some((task, _)) = self.stream.take() {
            task.abort();
        }
        self.stream_state = (NetworkState::Stopped, Some("Signed out".into()));
        self.cloud_state = (
            NetworkState::Failed,
            Some("Home Connect refused the sign-in".into()),
        );
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let Some(a) = self.apps.get(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no appliance {}", p.device),
            ));
        };
        if a.announced.is_none() {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no appliance {}", p.device),
            ));
        }
        if !self.signed_in() || self.refused.is_some() {
            return Err(RpcError::new(code::NOT_READY, "not signed in to Home Connect"));
        }
        if self.pending.len() >= homesm_protocol::MAX_COMMANDS {
            return Err(RpcError::new(
                code::BUSY,
                "too many commands are waiting for their outcome",
            ));
        }
        let parts = model::parts(&a.known);
        let has = |part: &str, cap: &str| {
            parts
                .iter()
                .any(|x| x.part == part && x.capabilities.iter().any(|c| c.capability == cap))
        };
        if !has(&p.part, &p.capability) {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the appliance has no {} on {}", p.capability, p.part),
            ));
        }
        let until = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the appliance does not take {}", p.command),
            )
        };
        let id = p.device.clone();
        let op = p.op.clone();
        let (job, expect) = match (p.capability.as_str(), p.command.as_str()) {
            ("operational_state", "start") => {
                let program = match p.args.get("program") {
                    Some(Data::Text(n)) => Some(model::program_key(&a.known, n).ok_or_else(|| {
                        RpcError::new(
                            code::INVALID_ARGUMENTS,
                            format!("the appliance has no program {n}"),
                        )
                    })?),
                    Some(_) => {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            "program is a program's name",
                        ));
                    }
                    None => None,
                };
                if p.args.keys().any(|k| k != "program") {
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "start takes only program"));
                }
                let program = program.or_else(|| {
                    a.live
                        .get(model::SELECTED)
                        .and_then(Json::as_str)
                        .map(str::to_owned)
                });
                let fail = |why: &str| {
                    self.notifier
                        .operation(Operation::new(&op, OpState::Failed).error(why.to_owned()));
                };
                if a.live.get(model::REMOTE_START).and_then(Json::as_bool) == Some(false) {
                    fail(
                        "Remote start is off on the appliance: turn it on there first, as Home Connect allows a start from afar only then",
                    );
                    return Ok(());
                }
                let Some(program) = program else {
                    fail("No program is chosen on the appliance: name one");
                    return Ok(());
                };
                (
                    Job::Start {
                        op: op.clone(),
                        id: id.clone(),
                        program,
                        until,
                    },
                    Expect::State(&["running", "delayed"]),
                )
            }
            ("operational_state", c @ ("pause" | "resume")) => {
                if !a.known.commands.iter().any(|k| k == model::PAUSE) {
                    return Err(unsupported());
                }
                let (key, want): (&str, &'static [&'static str]) = if c == "pause" {
                    (model::PAUSE, &["paused"])
                } else {
                    (model::RESUME, &["running"])
                };
                (
                    Job::Command {
                        op: op.clone(),
                        id: id.clone(),
                        key: key.to_owned(),
                        until,
                    },
                    Expect::State(want),
                )
            }
            ("operational_state", "stop") => (
                Job::Stop {
                    op: op.clone(),
                    id: id.clone(),
                    until,
                },
                Expect::State(&["idle", "off", "finished"]),
            ),
            ("onoff", c @ ("turn_on" | "turn_off" | "toggle")) => {
                let now_on = model::values(&a.known, &a.live)
                    .iter()
                    .any(|v| v.0 == p.part && v.1 == "onoff" && v.3 == Data::Bool(true));
                let on = match c {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !now_on,
                };
                let (key, value) = model::switch_setting(&a.known, &p.part, on).ok_or_else(unsupported)?;
                let part: &'static str = match p.part.as_str() {
                    "main" => "main",
                    "super_cool" => "super_cool",
                    "super_freeze" => "super_freeze",
                    _ => "light",
                };
                (
                    Job::Set {
                        op: op.clone(),
                        id: id.clone(),
                        key: key.to_owned(),
                        value,
                        until,
                    },
                    Expect::Value(part, "onoff", "on", Data::Bool(on)),
                )
            }
            ("level", "set_level") => {
                let level = p
                    .args
                    .get("level")
                    .and_then(Data::as_f64)
                    .filter(|l| (10.0..=100.0).contains(l))
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "level is 10 to 100 %"))?
                    .round();
                (
                    Job::Set {
                        op: op.clone(),
                        id: id.clone(),
                        key: model::BRIGHTNESS.to_owned(),
                        value: json!(level),
                        until,
                    },
                    Expect::Value("light", "level", "level", Data::Number(level)),
                )
            }
            _ => return Err(unsupported()),
        };
        self.jobs
            .try_send(job)
            .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
        self.pending.insert(
            op,
            Pending {
                device: id,
                expect,
                until,
                accepted: false,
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
            "sign_in" if self.opts.client_id.is_empty() => (
                FlowState::Ended,
                Step::error(
                    "Signing in is not available",
                    Some(
                        "Home Connect gives each program that signs people in a client id of its own, and this build \
                         of HomeSM has none. Without it Home Connect's sign-in cannot be used."
                            .into(),
                    ),
                ),
            ),
            "sign_in" => {
                self.jobs
                    .try_send(Job::DeviceStart { flow: id.clone() })
                    .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                (
                    FlowState::Asking { note: None },
                    waiting("Asking Home Connect for a code", "This takes a few seconds."),
                )
            }
            "sign_out" if !self.signed_in() => (
                FlowState::Ended,
                Step::done("Not signed in", Some("HomeSM is not signed in to Home Connect.".into())),
            ),
            "sign_out" => (
                FlowState::Confirm,
                Step::choice(
                    "Sign out of Home Connect",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} appliances, with what was set up for them. They stay in \
                         the Home Connect app.",
                        self.apps.len()
                    )),
                    vec![Choice::new("sign_out", "Sign out")],
                ),
            ),
            other => return Err(RpcError::new(code::INVALID_ARGUMENTS, format!("no set-up conversation {other}"))),
        };
        self.flows.insert(id.clone(), Flow { state, at: now });
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(&mut self, flow_id: String, input: Map<String, Json>) -> Result<SetupStep, RpcError> {
        let f = self.flows.get_mut(&flow_id).ok_or_else(|| {
            RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended; start it again",
            )
        })?;
        let step = match &f.state {
            FlowState::Code(c) => {
                let c = c.clone();
                f.state = FlowState::Checking;
                self.jobs
                    .try_send(Job::DeviceAsk {
                        flow: flow_id.clone(),
                        code: c,
                    })
                    .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                waiting("Checking with Home Connect", "This takes a few seconds.")
            }
            FlowState::Confirm => {
                if input.get("choice").and_then(Json::as_str) != Some("sign_out") {
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose Sign out"));
                }
                f.state = FlowState::Ended;
                self.sign_out();
                Step::done(
                    "Signed out of Home Connect",
                    Some(
                        "HomeSM forgot the sign-in and the appliances. They stay in the Home Connect app."
                            .into(),
                    ),
                )
            }
            FlowState::Asking { .. } => {
                waiting("Asking Home Connect for a code", "This takes a few seconds.")
            }
            FlowState::Checking => waiting("Checking with Home Connect", "This takes a few seconds."),
            FlowState::Reading => waiting("Signed in", "Reading the appliances from Home Connect."),
            FlowState::Ended => {
                // Back from an error, or after the end: from the start.
                if self.opts.client_id.is_empty() {
                    return Err(RpcError::new(
                        code::NOT_READY,
                        "signing in is not available in this build",
                    ));
                }
                f.state = FlowState::Asking { note: None };
                self.jobs
                    .try_send(Job::DeviceStart {
                        flow: flow_id.clone(),
                    })
                    .map_err(|_| RpcError::new(code::BUSY, "busy: try again in a moment"))?;
                waiting("Asking Home Connect for a code", "This takes a few seconds.")
            }
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn sign_out(&mut self) {
        let _ = self.jobs.try_send(Job::Forget);
        self.secrets = Secrets::default();
        self.save_secrets();
        self.refused = None;
        self.renew_at = None;
        self.sync_retry = None;
        self.stream_wanted = false;
        self.stream_retry = None;
        if let Some((task, _)) = self.stream.take() {
            task.abort();
        }
        let ids: Vec<String> = self.apps.keys().cloned().collect();
        for id in ids {
            self.remove_app(&id);
        }
        self.keep_known();
        for (op, _) in self.pending.drain() {
            self.notifier.operation(
                Operation::new(&op, OpState::Failed).error("signed out of Home Connect".to_owned()),
            );
        }
        self.stream_state = (NetworkState::Stopped, Some("Not signed in".into()));
        self.cloud_state = (NetworkState::Stopped, Some("Not signed in".into()));
        tracing::info!("signed out");
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(3600);
        let mut t = far;
        for x in [self.renew_at, self.stream_retry, self.sync_retry.map(|(t, _)| t)]
            .into_iter()
            .flatten()
        {
            t = t.min(x);
        }
        for p in self.pending.values() {
            t = t.min(p.until);
        }
        t
    }

    fn timers(&mut self) {
        let now = Instant::now();
        if self.renew_at.is_some_and(|t| t <= now) {
            self.renew_at = None;
            let _ = self.jobs.try_send(Job::Renew);
        }
        if self.stream_retry.is_some_and(|t| t <= now) {
            self.stream_retry = None;
            self.open_stream();
        }
        if let Some((t, n)) = self.sync_retry
            && t <= now
            && !self.syncing
        {
            self.sync_retry = Some((now + Duration::from_secs(RETRY[n.min(RETRY.len() - 1)]), n));
            self.request_sync(None, None);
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
                Operation::new(&op, OpState::Sent).evidence(
                    "Home Connect accepted it; the appliance did not report the change in time".to_owned(),
                )
            } else {
                Operation::new(&op, OpState::Unknown)
                    .evidence("Home Connect did not answer before the deadline".to_owned())
            });
        }
        self.health();
    }

    // ------------------------------------------------------------ health

    fn health(&mut self) {
        let online = self
            .apps
            .values()
            .filter(|a| a.availability == Availability::Online)
            .count();
        let shown = self.apps.values().filter(|a| a.announced.is_some()).count();
        let networks = vec![
            Network::new("homeconnect_cloud", self.cloud_state.0).detail(self.cloud_state.1.clone().or_else(
                || {
                    self.signed_in()
                        .then(|| format!("{online} of {shown} appliances connected"))
                },
            )),
            Network::new("homeconnect_events", self.stream_state.0).detail(self.stream_state.1.clone()),
        ];
        let trouble = match (&self.broken, &self.refused) {
            (Some(why), _) => Some(format!("{why}; fix or remove the file, then restart the module")),
            (None, Some(why)) => Some(format!("Sign in again with Home Connect: {why}")),
            _ if self.cloud_state.0 == NetworkState::Failed => {
                self.cloud_state.1.clone().map(|d| format!("Home Connect: {d}"))
            }
            _ if self.stream_state.0 == NetworkState::Failed => self
                .stream_state
                .1
                .clone()
                .map(|d| format!("Home Connect's event stream: {d}")),
            _ => None,
        };
        let h = match trouble {
            Some(t) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            None if !self.signed_in() => Health::ok()
                .detail("Not signed in: Sign in with Home Connect.".to_owned())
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
                _ = tokio::time::sleep_until(next) => self.timers(),
            }
        }
        self.save();
        if let Some((task, _)) = self.stream.take() {
            task.abort();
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
                    "appliances are added in the Home Connect app; they come by themselves",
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
                    "an appliance is removed in the Home Connect app; it leaves HomeSM then",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_signing_in_and_out() {
        let i = info();
        assert_eq!(i.id, "homeconnect");
        assert_eq!(i.setup[0].id, "sign_in");
        assert_eq!(i.setup[1].id, "sign_out");
    }
}
